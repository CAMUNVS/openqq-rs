//! 传输层：OneBot v11 正向 WS 与 QQ 桥接二选一。
//!
//! 以前是 `bridge_tx` / `cmd_tx` 两个 `Option` 散在主界面、设置页和连接页里，
//! 每加一条出站路径都要抄一遍「桥接优先、其次 WS」的判断，加通道就得翻全仓。
//! 现在只留这一个口子：调用方问「发出去了没有」，走哪条路由传输层自己定。
//!
//! 0.4 的 native 重写（见 HANDOVER-0.4.md）不动这里的语义——换的是注入器和
//! hook 的实现，`Transport` 的接口保持不变，界面和插件就不用跟着改。

pub mod qqbridge;

use crate::ws::WsCmd;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

/// 动作回执去向：成功 / 失败都往该会话回一条消息（`None` 只进事件流）。
pub type ReplyTarget = (&'static str, i64, String);

/// 当前有效通道。插件构造动作时要按通道挑拆参格式，所以要能问出来。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chan {
    /// 两个通道都没连
    None,
    /// QQ 桥接（注入 QQ NT）
    QqBridge,
    /// OneBot v11 正向 WS
    OneBot,
}

impl Chan {
    /// 给 `CHAN` 原子量用的编号：0 无 / 1 桥接 / 2 WS（插件里按这个分叉）。
    pub fn code(self) -> u8 {
        match self {
            Chan::None => 0,
            Chan::QqBridge => 1,
            Chan::OneBot => 2,
        }
    }
}

/// 出站通道。两个槽位各自独立，`BridgeCmd` / `WsCmd` 的发送端在这里收口。
///
/// 槽位保留「同时存在」的形态而不是三态枚举：先连 WS 再挂接 QQ 时，WS 那头的
/// 事件流还得继续收（只是发送优先给桥接），枚举会把这个能力丢掉。
#[derive(Default, Clone)]
pub struct Transport {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transport")
            .field("chan", &self.chan())
            .finish()
    }
}

#[derive(Default)]
struct Inner {
    bridge: Option<UnboundedSender<qqbridge::BridgeCmd>>,
    ws: Option<UnboundedSender<WsCmd>>,
}

impl Transport {
    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    /// 当前有效通道，桥接优先。
    pub fn chan(&self) -> Chan {
        self.with(|i| {
            if i.bridge.is_some() {
                Chan::QqBridge
            } else if i.ws.is_some() {
                Chan::OneBot
            } else {
                Chan::None
            }
        })
    }

    pub fn bridge_up(&self) -> bool {
        self.with(|i| i.bridge.is_some())
    }

    pub fn ws_up(&self) -> bool {
        self.with(|i| i.ws.is_some())
    }

    /// 任一通道在跑（仅供测试断言）。
    #[cfg(test)]
    pub fn is_up(&self) -> bool {
        self.with(|i| i.bridge.is_some() || i.ws.is_some())
    }

    /// 接管 QQ 桥接发送端；已有旧槽位先停掉，免得反复挂接攒下一堆注入器子进程。
    pub fn attach_bridge(&mut self, tx: UnboundedSender<qqbridge::BridgeCmd>) {
        self.with(|i| {
            if let Some(old) = i.bridge.take() {
                let _ = old.send(qqbridge::BridgeCmd::Shutdown);
            }
            i.bridge = Some(tx);
        });
    }

    /// 接管 OneBot WS 发送端。
    pub fn attach_ws(&mut self, tx: UnboundedSender<WsCmd>) {
        self.with(|i| {
            if let Some(old) = i.ws.take() {
                let _ = old.send(WsCmd::Disconnect);
            }
            i.ws = Some(tx);
        });
    }

    /// 停桥接：给注入器发 `Shutdown`，管道和子进程跟着收尸。
    pub fn shutdown_bridge(&mut self) {
        self.with(|i| {
            if let Some(tx) = i.bridge.take() {
                let _ = tx.send(qqbridge::BridgeCmd::Shutdown);
            }
        });
    }

    /// 断 OneBot：让后台线程自己关连接。
    pub fn shutdown_ws(&mut self) {
        self.with(|i| {
            if let Some(tx) = i.ws.take() {
                let _ = tx.send(WsCmd::Disconnect);
            }
        });
    }

