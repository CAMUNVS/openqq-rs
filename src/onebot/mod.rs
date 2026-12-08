//! OneBot v11 服务端（模式 B）骨架：HTTP + 正向 WS。
//!
//! 只做协议，不碰 QQ 管道：账号状态与事件都由 `State` 注入，传输层解耦。
//! 这样 `src/ws.rs`（OneBot 客户端）和本模块可以并存，互不影响。
//!
//! R1 范围：`get_status` / `get_version_info` / `get_login_info`、WS 握手与鉴权、
//! lifecycle / heartbeat、事件广播口。action 语义与事件转换在 R2 接。

use crate::logs;
use crate::util;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::server::{
    ErrorResponse, Request as WsRequest, Response as WsResponse,
};
use tokio_tungstenite::tungstenite::http::StatusCode;

pub mod actions;
pub mod event;

pub const PROTOCOL_VERSION: &str = "v11";
const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 1024 * 1024;
/// OneBot 心跳周期
const HEARTBEAT: Duration = Duration::from_secs(30);
/// 事件广播缓冲：慢客户端最多落后这么多条，超了丢旧的
const EVENT_BUFFER: usize = 256;
/// message_id 映射保留多少条：撤回本来就有时限，够覆盖活跃会话即可
const MAX_MSG_IDS: usize = 4096;

#[derive(Clone, Debug)]
pub struct Config {
    pub host: String,
    pub port: u16,
    /// 空串表示不校验（只建议本机回环用）
    pub token: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 6700,
            token: String::new(),
        }
    }
}

/// QQ 侧的 message_id 是字符串（有时是超长数字），OneBot 要整数。
/// 这里做一层双向映射：事件里发出去的整数 id 能反查回原始 id，`delete_msg` 用。
#[derive(Debug)]
struct IdMap {
    next: i64,
    by_raw: HashMap<String, i64>,
    by_id: HashMap<i64, String>,
    order: VecDeque<i64>,
}

