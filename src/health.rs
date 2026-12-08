//! 进程内健康快照：主界面每帧刷新，插件（官方机器人告警）只读消费。
//!
//! 这里刻意不碰网络、不持有 UI 引用：监控线程即使界面卡住也能读到最后一帧，
//! 从而判断“主循环多久没动了”。

use std::sync::{OnceLock, RwLock};
use std::time::Instant;

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    /// native / external / direct
    pub mode: &'static str,
    /// QQ 会话是否真的就绪（收到 session_ready）
    pub qq_ready: bool,
    /// 当前登录 QQ；0 = 未知
    pub account_id: i64,
    /// "bridge" / "ws" / ""
    pub channel: &'static str,
    /// 出站通道是否还挂着
    pub transport_up: bool,
    /// 当前运行模式下，主机器人链路是否健康（原生/直连看会话，外置看协议端进程）
    pub chain_ok: bool,
    /// 链路的简短说明（给告警正文用）
    pub chain_detail: String,
    /// 主界面最后一条状态文本
    pub status: String,
    /// 主循环最后一次心跳（每帧刷新）
    pub main_tick: Instant,
    /// 本快照写入时间
    pub updated: Instant,
}

impl Default for Snapshot {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            mode: "native",
            qq_ready: false,
            account_id: 0,
            channel: "",
            transport_up: false,
            chain_ok: false,
            chain_detail: String::new(),
            status: String::new(),
            main_tick: now,
            updated: now,
        }
    }
}

static STATE: OnceLock<RwLock<Snapshot>> = OnceLock::new();

fn cell() -> &'static RwLock<Snapshot> {
    STATE.get_or_init(|| RwLock::new(Snapshot::default()))
}

/// 每帧调用：只更新主循环心跳，不覆盖连接字段。
pub(crate) fn mark_main_tick() {
    if let Ok(mut s) = cell().write() {
        s.main_tick = Instant::now();
    }
}

/// 主循环收集完事件后写一次完整快照。
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish(
    mode: &'static str,
    qq_ready: bool,
    account_id: i64,
    channel: &'static str,
    transport_up: bool,
    chain_ok: bool,
    chain_detail: &str,
    status: &str,
) {
    let now = Instant::now();
    if let Ok(mut s) = cell().write() {
        s.mode = mode;
        s.qq_ready = qq_ready;
        s.account_id = account_id;
        s.channel = channel;
        s.transport_up = transport_up;
        s.chain_ok = chain_ok;
        if s.chain_detail != chain_detail {
            s.chain_detail.clear();
            s.chain_detail.push_str(chain_detail);
        }
        if s.status != status {
            s.status.clear();
            s.status.push_str(status);
        }
        s.updated = now;
    }
}

pub(crate) fn snapshot() -> Snapshot {
    cell()
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn 快照能反映连接与主循环心跳() {
        mark_main_tick();
        let before = snapshot();
        sleep(Duration::from_millis(2));
        mark_main_tick();
        let after = snapshot();
        assert!(after.main_tick >= before.main_tick);

        publish(
            "native",
            true,
            12345,
            "bridge",
            true,
            true,
            "QQ 会话就绪",
            "已就绪",
        );
        let s = snapshot();
        assert_eq!(s.mode, "native");
        assert!(s.qq_ready);
        assert_eq!(s.account_id, 12345);
        assert_eq!(s.channel, "bridge");
        assert!(s.transport_up);
        assert!(s.chain_ok);
        assert_eq!(s.chain_detail, "QQ 会话就绪");
        assert_eq!(s.status, "已就绪");
    }
}
