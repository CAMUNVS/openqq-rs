//! AstrBot 直连：RustQQ 作为 OneBot v11 实现端，主动连 AstrBot 的
//! 反向 WebSocket 服务端（默认 `ws://127.0.0.1:6199/ws`）。
//!
//! 和 `ws.rs` 的区别是方向：`ws.rs` 是 RustQQ 连 NapCat 的 OneBot 服务端，
//! 收事件、发动作；这里是 AstrBot 发动作、RustQQ 收事件并执行动作。
//! 动作语义复用 `onebot::actions`，所以两个模式不会出现两套协议逻辑。

use crate::onebot::{self, State};
use cpui::Waker;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderName;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

const HEARTBEAT: Duration = Duration::from_secs(5);
const RECONNECT: Duration = Duration::from_secs(3);

#[derive(Debug)]
pub enum Event {
    Status(String),
    Connected(bool),
    Action { action: String, ok: bool },
}

#[derive(Debug)]
pub enum Cmd {
    Disconnect,
}

struct Notifier {
    tx: Sender<Event>,
    waker: Waker,
}

impl Notifier {
    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        self.waker.wake();
    }
}

static STATE: OnceLock<Arc<State>> = OnceLock::new();
static ATTACHED: AtomicBool = AtomicBool::new(false);

/// 直连模式共享的 OneBot 状态。即使还没连 AstrBot 也先建好，
/// 这样 UI 线程可以无脑把事件 publish 进来，不用判断是否已连接。
pub fn state() -> Arc<State> {
    STATE.get_or_init(|| Arc::new(State::default())).clone()
}

/// 把 RustQQ 的共享 transport 挂到直连状态上。只挂一次；transport 内部
/// 的桥接 / WS 槽位是共享的，后续重连自动反映过来。
pub fn attach_transport(tx: crate::transport::Transport) {
    if ATTACHED.swap(true, Ordering::SeqCst) {
        state().attach_transport(tx);
    } else {
        onebot::attach_transport_with_pump(state(), tx);
    }
}

/// 启动反向 WS 客户端线程，返回（UI 事件接收端，控制指令发送端）。
pub fn start(url: String, token: String, waker: Waker) -> (Receiver<Event>, UnboundedSender<Cmd>) {
    let (tx, rx) = channel();
    let (cmd_tx, cmd_rx) = unbounded_channel();
    std::thread::Builder::new()
        .name("astrbot-direct".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Event::Status(format!("AstrBot 运行时创建失败：{e}")));
                    return;
                }
            };
            rt.block_on(run(url, token, Notifier { tx, waker }, cmd_rx));
        })
        .ok();
    (rx, cmd_tx)
}