impl IdMap {
    fn new() -> Self {
        Self {
            next: 1,
            by_raw: HashMap::new(),
            by_id: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn intern(&mut self, raw: &str) -> i64 {
        if raw.is_empty() {
            return 0;
        }
        if let Some(id) = self.by_raw.get(raw) {
            return *id;
        }
        let id = self.next;
        self.next += 1;
        self.by_raw.insert(raw.to_string(), id);
        self.by_id.insert(id, raw.to_string());
        self.order.push_back(id);
        while self.order.len() > MAX_MSG_IDS {
            if let Some(old) = self.order.pop_front()
                && let Some(r) = self.by_id.remove(&old)
            {
                self.by_raw.remove(&r);
            }
        }
        id
    }

    fn resolve(&self, id: i64) -> Option<String> {
        self.by_id.get(&id).cloned()
    }
}

/// 事件去重窗口：桥接线程直接推 OneBot 之后，UI 线程稍后还会把同一条事件
/// 再推一遍（UI 展示需要）。两边用同一个 `message_id` / 原始 `key` 做幂等。
/// 窗口只保留最近 `SEEN_LIMIT` 个 key，避免长期运行内存涨。
const SEEN_LIMIT: usize = 2048;

#[derive(Debug, Default)]
struct SeenKeys {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenKeys {
    /// 第一次见到返回 true；重复返回 false。
    fn mark(&mut self, key: &str) -> bool {
        if !self.set.insert(key.to_string()) {
            return false;
        }
        self.order.push_back(key.to_string());
        while self.order.len() > SEEN_LIMIT {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

/// 服务端交给宿主的发送请求：宿主 UI 线程每帧 `try_recv` 取出，
/// 经 transport 下发；上游回包（含 data.message_id）从 `reply` 交回。
pub struct Outbound {
    pub request: Value,
    pub reply: tokio::sync::oneshot::Sender<Value>,
}

/// 服务端看到的账号状态。R1 只有登录信息，R2 再挂事件与动作的回执。
#[derive(Debug)]
pub struct State {
    account: RwLock<(i64, String)>,
    online: AtomicBool,
    started: Instant,
    /// 事件总线：任何一侧（桥接 / 插件 / UI）产生 OneBot 事件都是往这里扔，
    /// 每个 WS 连接各订阅一份，互不阻塞。
    events: broadcast::Sender<Value>,
    /// message_id ↔ 原始 id
    ids: Mutex<IdMap>,
    /// dry-run 发送的序号：id 也进映射表，至少保证同一进程内不重复
    dry_seq: AtomicU64,
    /// 消息 id 的会话上下文：撤回想走桥接时要 chatType / peerUid
    refs: Mutex<std::collections::HashMap<i64, (&'static str, i64)>>,
    /// 私聊消息的原生 peerUid（如 `u_xxx`）。只存数字 QQ 号时，
    /// 桥接的 `get_msg` 会拿 uin 当 peerUid，查不到 QQ 本地记录。
    peer_uids: Mutex<std::collections::HashMap<i64, String>>,
    /// 合并转发的原生引用：事件里的 forward 段带 openqq_ref，get_forward_msg 要原样回给 QQ
    forward_refs: Mutex<std::collections::HashMap<String, Value>>,
    /// 宿主接上后的发送通道；None 时发送类动作保持 dry-run（纯测试模式）
    outbox: std::sync::Mutex<Option<std::sync::mpsc::Sender<Outbound>>>,
    /// 独立发送泵用的出站通道视图：与宿主的 `Transport` 共享槽位，
    /// 不经过 UI 帧，窗口最小化也能把 action 发出去。
    transport: Mutex<Option<crate::transport::Transport>>,
    /// 事件幂等窗口：桥接线程与 UI 线程可能各推一遍同一条事件
    seen: Mutex<SeenKeys>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            account: RwLock::new((0, String::new())),
            online: AtomicBool::new(false),
            started: Instant::now(),
            events: broadcast::channel(EVENT_BUFFER).0,
            ids: Mutex::new(IdMap::new()),
            dry_seq: AtomicU64::new(0),
            refs: Mutex::new(std::collections::HashMap::new()),
            peer_uids: Mutex::new(std::collections::HashMap::new()),
            forward_refs: Mutex::new(std::collections::HashMap::new()),
            outbox: std::sync::Mutex::new(None),
            transport: Mutex::new(None),
            seen: Mutex::new(SeenKeys::default()),
        }
    }
}

impl State {
    /// QQ 侧登录成功后调用；来自桥接 `session_ready` / WS lifecycle。
    pub fn set_account(&self, user_id: i64, nickname: impl Into<String>) {
        if let Ok(mut a) = self.account.write() {
            *a = (user_id, nickname.into());
        }
    }

    pub fn set_online(&self, online: bool) {
        self.online.store(online, Ordering::Relaxed);
    }

    /// 当前已知账号；0 表示还没拿到（登录前 / 桥接太旧）。
    pub fn account_id(&self) -> i64 {
        self.login().0
    }

    /// 当前账号昵称（未探测到就是空串）。
    pub fn nickname(&self) -> String {
        self.login().1
    }

    /// QQ 会话是否在线。
    pub fn online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    /// OneBot `get_status` 的 data 段。
    pub fn status_data(&self) -> Value {
        json!({
            "online": self.online(),
            "good": self.online(),
            "app_initialized": true,
            "app_enabled": true,
            "uptime_ms": self.started.elapsed().as_millis() as u64,
        })
    }

    /// 往所有 WS 连接推一条 OneBot 事件；没有连接时静默丢弃。
    ///
    /// 幂等：同一条 QQ 消息 / notice 可能先由桥接线程直推、再由 UI 线程补推，
    /// 用 `message_id` 或桥接帧自带 `key` 去重，外部 bot 只看到一次。
    pub fn publish(&self, mut event: Value) {
        if let Some(key) = dedupe_key(&event) {
            let fresh = self.seen.lock().map(|mut s| s.mark(&key)).unwrap_or(true);
            if !fresh {
                return;
            }
        }
        // `openqq_key` 只用于去重，不暴露给 OneBot 客户端。
        if let Some(obj) = event.as_object_mut() {
            obj.remove("openqq_key");
        }
        let _ = self.events.send(event);
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    /// 事件里发 OneBot 整数 id；同一个原始 id 多次调用返回同一个数。
    pub fn intern_msg_id(&self, raw: &str) -> i64 {
        match self.ids.lock() {
            Ok(mut m) => m.intern(raw),
            Err(_) => 0,
        }
    }

    /// 反查：`delete_msg` / `get_msg` 拿到整数 id 后换回 QQ 的原始 id。
    #[allow(dead_code)] // 等 R2 的 delete_msg
    pub fn resolve_msg_id(&self, id: i64) -> Option<String> {
        self.ids.lock().ok().and_then(|m| m.resolve(id))
    }

    /// 记下这条消息属于哪个会话：桥接撤回要 chatType / peerUid。
    pub fn remember_ref(&self, id: i64, mtype: &'static str, peer: i64) {
        if let Ok(mut m) = self.refs.lock() {
            if m.len() > 8192 {
                m.clear();
            }
            m.insert(id, (mtype, peer));
        }
    }

    pub fn msg_ref(&self, id: i64) -> Option<(&'static str, i64)> {
        self.refs.lock().ok().and_then(|m| m.get(&id).copied())
    }

    /// 记下私聊消息的原生 peerUid（发送回包里带 `data.message.peerUid`）。
    pub fn remember_peer_uid(&self, id: i64, peer_uid: &str) {
        if peer_uid.is_empty() {
            return;
        }
        if let Ok(mut m) = self.peer_uids.lock() {
            if m.len() > 8192 {
                m.clear();
            }
            m.insert(id, peer_uid.to_string());
        }
    }

    pub fn peer_uid(&self, id: i64) -> Option<String> {
        self.peer_uids.lock().ok().and_then(|m| m.get(&id).cloned())
    }

    /// 合并转发：事件段里的 id 是父消息 msgId，get_forward_msg 需要完整原生引用。
    pub fn remember_forward(&self, id: &str, reference: Value) {
        if id.is_empty() || !reference.is_object() {
            return;
        }
        if let Ok(mut m) = self.forward_refs.lock() {
            if m.len() > 2048 {
                m.clear();
            }
            m.insert(id.to_string(), reference);
        }
    }

    pub fn forward_ref(&self, id: &str) -> Option<Value> {
        self.forward_refs
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
    }

    /// dry-run 的假 message_id：进同一张映射表，但原始 id 带 `dry:` 前缀，
    /// 真去撤回会得到明确失败，不会误伤真实消息。
    pub fn dry_message_id(&self) -> i64 {
        let n = self.dry_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.intern_msg_id(&format!("dry:{n}"))
    }

    /// 宿主启动时挂上发送通道：之后的发送类动作走真发，不再是 dry-run。
    /// 重复挂载时后者覆盖前者（热重连场景）。
    pub fn attach_outbox(&self, tx: std::sync::mpsc::Sender<Outbound>) {
        if let Ok(mut slot) = self.outbox.lock() {
            *slot = Some(tx);
        }
    }

    fn outbox(&self) -> Option<std::sync::mpsc::Sender<Outbound>> {
        self.outbox.lock().ok().and_then(|s| s.clone())
    }

    /// 宿主把共享的出站通道交给服务端；槽位是共享的，宿主后续 attach /
    /// shutdown 会自动反映过来，不需要逐个动作重挂。
    pub fn attach_transport(&self, tx: crate::transport::Transport) {
        if let Ok(mut slot) = self.transport.lock() {
            *slot = Some(tx);
        }
    }

    fn transport(&self) -> Option<crate::transport::Transport> {
        self.transport.lock().ok().and_then(|s| s.clone())
    }

    /// 当前有效通道：桥接优先，其次 WS。发送层用它决定要不要补图片描述符。
    pub(crate) fn chan(&self) -> crate::transport::Chan {
        self.transport()
            .map(|t| t.chan())
            .unwrap_or(crate::transport::Chan::None)
    }

    fn self_id(&self) -> i64 {
        self.login().0
    }

    fn login(&self) -> (i64, String) {
        self.account
            .read()
            .map(|a| a.clone())
            .unwrap_or((0, String::new()))
    }

    fn status(&self) -> Value {
        let online = self.online.load(Ordering::Relaxed);
        json!({
            "online": online,
            "good": online,
            "app_initialized": true,
            "app_enabled": true,
            "uptime_ms": self.started.elapsed().as_millis() as u64,
        })
    }
}

/// 事件的幂等键：消息用 message_id，notice/request 用桥接原始 key。
/// meta_event 不去重（heartbeat 本来就该按时间连续发）。
fn dedupe_key(event: &Value) -> Option<String> {
    match event.get("post_type").and_then(Value::as_str) {
        Some("message" | "message_sent") => event
            .get("message_id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .map(|id| format!("m:{id}")),
        Some("notice" | "request") => event
            .get("openqq_key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
            .map(|k| format!("n:{k}")),
        _ => None,
    }
}

static STATE: OnceLock<Arc<State>> = OnceLock::new();
static NICK_PROBE: AtomicBool = AtomicBool::new(false);

/// 给宿主用：拿到当前服务端的共享状态，后续接账号 / 在线状态。
#[allow(dead_code)] // 等 R2 接登录态
pub fn state() -> Option<Arc<State>> {
    STATE.get().cloned()
}

/// 桥接的 `session_ready` 只有 self_id，没有昵称；登录后补一次资料。
/// 先查 `get_stranger_info`，查不到再回退到群成员资料。
pub(crate) fn probe_nickname() {
    let Some(st) = state() else {
        return;
    };
    let uid = st.account_id();
    if uid <= 0 || !st.login().1.trim().is_empty() {
        return;
    }
    if NICK_PROBE.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            NICK_PROBE.store(false, Ordering::Relaxed);
            return;
        };
        let got = rt.block_on(async move {
            let mut got = false;
            for _ in 0..6 {
                // 自己的资料接口最直接；部分 QQ 版本对“陌生人查自己”有限制，
                // 失败再走群成员资料，不把一次失败当成永久结果。
                let me = actions::dispatch(
                    &st,
                    "get_stranger_info",
                    &json!({ "user_id": uid, "no_cache": false }),
                )
                .await;
                if let Some(nick) = me
                    .pointer("/data/nickname")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    st.set_account(uid, nick.to_string());
                    got = true;
                    break;
                }

                let groups = actions::dispatch(&st, "get_group_list", &json!({})).await;
                let Some(list) = groups.get("data").and_then(Value::as_array) else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                };
                for group in list.iter().take(4) {
                    let Some(gid) = group.get("group_id").and_then(Value::as_i64) else {
                        continue;
                    };
                    let info = actions::dispatch(
                        &st,
                        "get_group_member_info",
                        &json!({ "group_id": gid, "user_id": uid }),
                    )
                    .await;
                    if let Some(nick) = info
                        .pointer("/data/nickname")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        st.set_account(uid, nick.to_string());
                        got = true;
                        break;
                    }
                }
                if got {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            got
        });
        // 这次没拿到就让下一次 Account / 消息事件还能再试，不用重启进程。
        if !got {
            NICK_PROBE.store(false, Ordering::Relaxed);
        }
    });
}

/// 启动 OneBot v11 服务：默认监听 `127.0.0.1:6700`，外部 bot 可直接连。
/// `RUSTQQ_ONEBOT_ADDR`（兼容旧 `OPENQQ_ONEBOT_ADDR`）可改地址 / 端口，设为 `off` / `none` / `0` 关闭。
/// token 走 `RUSTQQ_ONEBOT_TOKEN`（兼容旧名）；没配就只监听回环、不校验。
pub fn start_from_env() -> Option<Arc<State>> {
    let raw = util::env_str("ONEBOT_ADDR").unwrap_or_else(|| "127.0.0.1:6700".to_string());
    let raw = raw.trim().to_string();
    if raw.is_empty() || matches!(raw.to_ascii_lowercase().as_str(), "off" | "none" | "0") {
        logs::log("onebot: 已关闭（RUSTQQ_ONEBOT_ADDR）");
        return None;
    }
    let Some(cfg) = parse_addr(&raw) else {
        logs::log(format!("onebot: RUSTQQ_ONEBOT_ADDR 格式不对：{raw}"));
        return None;
    };
    if cfg.host != "127.0.0.1"
        && cfg.host != "localhost"
        && cfg.host != "::1"
        && cfg.token.is_empty()
    {
        logs::log(format!(
            "onebot: {} 不是回环地址且没配 RUSTQQ_ONEBOT_TOKEN，拒绝监听",
            cfg.host
        ));
        return None;
    }
    let st = Arc::new(State::default());
    // 独立发送泵：出站 action 不再等 UI 的 `drain()`。泵只负责把请求交给
    // 共享的 `Transport`，窗口最小化 / 无重绘时也照常收发。
    let (ob_tx, ob_rx) = std::sync::mpsc::channel();
    st.attach_outbox(ob_tx);
    let _ = STATE.set(st.clone());
    let pump_state = st.clone();
    let _ = std::thread::Builder::new()
        .name("onebot-outbox".into())
        .spawn(move || pump_outbox(pump_state, ob_rx));
    let ret = st.clone();
    let desc = format!("{}:{}", cfg.host, cfg.port);
    let token_on = !cfg.token.is_empty();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                logs::log(format!("onebot: 建 tokio 运行时失败：{e}"));
                return;
            }
        };
        rt.block_on(async move {
            // Windows 上服务刚重启时 6700 会处于 TIME_WAIT，直接 bind 会失败。
            // 用 TcpSocket 显式开 SO_REUSEADDR，开发期反复重启不用等两分钟。
            let addr: std::net::SocketAddr = match format!("{}:{}", cfg.host, cfg.port).parse() {
                Ok(a) => a,
                Err(e) => {
                    logs::log(format!("onebot: 地址 {desc} 解析失败：{e}"));
                    return;
                }
            };
            let bound = (|| -> std::io::Result<TcpListener> {
                let socket = if addr.is_ipv4() {
                    TcpSocket::new_v4()?
                } else {
                    TcpSocket::new_v6()?
                };
                socket.set_reuseaddr(true)?;
                socket.bind(addr)?;
                socket.listen(1024)
            })();
            match bound {
                Ok(l) => {
                    logs::log(format!(
                        "OneBot HTTP 已监听 http://{desc}（token：{}）",
                        if token_on { "开" } else { "关" }
                    ));
                    serve(l, cfg, st).await;
                }
                Err(e) => logs::log(format!("onebot: 绑定 {desc} 失败：{e}")),
            }
        });
    });
    Some(ret)
}