    /// 下发一个动作。`request` 已经按 OneBot 形状构造好（两条通道同构），
    /// 返回是否排进了通道（不代表对端执行成功）。
    pub fn send_action(&self, request: Value, reply: Option<ReplyTarget>) -> bool {
        self.send_action_with_data(request, reply, None)
    }

    /// 同上，但把上游回包的原始 `data` 也交回来（OneBot 服务端要 `message_id`）。
    /// `data` 是 oneshot：通道断开 / 超时由接收端自己处理，不会阻塞发送方。
    pub fn send_action_with_data(
        &self,
        request: Value,
        reply: Option<ReplyTarget>,
        data: Option<tokio::sync::oneshot::Sender<Value>>,
    ) -> bool {
        self.with(|i| {
            if let Some(tx) = &i.bridge {
                return tx
                    .send(qqbridge::BridgeCmd::Action {
                        request,
                        reply,
                        data,
                    })
                    .is_ok();
            }
            if let Some(tx) = &i.ws {
                return tx
                    .send(WsCmd::Action {
                        request,
                        reply,
                        data,
                    })
                    .is_ok();
            }
            false
        })
    }

    /// 发一条消息。两条通道的载荷形状不一样：桥接要消息段数组（图片带
    /// `openqq_media` 描述符，构造时要做文件 IO），WS 要 CQ 码字符串。
    /// 所以两个载荷都做成闭包，只跑真正走的那条，白构造的那份不会被执行。
    pub fn send_message(
        &self,
        mtype: &'static str,
        id: i64,
        bridge_request: impl FnOnce() -> Value,
        ws_text: impl FnOnce() -> String,
    ) -> bool {
        self.with(|i| {
            if let Some(tx) = &i.bridge {
                let request = bridge_request();
                return tx
                    .send(qqbridge::BridgeCmd::Action {
                        request,
                        reply: None,
                        data: None,
                    })
                    .is_ok();
            }
            if let Some(tx) = &i.ws {
                let text = ws_text();
                return tx.send(WsCmd::Send { mtype, id, text }).is_ok();
            }
            false
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn empty_slots_report_not_connected() {
        let tx = Transport::default();
        assert_eq!(tx.chan(), Chan::None);
        assert!(!tx.is_up());
        assert!(!tx.send_action(serde_json::json!({"action": "x"}), None));
    }

    #[test]
    fn bridge_wins_over_ws() {
        let (ws_tx, mut ws_rx) = unbounded_channel();
        let (br_tx, mut br_rx) = unbounded_channel();
        let mut tx = Transport::default();
        tx.attach_ws(ws_tx);
        tx.attach_bridge(br_tx);
        assert_eq!(tx.chan(), Chan::QqBridge);

        // 走桥接时，WS 那份 CQ 串不该被构造
        let mut ws_built = false;
        assert!(tx.send_message(
            "group",
            1,
            || serde_json::json!({"action": "send_msg"}),
            || {
                ws_built = true;
                String::from("cq")
            },
        ));
        assert!(!ws_built);
        assert!(br_rx.try_recv().is_ok());
        assert!(ws_rx.try_recv().is_err());
    }

    #[test]
    fn falls_back_to_ws_after_bridge_stops() {
        let (ws_tx, _ws_rx) = unbounded_channel();
        let mut tx = Transport::default();
        tx.attach_ws(ws_tx);
        tx.attach_bridge(unbounded_channel().0);
        tx.shutdown_bridge();
        assert_eq!(tx.chan(), Chan::OneBot);
    }

    #[test]
    fn send_action_with_data_carries_reply_channel() {
        let (br_tx, mut br_rx) = unbounded_channel();
        let mut tx = Transport::default();
        tx.attach_bridge(br_tx);
        let (dtx, mut drx) = tokio::sync::oneshot::channel();
        assert!(tx.send_action_with_data(
            serde_json::json!({"action": "send_msg"}),
            None,
            Some(dtx),
        ));
        match br_rx.try_recv().unwrap() {
            qqbridge::BridgeCmd::Action { data: Some(d), .. } => {
                d.send(serde_json::json!({"ok": 1})).unwrap();
            }
            _ => panic!("应收到带数据回传的动作"),
        }
        assert_eq!(drx.try_recv().unwrap()["ok"], 1);
    }
}