async fn run(url: String, token: String, note: Notifier, mut cmd_rx: UnboundedReceiver<Cmd>) {
    let st = state();
    'outer: loop {
        // AstrBot 的 aiocqhttp 用 X-Self-ID 作为连接键，0 会让后续 API 找不到连接。
        let self_id = st.account_id();
        if self_id <= 0 {
            note.send(Event::Status("QQ 账号还没就绪，暂时不连 AstrBot".into()));
            if wait_or_stop(&mut cmd_rx).await {
                return;
            }
            continue;
        }
        note.send(Event::Status(format!("正在连接 {url}")));
        let mut full = url.trim().to_string();
        if !token.is_empty() && !full.contains("access_token=") {
            full.push_str(if full.contains('?') { "&" } else { "?" });
            full.push_str("access_token=");
            full.push_str(&url_encode(&token));
        }
        let mut req = match full.as_str().into_client_request() {
            Ok(r) => r,
            Err(e) => {
                note.send(Event::Status(format!("AstrBot 地址无效：{e}")));
                return;
            }
        };
        // aiocqhttp 反向 WS 的握手头：缺 X-Self-ID / X-Client-Role 会被服务端直接断开。
        if let Ok(v) = HeaderValue::from_str(&self_id.to_string()) {
            req.headers_mut()
                .insert(HeaderName::from_static("x-self-id"), v);
        }
        req.headers_mut().insert(
            HeaderName::from_static("x-client-role"),
            HeaderValue::from_static("Universal"),
        );
        if !token.is_empty()
            && let Ok(v) = HeaderValue::from_str(&format!("Bearer {token}"))
        {
            req.headers_mut().insert(AUTHORIZATION, v);
        }
        let (ws, _) = match tokio_tungstenite::connect_async(req).await {
            Ok(v) => v,
            Err(e) => {
                note.send(Event::Connected(false));
                note.send(Event::Status(format!(
                    "连接失败：{e}；{RECONNECT:?} 后重试"
                )));
                if wait_or_stop(&mut cmd_rx).await {
                    return;
                }
                continue;
            }
        };
        note.send(Event::Connected(true));
        note.send(Event::Status("已连接（OneBot v11 反向 WS）".into()));
        let (mut sink, mut stream) = ws.split();
        let mut events = st.subscribe();
        let mut tick = tokio::time::interval(HEARTBEAT);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_self = i64::MIN;

        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let self_id = st.account_id();
                    if self_id != last_self {
                        last_self = self_id;
                        if !send_json(&mut sink, &lifecycle(self_id)).await {
                            break;
                        }
                    }
                    if !send_json(&mut sink, &heartbeat(&st, self_id)).await {
                        break;
                    }
                }
                ev = events.recv() => {
                    match ev {
                        Ok(v) => {
                            if !send_json(&mut sink, &v).await {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            note.send(Event::Status(format!("AstrBot 事件落后，丢弃 {n} 条旧事件")));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                incoming = stream.next() => {
                    match incoming {
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                                if let Some(action) = v.get("action").and_then(Value::as_str) {
                                    let params = v.get("params").cloned().unwrap_or(Value::Null);
                                    let echo = v.get("echo").cloned().unwrap_or(Value::Null);
                                    let mut resp = onebot::actions::dispatch(&st, action, &params).await;
                                    if resp.is_object() {
                                        resp["echo"] = echo;
                                    }
                                    let ok = resp.get("status").and_then(Value::as_str) == Some("ok");
                                    note.send(Event::Action { action: action.to_string(), ok });
                                    if !send_json(&mut sink, &resp).await {
                                        break;
                                    }
                                }
                            }
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = sink.send(Message::Pong(p)).await;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            note.send(Event::Status(format!("AstrBot 接收出错：{e}")));
                            break;
                        }
                        None => break,
                    }
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(Cmd::Disconnect) | None => {
                            let _ = sink.close().await;
                            note.send(Event::Connected(false));
                            note.send(Event::Status("AstrBot 已断开".into()));
                            break 'outer;
                        }
                    }
                }
            }
        }

        note.send(Event::Connected(false));
        note.send(Event::Status(format!(
            "AstrBot 连接结束；{RECONNECT:?} 后重连"
        )));
        if wait_or_stop(&mut cmd_rx).await {
            break;
        }
    }
}

/// 等待重连间隔；期间收到 Disconnect 就返回 true。
async fn wait_or_stop(cmd_rx: &mut UnboundedReceiver<Cmd>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(RECONNECT) => false,
        cmd = cmd_rx.recv() => matches!(cmd, Some(Cmd::Disconnect) | None),
    }
}

async fn send_json<S>(sink: &mut S, v: &Value) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    sink.send(Message::Text(v.to_string().into())).await.is_ok()
}

fn lifecycle(self_id: i64) -> Value {
    json!({
        "post_type": "meta_event",
        "meta_event_type": "lifecycle",
        "sub_type": "connect",
        "time": onebot::unix_now(),
        "self_id": self_id,
    })
}

fn heartbeat(st: &State, self_id: i64) -> Value {
    let online = st.online();
    json!({
        "post_type": "meta_event",
        "meta_event_type": "heartbeat",
        "time": onebot::unix_now(),
        "self_id": self_id,
        "status": {
            "online": online,
            "good": online,
            "app_initialized": true,
            "app_enabled": true,
        },
        "interval": HEARTBEAT.as_millis() as u64,
    })
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_has_meta_shape() {
        let st = Arc::new(State::default());
        let v = heartbeat(&st, 123);
        assert_eq!(v["post_type"], "meta_event");
        assert_eq!(v["meta_event_type"], "heartbeat");
        assert_eq!(v["self_id"], 123);
    }

    #[test]
    fn token_is_url_encoded() {
        assert_eq!(url_encode("a b+c"), "a%20b%2Bc");
    }

    #[test]
    fn lifecycle_connects() {
        let v = lifecycle(1);
        assert_eq!(v["sub_type"], "connect");
    }
}