/// 直连模式用：把一个共享 `Transport` 挂到独立 `State` 上，并起独立的
/// outbox 泵。和 HTTP 服务端的 `start_from_env` 用同一套动作语义，
/// 但两者状态互不覆盖，原生模式 / 直连模式可以各自启停。
pub(crate) fn attach_transport_with_pump(st: Arc<State>, tx: crate::transport::Transport) {
    let (ob_tx, ob_rx) = std::sync::mpsc::channel();
    st.attach_outbox(ob_tx);
    st.attach_transport(tx);
    let pump_state = st.clone();
    let _ = std::thread::Builder::new()
        .name("astrbot-outbox".into())
        .spawn(move || pump_outbox(pump_state, ob_rx));
}

/// 出站泵：阻塞读宿主发来的请求，交给共享 `Transport`。它跑在自己的线程上，
/// 与 UI 重绘、窗口最小化完全无关；通道没接上时立刻回明确的失败。
fn pump_outbox(state: Arc<State>, rx: std::sync::mpsc::Receiver<Outbound>) {
    while let Ok(out) = rx.recv() {
        let Some(tx) = state.transport() else {
            let _ = out.reply.send(json!({
                "status": "failed",
                "retcode": 100,
                "message": "尚未连接 QQ（OneBot 没有发送通道）",
            }));
            continue;
        };
        // 通道存在但发送失败时，oneshot 会被丢掉，动作层会得到「没有回包」。
        let _ = tx.send_action_with_data(out.request, None, Some(out.reply));
    }
}

fn parse_addr(raw: &str) -> Option<Config> {
    let (host, port) = match raw.rsplit_once(':') {
        Some((h, p)) => (if h.is_empty() { "127.0.0.1" } else { h }, p.parse().ok()?),
        None => ("127.0.0.1", raw.parse().ok()?),
    };
    Some(Config {
        host: if host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1".into()
        } else {
            host.to_string()
        },
        port,
        token: util::env_str("ONEBOT_TOKEN").unwrap_or_default(),
    })
}

async fn serve(listener: TcpListener, cfg: Config, state: Arc<State>) {
    loop {
        match listener.accept().await {
            Ok((sock, _peer)) => {
                let cfg = cfg.clone();
                let st = state.clone();
                tokio::spawn(async move {
                    let _ = handle(sock, cfg, st).await;
                });
            }
            Err(e) => {
                logs::log(format!("onebot: accept 失败：{e}"));
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

async fn handle(mut sock: TcpStream, cfg: Config, st: Arc<State>) -> std::io::Result<()> {
    // 同一个端口两种协议：先偷看请求头，Upgrade 就走 WS，否则按 HTTP 处理。
    if peek_websocket(&sock).await.unwrap_or(false) {
        return ws_conn(sock, cfg, st).await;
    }
    let req = match read_request(&mut sock).await {
        Ok(r) => r,
        Err(e) => {
            return write_json(
                &mut sock,
                400,
                &json!({"status": "failed", "retcode": 1400, "data": null, "message": e}),
            )
            .await;
        }
    };
    if req.method != "GET" && req.method != "POST" {
        return write_json(
            &mut sock,
            405,
            &json!({"status": "failed", "retcode": 1400, "data": null, "message": "只支持 GET / POST"}),
        )
        .await;
    }
    if !authorized(&cfg, &req) {
        return write_json(
            &mut sock,
            401,
            &json!({"status": "failed", "retcode": 1403, "data": null, "message": "access token 不对"}),
        )
        .await;
    }
    write_json(&mut sock, 200, &dispatch(&st, &req).await).await
}

fn authorized(cfg: &Config, req: &Request) -> bool {
    if cfg.token.is_empty() {
        return true;
    }
    if let Some(v) = req.header("authorization") {
        let v = v.trim();
        let rest = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("Token "))
            .unwrap_or("");
        if rest.trim() == cfg.token {
            return true;
        }
    }
    if req
        .header("token")
        .map(|t| t.trim() == cfg.token)
        .unwrap_or(false)
    {
        return true;
    }
    query_value(&req.query, "access_token")
        .map(|t| t == cfg.token)
        .unwrap_or(false)
}

fn query_value<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

/// GET 调用的参数：query string → params 对象。值按 URL 解码。
fn query_params(query: &str) -> Value {
    let mut m = serde_json::Map::new();
    for kv in query.split('&') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        if k.is_empty() {
            continue;
        }
        m.insert(percent_decode(k), Value::String(percent_decode(v)));
    }
    Value::Object(m)
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn dispatch(st: &State, req: &Request) -> Value {
    let parsed: Option<Value> = if req.body.is_empty() {
        None
    } else {
        serde_json::from_slice(&req.body).ok()
    };
    // OneBot HTTP 两种调用都常见：POST / 带 body.action，或 POST /get_status。
    let from_body = parsed
        .as_ref()
        .and_then(|v| v.get("action"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let action = from_body.unwrap_or_else(|| req.path.trim_matches('/').to_string());
    let key = action.split('/').next().unwrap_or("");

    // 参数三种来源：body.params > 顶层参数（POST /send_group_msg 的常见写法）> query string > 空
    let mut params = parsed
        .as_ref()
        .and_then(|v| v.get("params"))
        .cloned()
        .unwrap_or(Value::Null);
    if params.is_null() {
        if let Some(obj) = parsed.as_ref().and_then(Value::as_object) {
            let mut top = obj.clone();
            top.remove("action");
            top.remove("echo");
            if !top.is_empty() {
                params = Value::Object(top);
            }
        }
    }
    if params.is_null() && !req.query.is_empty() {
        params = query_params(&req.query);
    }

    let mut resp = dispatch_action(st, key, &params).await;
    if let Some(echo) = parsed.as_ref().and_then(|v| v.get("echo")) {
        resp["echo"] = echo.clone();
    }
    resp
}

async fn dispatch_action(st: &State, action: &str, params: &Value) -> Value {
    match action {
        "" | "get_status" => ok(st.status()),
        "get_version_info" => ok(json!({
            "app_name": "rustqq",
            "app_version": env!("CARGO_PKG_VERSION"),
            "protocol_version": PROTOCOL_VERSION,
        })),
        "get_login_info" => {
            let (user_id, nickname) = st.login();
            ok(json!({ "user_id": user_id, "nickname": nickname }))
        }
        // 发送 / 撤回 / 查询 / 群管理都在 action 层；不认识的返回 1404
        other => actions::dispatch(st, other, params).await,
    }
}

fn ok(data: Value) -> Value {
    json!({ "status": "ok", "retcode": 0, "data": data })
}

async fn read_request(sock: &mut TcpStream) -> Result<Request, String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = find(&buf, b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HEAD {
            return Err("请求头超过 64 KiB".into());
        }
        let n = sock
            .read(&mut tmp)
            .await
            .map_err(|e| format!("读请求失败：{e}"))?;
        if n == 0 {
            return Err("连接提前关闭".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }

    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return Err("请求体超过 1 MiB".into());
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let n = sock
            .read(&mut tmp)
            .await
            .map_err(|e| format!("读请求体失败：{e}"))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(len);

    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

async fn write_json(sock: &mut TcpStream, code: u16, v: &Value) -> std::io::Result<()> {
    let body = v.to_string();
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body.as_bytes()).await?;
    sock.flush().await
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 不消费字节地看一眼请求头，判断是不是 WebSocket 升级请求。
async fn peek_websocket(sock: &TcpStream) -> std::io::Result<bool> {
    let mut buf = [0u8; 8192];
    for _ in 0..50 {
        let n = sock.peek(&mut buf).await?;
        if n == 0 {
            return Ok(false);
        }
        if find(&buf[..n], b"\r\n\r\n").is_some() {
            let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            return Ok(head.contains("\r\nupgrade:") && head.contains("websocket"));
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Ok(false)
}

async fn ws_conn(sock: TcpStream, cfg: Config, st: Arc<State>) -> std::io::Result<()> {
    let token = cfg.token.clone();
    let check = move |req: &WsRequest, resp: WsResponse| -> Result<WsResponse, ErrorResponse> {
        if ws_token_ok(&token, req) {
            Ok(resp)
        } else {
            let mut e = ErrorResponse::new(Some("access token 不对".to_string()));
            *e.status_mut() = StatusCode::UNAUTHORIZED;
            Err(e)
        }
    };
    let ws = match tokio_tungstenite::accept_hdr_async(sock, check).await {
        Ok(ws) => ws,
        Err(e) => {
            logs::log(format!("onebot: WS 握手失败：{e}"));
            return Ok(());
        }
    };
    let (mut sink, mut stream) = ws.split();
    let mut events = st.subscribe();
    // 第一次心跳从 30 秒后开始，别让客户端刚连上就收到两条 meta。
    let mut hb = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
    let _ = sink
        .send(WsMessage::Text(lifecycle(&st).to_string().into()))
        .await;

    loop {
        tokio::select! {
            _ = hb.tick() => {
                let ev = json!({
                    "post_type": "meta_event",
                    "meta_event_type": "heartbeat",
                    "time": unix_now(),
                    "self_id": st.self_id(),
                    "status": st.status(),
                    "interval": HEARTBEAT.as_millis() as u64,
                });
                if sink.send(WsMessage::Text(ev.to_string().into())).await.is_err() {
                    break;
                }
            }
            ev = events.recv() => match ev {
                Ok(v) => {
                    if sink.send(WsMessage::Text(v.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    logs::log(format!("onebot: WS 客户端落后 {n} 条事件，已丢最旧的"));
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            msg = stream.next() => match msg {
                Some(Ok(WsMessage::Text(t))) => {
                    let resp = ws_dispatch(&st, t.as_str()).await;
                    if sink.send(WsMessage::Text(resp.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Some(Ok(WsMessage::Ping(p))) => {
                    if sink.send(WsMessage::Pong(p)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(WsMessage::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    logs::log(format!("onebot: WS 读失败：{e}"));
                    break;
                }
            }
        }
    }
    logs::log("onebot: WS 客户端断开");
    Ok(())
}

fn ws_token_ok(token: &str, req: &WsRequest) -> bool {
    if token.is_empty() {
        return true;
    }
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
    };
    if let Some(v) = header("authorization") {
        let rest = v
            .strip_prefix("Bearer ")
            .or_else(|| v.strip_prefix("Token "))
            .unwrap_or("");
        if rest.trim() == token {
            return true;
        }
    }
    if header("token").map(|t| t == token).unwrap_or(false) {
        return true;
    }
    req.uri()
        .query()
        .and_then(|q| query_value(q, "access_token"))
        .map(|t| t == token)
        .unwrap_or(false)
}

fn lifecycle(st: &State) -> Value {
    json!({
        "post_type": "meta_event",
        "meta_event_type": "lifecycle",
        "sub_type": "connect",
        "time": unix_now(),
        "self_id": st.self_id(),
        "status": st.status(),
    })
}

async fn ws_dispatch(st: &State, text: &str) -> Value {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return json!({
            "status": "failed",
            "retcode": 1400,
            "data": Value::Null,
            "message": "不是合法 JSON",
        });
    };
    let action = v.get("action").and_then(Value::as_str).unwrap_or("");
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    let mut resp = dispatch_action(st, action, &params).await;
    if let Some(echo) = v.get("echo") {
        resp["echo"] = echo.clone();
    }
    resp
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::net::SocketAddr;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    async fn boot(token: &str) -> (SocketAddr, Arc<State>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let st = Arc::new(State::default());
        let cfg = Config {
            host: "127.0.0.1".into(),
            port: addr.port(),
            token: token.into(),
        };
        let s = st.clone();
        tokio::spawn(serve(listener, cfg, s));
        (addr, st)
    }

    async fn call(addr: SocketAddr, raw: String) -> (u16, Value) {
        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(raw.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        sock.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let code = text
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
        (code, serde_json::from_str(body).unwrap())
    }

    fn get(path: &str) -> String {
        format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n")
    }

    #[tokio::test]
    async fn status_ok() {
        let (addr, _) = boot("").await;
        let (code, v) = call(addr, get("/get_status")).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
        assert_eq!(v["data"]["app_initialized"], true);
        assert_eq!(v["data"]["online"], false);
    }

    #[tokio::test]
    async fn version_ok() {
        let (addr, _) = boot("").await;
        let (_, v) = call(addr, get("/get_version_info")).await;
        assert_eq!(v["data"]["protocol_version"], "v11");
        assert_eq!(v["data"]["app_name"], "rustqq");
    }

    #[tokio::test]
    async fn login_info_reads_state() {
        let (addr, st) = boot("").await;
        st.set_account(10001, "测试号");
        assert_eq!(st.account_id(), 10001);
        let (_, v) = call(addr, get("/get_login_info")).await;
        assert_eq!(v["data"]["user_id"], 10001);
        assert_eq!(v["data"]["nickname"], "测试号");
    }

    #[tokio::test]
    async fn post_body_action_and_echo() {
        let (addr, _) = boot("").await;
        let body = r#"{"action":"get_login_info","echo":"abc"}"#;
        let raw = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (code, v) = call(addr, raw).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
        assert_eq!(v["echo"], "abc");
    }

    #[tokio::test]
    async fn post_action_path_with_top_level_params() {
        // 常见客户端写法：POST /send_group_msg，参数直接放 JSON 顶层
        let (addr, _) = boot("").await;
        let body = r#"{"group_id":20000002,"message":"hi"}"#;
        let raw = format!(
            "POST /send_group_msg HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (code, v) = call(addr, raw).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
        assert_eq!(v["data"]["dry_run"], true);
    }

    #[tokio::test]
    async fn unknown_action_1404() {
        let (addr, _) = boot("").await;
        let (code, v) = call(addr, get("/send_poke")).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 1404);
    }

    #[tokio::test]
    async fn token_required() {
        let (addr, _) = boot("s3cret").await;
        let (code, v) = call(addr, get("/get_status")).await;
        assert_eq!(code, 401);
        assert_eq!(v["retcode"], 1403);

        let raw = "GET /get_status HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer s3cret\r\n\r\n";
        let (code, v) = call(addr, raw.to_string()).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
    }

    async fn next_json(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    ) -> Value {
        loop {
            match ws.next().await {
                Some(Ok(WsMessage::Text(t))) => return serde_json::from_str(t.as_str()).unwrap(),
                Some(Ok(_)) => continue,
                other => panic!("WS 提前结束：{other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn ws_lifecycle_action_and_event() {
        let (addr, st) = boot("").await;
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/"))
            .await
            .unwrap();

        let first = next_json(&mut ws).await;
        assert_eq!(first["post_type"], "meta_event");
        assert_eq!(first["meta_event_type"], "lifecycle");
        assert_eq!(first["sub_type"], "connect");

        ws.send(WsMessage::Text(
            r#"{"action":"get_status","echo":"e1"}"#.into(),
        ))
        .await
        .unwrap();
        let resp = next_json(&mut ws).await;
        assert_eq!(resp["retcode"], 0);
        assert_eq!(resp["echo"], "e1");

        st.publish(json!({"post_type": "message", "message_type": "private", "user_id": 1}));
        let ev = next_json(&mut ws).await;
        assert_eq!(ev["post_type"], "message");
    }

    #[tokio::test]
    async fn ws_token_rejected() {
        let (addr, _) = boot("s3cret").await;
        assert!(
            tokio_tungstenite::connect_async(format!("ws://{addr}/"))
                .await
                .is_err()
        );
        assert!(
            tokio_tungstenite::connect_async(format!("ws://{addr}/?access_token=s3cret"))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn http_send_group_dry_run() {
        let (addr, _) = boot("").await;
        let body = r#"{"action":"send_group_msg","params":{"group_id":"20000002","message":[{"type":"text","data":{"text":"hi"}}]},"echo":1}"#;
        let raw = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (code, v) = call(addr, raw).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
        assert_eq!(v["data"]["dry_run"], true);
        assert!(v["data"]["message_id"].as_i64().unwrap() > 0);
        assert_eq!(v["echo"], 1);
    }

    #[tokio::test]
    async fn http_send_group_real_path() {
        let (addr, st) = boot("").await;
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().expect("宿主应收到发送请求");
            assert_eq!(out.request["params"]["group_id"], 20000002);
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":{"message_id":"9001"}}))
                .unwrap();
        });
        let body = r#"{"action":"send_group_msg","params":{"group_id":"20000002","message":"hi"},"echo":2}"#;
        let raw = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (code, v) = call(addr, raw).await;
        assert_eq!(code, 200);
        assert_eq!(v["retcode"], 0);
        assert!(v["data"].get("dry_run").is_none());
        let id = v["data"]["message_id"].as_i64().unwrap();
        assert_eq!(st.resolve_msg_id(id).as_deref(), Some("9001"));
        assert_eq!(v["echo"], 2);
    }

    #[tokio::test]
    async fn http_send_missing_target_1400() {
        let (addr, _) = boot("").await;
        let body = r#"{"action":"send_private_msg","params":{"message":"hi"}}"#;
        let raw = format!(
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (_, v) = call(addr, raw).await;
        assert_eq!(v["retcode"], 1400);
        assert!(v["message"].as_str().unwrap().contains("user_id"));
    }

    #[tokio::test]
    async fn http_get_style_send() {
        let (addr, _) = boot("").await;
        let (_, v) = call(addr, get("/send_private_msg?user_id=42&message=hi%20there")).await;
        assert_eq!(v["retcode"], 0);
        assert_eq!(v["data"]["dry_run"], true);
    }

    #[tokio::test]
    async fn ws_send_group_dry_run() {
        let (addr, _) = boot("").await;
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/"))
            .await
            .unwrap();
        let _ = next_json(&mut ws).await; // lifecycle
        ws.send(WsMessage::Text(
            r#"{"action":"send_group_msg","params":{"group_id":20000002,"message":"hi"},"echo":"s1"}"#
                .into(),
        ))
        .await
        .unwrap();
        let resp = next_json(&mut ws).await;
        assert_eq!(resp["retcode"], 0);
        assert_eq!(resp["data"]["dry_run"], true);
        assert_eq!(resp["echo"], "s1");
    }

    #[test]
    fn query_params_decoded() {
        let v = query_params("user_id=1&message=hi%20there%26you");
        assert_eq!(v["user_id"], "1");
        assert_eq!(v["message"], "hi there&you");
    }

    #[test]
    fn msg_id_map_stable() {
        let st = State::default();
        let a = st.intern_msg_id("raw-a");
        let b = st.intern_msg_id("raw-a");
        let c = st.intern_msg_id("raw-b");
        assert_ne!(a, 0);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(st.resolve_msg_id(a).as_deref(), Some("raw-a"));
        assert_eq!(st.resolve_msg_id(999_999), None);
        // 空 id 不占号，避免把「上游没给 message_id」映射成可撤回的假 id
        assert_eq!(st.intern_msg_id(""), 0);
    }

    #[test]
    fn dedupe_key_by_message_and_bridge_key() {
        assert_eq!(
            dedupe_key(&json!({"post_type":"message","message_id":12})).as_deref(),
            Some("m:12")
        );
        // message_id 0 不去重：没有 id 的消息本来就不该被当成同一条
        assert_eq!(
            dedupe_key(&json!({"post_type":"message","message_id":0})),
            None
        );
        assert_eq!(
            dedupe_key(&json!({"post_type":"notice","openqq_key":"recall:2:1:2"})).as_deref(),
            Some("n:recall:2:1:2")
        );
        // heartbeat 不参与去重
        assert_eq!(dedupe_key(&json!({"post_type":"meta_event"})), None);
    }

    #[test]
    fn seen_keys_只放行第一次() {
        let mut s = SeenKeys::default();
        assert!(s.mark("a"));
        assert!(!s.mark("a"));
        assert!(s.mark("b"));
    }

    #[test]
    fn 出站泵不依赖_ui_也能把动作送到桥接() {
        let st = Arc::new(State::default());
        let (otx, orx) = std::sync::mpsc::channel();
        st.attach_outbox(otx);
        let (br_tx, mut br_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut tx = crate::transport::Transport::default();
        tx.attach_bridge(br_tx);
        st.attach_transport(tx);

        let pump_state = st.clone();
        std::thread::spawn(move || pump_outbox(pump_state, orx));

        let (reply, rx) = tokio::sync::oneshot::channel();
        st.outbox()
            .unwrap()
            .send(Outbound {
                request: json!({"action": "get_group_list", "params": {}}),
                reply,
            })
            .unwrap();

        match br_rx.blocking_recv().expect("桥接应收到动作") {
            crate::transport::qqbridge::BridgeCmd::Action {
                request,
                data: Some(d),
                ..
            } => {
                assert_eq!(request["action"], "get_group_list");
                d.send(json!({"status": "ok", "retcode": 0})).unwrap();
            }
            _ => panic!("应收到带回传通道的动作"),
        }
        assert_eq!(rx.blocking_recv().unwrap()["retcode"], 0);
    }
}
