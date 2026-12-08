//! QQ 官方机器人（QQ Bot）最小客户端：访问凭证 + Gateway 长连接 + 群消息发送。
//!
//! 设计目标只有一个：RustQQ 自己的主机器人链路异常时，能用另一个官方 bot 身份
//! 往群里发一条告警。这里不接官方 bot 的聊天业务，不保存聊天内容；Gateway 只维护
//! 在线状态，并顺手记下最近 5 分钟的群消息 ID，用来走“被动回复”省主动额度。

use crate::health;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_tungstenite::tungstenite::Message;

const TOKEN_URL: &str = "https://api.bot.qq.com/app/getAppAccessToken";
const GATEWAY_URL: &str = "https://api.bot.qq.com/gateway";
const API_BASE: &str = "https://api.bot.qq.com";
const INTENT_GROUP_AND_C2C: u64 = 1 << 25;
const PASSIVE_WINDOW: Duration = Duration::from_secs(5 * 60);
const ACTIVE_MONTHLY_LIMIT: u32 = 4;

#[derive(Clone, Debug, Default)]
pub struct AlertConfig {
    pub enabled: bool,
    pub app_id: String,
    pub secret: String,
    pub group_openid: String,
    pub offline_after: u64,
    pub startup_grace: u64,
    pub main_stall: u64,
    pub repeat_min: u64,
    pub recover_notice: bool,
    pub monthly_limit: u32,
    pub test_text: String,
}

impl AlertConfig {
    /// 够不够连 Gateway：只差凭证也能先连上收群事件，不能因为没群 openid 就永远收不到群。
    pub fn has_credentials(&self) -> bool {
        !self.app_id.trim().is_empty() && !self.secret.trim().is_empty()
    }

    /// 够不够发消息：必须知道发到哪个群。
    pub fn ready(&self) -> bool {
        self.has_credentials() && !self.group_openid.trim().is_empty()
    }

    /// 只用于判断 Gateway 是否需要重连；不写日志。
    fn key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.app_id.trim(),
            self.secret.len(),
            fnv1a(self.secret.as_bytes())
        )
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Clone, Debug, Default)]
struct GatewayState {
    online: bool,
    session_id: String,
    last_error: String,
    last_event: String,
    last_ready: Option<Instant>,
}

#[derive(Clone, Debug, Default)]
pub struct UiStatus {
    pub gateway_online: bool,
    pub gateway_text: String,
    pub last_alert: String,
    pub last_sent: String,
    pub note: String,
    pub quota_used: u32,
    pub quota_limit: u32,
    pub passive_left: Option<u64>,
}

#[derive(Clone, Debug)]
struct Passive {
    msg_id: String,
    at: Instant,
    seq: u32,
}

#[derive(Clone, Debug)]
struct Quota {
    month: String,
    active_sent: u32,
}

impl Default for Quota {
    fn default() -> Self {
        Self {
            month: china_month(),
            active_sent: 0,
        }
    }
}

struct TokenCache {
    token: String,
    expires: Instant,
    /// AppID / Secret 的指纹；换凭证后不能继续用旧 token。
    key: String,
}

pub struct Shared {
    cfg: RwLock<AlertConfig>,
    gateway: RwLock<GatewayState>,
    pub ui: RwLock<UiStatus>,
    passive: Mutex<HashMap<String, Passive>>,
    recent_groups: Mutex<VecDeque<(String, Instant)>>,
    pending_group: Mutex<Option<String>>,
    token: Mutex<Option<TokenCache>>,
    quota: Mutex<Quota>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            cfg: RwLock::new(AlertConfig::default()),
            gateway: RwLock::new(GatewayState::default()),
            ui: RwLock::new(UiStatus::default()),
            passive: Mutex::new(HashMap::new()),
            recent_groups: Mutex::new(VecDeque::new()),
            pending_group: Mutex::new(None),
            token: Mutex::new(None),
            quota: Mutex::new(Quota::default()),
        })
    }

    pub fn set_cfg(&self, cfg: AlertConfig) {
        if let Ok(mut c) = self.cfg.write() {
            *c = cfg;
        }
    }

    pub fn cfg(&self) -> AlertConfig {
        self.cfg.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn ui(&self) -> UiStatus {
        let mut ui = self.ui.read().map(|u| u.clone()).unwrap_or_default();
        let cfg = self.cfg();
        ui.gateway_online = self.gateway.read().map(|g| g.online).unwrap_or(false);
        ui.quota_limit = cfg.monthly_limit.min(ACTIVE_MONTHLY_LIMIT);
        if let Ok(q) = self.quota.lock() {
            ui.quota_used = if q.month == china_month() {
                q.active_sent
            } else {
                0
            };
        }
        ui.passive_left = self.passive_left(&cfg.group_openid);
        ui
    }

    pub fn recent_groups(&self) -> Vec<String> {
        self.recent_groups
            .lock()
            .map(|g| g.iter().map(|(x, _)| x.clone()).collect())
            .unwrap_or_default()
    }

    /// 从插件 JSON 恢复最近群。旧版本没有这个字段，空列表也能正常工作。
    pub fn restore_groups(&self, groups: &[String]) {
        if let Ok(mut g) = self.recent_groups.lock() {
            g.clear();
            for s in groups.iter().filter(|s| !s.trim().is_empty()).take(8) {
                if !g.iter().any(|(x, _)| x == s) {
                    g.push_back((s.clone(), Instant::now()));
                }
            }
        }
    }

    pub fn clear_passive(&self) {
        if let Ok(mut m) = self.passive.lock() {
            m.clear();
        }
    }

    pub fn set_quota(&self, month: String, active_sent: u32) {
        if let Ok(mut q) = self.quota.lock() {
            q.month = month;
            q.active_sent = active_sent;
        }
    }

    pub fn quota(&self) -> (String, u32) {
        self.quota
            .lock()
            .map(|q| (q.month.clone(), q.active_sent))
            .unwrap_or_else(|_| (china_month(), 0))
    }

    pub fn note(&self, text: impl Into<String>) {
        if let Ok(mut u) = self.ui.write() {
            u.note = text.into();
        }
    }

    fn mark_gateway(&self, online: bool, text: impl Into<String>, err: impl Into<String>) {
        if let Ok(mut g) = self.gateway.write() {
            g.online = online;
            if online {
                g.last_error.clear();
                g.last_ready = Some(Instant::now());
            } else {
                g.last_error = err.into();
            }
            let t = text.into();
            if !t.is_empty() {
                g.last_event = t;
            }
        }
        if let Ok(mut u) = self.ui.write() {
            u.gateway_online = online;
        }
    }

    fn passive_left(&self, group: &str) -> Option<u64> {
        let map = self.passive.lock().ok()?;
        let p = map.get(group)?;
        let elapsed = p.at.elapsed();
        if elapsed >= PASSIVE_WINDOW {
            return None;
        }
        Some((PASSIVE_WINDOW - elapsed).as_secs())
    }

    fn remember_group(&self, group: &str) {
        if group.trim().is_empty() {
            return;
        }
        if let Ok(mut p) = self.pending_group.lock() {
            *p = Some(group.to_string());
        }
        if let Ok(mut g) = self.recent_groups.lock() {
            g.retain(|(x, _)| x != group);
            g.push_front((group.to_string(), Instant::now()));
            g.truncate(8);
        }
    }

    /// 取走“刚收到的群事件”里的 group_openid。
    /// 插件层只在配置为空时写入，避免覆盖用户手选的告警群。
    pub fn take_pending_group(&self) -> Option<String> {
        self.pending_group.lock().ok().and_then(|mut p| p.take())
    }

    fn remember_passive(&self, group: &str, msg_id: &str) {
        if group.trim().is_empty() || msg_id.trim().is_empty() {
            return;
        }
        self.remember_group(group);
        if let Ok(mut map) = self.passive.lock() {
            map.insert(
                group.to_string(),
                Passive {
                    msg_id: msg_id.to_string(),
                    at: Instant::now(),
                    seq: 0,
                },
            );
            map.retain(|_, p| p.at.elapsed() < PASSIVE_WINDOW);
        }
    }
}

pub struct Runtime {
    stop: Arc<AtomicBool>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn start(shared: Arc<Shared>) -> Result<Runtime, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let s1 = shared.clone();
    let st1 = stop.clone();
    std::thread::Builder::new()
        .name("rustqq-official-monitor".into())
        .spawn(move || monitor_loop(s1, st1))
        .map_err(|e| format!("启动官方监控线程失败：{e}"))?;
    let s2 = shared.clone();
    let st2 = stop.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("rustqq-official-gateway".into())
        .spawn(move || gateway_loop(s2, st2))
    {
        // 监控线程已经起来了，但 Gateway 线程没起来；让监控线程收到停止信号，
        // 避免留下一个只跑一半的 Runtime。
        stop.store(true, Ordering::Relaxed);
        return Err(format!("启动官方 Gateway 线程失败：{e}"));
    }
    Ok(Runtime { stop })
}

pub fn spawn_test(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("rustqq-official-test".into())
        .spawn(move || {
            let cfg = shared.cfg();
            if !cfg.enabled {
                shared.note("插件已停用，测试消息没有发送");
                return;
            }
            if !cfg.ready() {
                shared.note("AppID / ClientSecret / group_openid 还没填全，测试消息没有发送");
                return;
            }
            let text = if cfg.test_text.trim().is_empty() {
                "【RustQQ】官方机器人告警测试".to_string()
            } else {
                cfg.test_text.clone()
            };
            match send_group(&shared, &cfg, &text) {
                Ok(kind) => {
                    let note = format!("测试消息已发送（{kind}）");
                    shared.note(note.clone());
                    crate::logs::log(format!("[官方告警] {note}"));
                    if let Ok(mut u) = shared.ui.write() {
                        u.last_sent = format!("{} · {}", now_hm(), note);
                    }
                }
                Err(e) => {
                    shared.note(format!("测试发送失败：{e}"));
                    crate::logs::log(format!("[官方告警] 测试发送失败：{e}"));
                }
            }
        })
        .ok();
}

// ---------------- 监控 ----------------

#[derive(Default)]
struct Memory {
    boot: Option<Instant>,
    saw_ready: bool,
    bad_since: Option<Instant>,
    last_attempt: Option<Instant>,
    last_alert: Option<Instant>,
    was_alerted: bool,
    healthy_since: Option<Instant>,
    last_kind: String,
}

fn monitor_loop(shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let mut mem = Memory {
        boot: Some(Instant::now()),
        ..Default::default()
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let cfg = shared.cfg();
        if !cfg.enabled {
            shared.note("已停用");
            sleep_stop(&stop, Duration::from_secs(5));
            continue;
        }
        if !cfg.has_credentials() {
            shared.note("待配置 AppID / ClientSecret");
            sleep_stop(&stop, Duration::from_secs(5));
            continue;
        }
        if cfg.group_openid.trim().is_empty() {
            let online = shared.gateway.read().map(|g| g.online).unwrap_or(false);
            shared.note(if online {
                "官方通道在线，等 group_openid：群里 @ 一次机器人"
            } else {
                "官方通道重连中，等 group_openid"
            });
            sleep_stop(&stop, Duration::from_secs(5));
            continue;
        }
        let snap = health::snapshot();
        if let Some((kind, detail)) = evaluate(&cfg, &snap, &mut mem) {
            let allowed = mem
                .last_attempt
                .map(|t| t.elapsed() >= Duration::from_secs(30))
                .unwrap_or(true);
            if allowed {
                mem.last_attempt = Some(Instant::now());
                let text = alert_text(&cfg, &snap, &kind, &detail);
                match send_group(&shared, &cfg, &text) {
                    Ok(send_kind) => {
                        if kind == "已恢复" {
                            mem.was_alerted = false;
                            mem.bad_since = None;
                        } else {
                            mem.was_alerted = true;
                            mem.last_alert = Some(Instant::now());
                            mem.last_kind = kind.clone();
                        }
                        let note = format!("已发出{kind}告警（{send_kind}）");
                        shared.note(note.clone());
                        if let Ok(mut u) = shared.ui.write() {
                            u.last_alert = format!("{} · {}", now_hm(), note);
                            u.last_sent = format!("{} · {}", now_hm(), note);
                        }
                        crate::logs::log(format!("[官方告警] {note}"));
                    }
                    Err(e) => {
                        shared.note(format!("告警未发出：{e}"));
                    }
                }
            }
        } else {
            // 别在 Gateway 离线时还写“监控中”，会把重连状态盖掉。
            let online = shared.gateway.read().map(|g| g.online).unwrap_or(false);
            shared.note(if online {
                "监控中"
            } else {
                "官方通道重连中"
            });
        }
        sleep_stop(&stop, Duration::from_secs(5));
    }
}

fn evaluate(
    cfg: &AlertConfig,
    snap: &health::Snapshot,
    mem: &mut Memory,
) -> Option<(String, String)> {
    let now = Instant::now();
    let boot = mem.boot.get_or_insert(now);
    let main_stalled = snap.main_tick.elapsed() >= Duration::from_secs(cfg.main_stall.max(5));

    if main_stalled {
        if should_alert(cfg, mem, now) {
            return Some((
                "主循环无响应".into(),
                format!(
                    "RustQQ 主界面已 {} 秒没有刷新（可能是界面线程卡死、模态阻塞或进程假死）。",
                    snap.main_tick.elapsed().as_secs()
                ),
            ));
        }
        return None;
    }

    if snap.chain_ok {
        mem.saw_ready = true;
        mem.healthy_since.get_or_insert(now);
        if mem.was_alerted
            && cfg.recover_notice
            && mem
                .healthy_since
                .map(|t| t.elapsed() >= Duration::from_secs(10))
                .unwrap_or(false)
        {
            return Some((
                "已恢复".into(),
                "主机器人链路已恢复，RustQQ 重新在线。".into(),
            ));
        }
        if mem
            .healthy_since
            .map(|t| t.elapsed() >= Duration::from_secs(30))
            .unwrap_or(false)
        {
            mem.was_alerted = false;
            mem.bad_since = None;
        }
        return None;
    }

    mem.healthy_since = None;
    // 启动宽限：刚开程序时 QQ 登录还没完成，不要一上来就误报。
    if !mem.saw_ready && boot.elapsed() < Duration::from_secs(cfg.startup_grace.max(10)) {
        return None;
    }
    let since = *mem.bad_since.get_or_insert(now);
    if since.elapsed() < Duration::from_secs(cfg.offline_after.max(5)) {
        return None;
    }
    if should_alert(cfg, mem, now) {
        return Some((
            "主机器人离线".into(),
            format!(
                "链路已持续异常 {} 秒。当前模式：{}；账号：{}；链路：{}；最后状态：{}",
                since.elapsed().as_secs(),
                snap.mode,
                if snap.account_id > 0 {
                    snap.account_id.to_string()
                } else {
                    "未就绪".into()
                },
                if snap.chain_detail.is_empty() {
                    "未知"
                } else {
                    &snap.chain_detail
                },
                if snap.status.is_empty() {
                    "无"
                } else {
                    &snap.status
                }
            ),
        ));
    }
    None
}

fn should_alert(cfg: &AlertConfig, mem: &Memory, now: Instant) -> bool {
    if !mem.was_alerted {
        return true;
    }
    if cfg.repeat_min == 0 {
        return false;
    }
    mem.last_alert
        .map(|t| now.duration_since(t) >= Duration::from_secs(cfg.repeat_min * 60))
        .unwrap_or(true)
}

fn alert_text(cfg: &AlertConfig, snap: &health::Snapshot, kind: &str, detail: &str) -> String {
    let mut s = format!(
        "【RustQQ 告警】\n{kind}\n{detail}\n模式：{}｜账号：{}｜通道：{}\n时间：{}",
        snap.mode,
        if snap.account_id > 0 {
            snap.account_id.to_string()
        } else {
            "未就绪".into()
        },
        if snap.channel.is_empty() {
            "无"
        } else {
            snap.channel
        },
        now_hm()
    );
    if kind == "已恢复" {
        s.push_str("\n这条是恢复通知；如需关闭，请在 RustQQ 插件设置里关掉「恢复时通知」。");
    } else if cfg.recover_notice {
        s.push_str("\n恢复后会再发一条通知。");
    }
    clamp_text(s, 900)
}

// ---------------- Gateway ----------------

fn gateway_loop(shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            shared.mark_gateway(false, "", format!("创建 tokio 运行时失败：{e}"));
            return;
        }
    };
    let mut last_key = String::new();
    let mut backoff = 3u64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let cfg = shared.cfg();
        if !cfg.enabled || !cfg.has_credentials() {
            shared.mark_gateway(false, "待配置", "");
            sleep_stop(&stop, Duration::from_secs(3));
            continue;
        }
        let key = cfg.key();
        if key != last_key {
            last_key = key;
            shared.mark_gateway(false, "配置已更新，准备连接", "");
        }
        let res = rt.block_on(gateway_once(shared.clone(), cfg.clone(), stop.clone()));
        match res {
            Ok(()) => backoff = 3,
            Err(e) => {
                shared.mark_gateway(false, "Gateway 断开", e.clone());
                shared.note(format!("官方 Gateway：{e}"));
                crate::logs::log(format!("[官方告警] Gateway 断开：{e}"));
                sleep_stop(&stop, Duration::from_secs(backoff));
                backoff = (backoff * 2).min(60);
                continue;
            }
        }
        sleep_stop(&stop, Duration::from_secs(backoff));
    }
}

struct OfflineGuard(Arc<Shared>);
impl Drop for OfflineGuard {
    fn drop(&mut self) {
        self.0.mark_gateway(false, "Gateway 已断开", "连接结束");
    }
}

async fn gateway_once(
    shared: Arc<Shared>,
    cfg: AlertConfig,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let token = token_for(&shared, &cfg)?;
    let gateway = gateway_url(&token)?;
    let (mut ws, _) = tokio_tungstenite::connect_async(gateway.as_str())
        .await
        .map_err(|e| format!("连接 Gateway 失败：{e}"))?;
    let _guard = OfflineGuard(shared.clone());

    let first = tokio::time::timeout(Duration::from_secs(15), ws.next())
        .await
        .map_err(|_| "等待 Hello 超时".to_string())?
        .ok_or_else(|| "Gateway 未返回 Hello".to_string())?
        .map_err(|e| format!("读取 Hello 失败：{e}"))?;
    let hello = parse_msg(first)?;
    if hello.get("op").and_then(Value::as_i64) != Some(10) {
        return Err(format!("Gateway 首包不是 Hello：{}", clip_json(&hello)));
    }
    let heartbeat_ms = hello
        .pointer("/d/heartbeat_interval")
        .and_then(Value::as_i64)
        .unwrap_or(45_000)
        .clamp(5_000, 120_000) as u64;

    let identify = json!({
        "op": 2,
        "d": {
            "token": format!("QQBot {token}"),
            "intents": INTENT_GROUP_AND_C2C,
            "shard": [0, 1],
            "properties": {
                "$os": "windows",
                "$browser": "rustqq",
                "$device": "rustqq"
            }
        }
    });
    ws.send(Message::Text(identify.to_string().into()))
        .await
        .map_err(|e| format!("发送 Identify 失败：{e}"))?;

    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(heartbeat_ms),
        Duration::from_millis(heartbeat_ms),
    );
    let mut stop_tick = tokio::time::interval(Duration::from_secs(1));
    let mut last_seq: Option<i64> = None;
    let last_key = cfg.key();

    loop {
        tokio::select! {
            _ = stop_tick.tick() => {
                if stop.load(Ordering::Relaxed) {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
                // 设置页改了 AppID / Secret：主动断开，让外层用新配置重连。
                if shared.cfg().key() != last_key {
                    return Err("配置已更新，重连".into());
                }
            }
            _ = heartbeat.tick() => {
                let p = json!({"op": 1, "d": last_seq});
                ws.send(Message::Text(p.to_string().into()))
                    .await
                    .map_err(|e| format!("发送心跳失败：{e}"))?;
            }
            msg = ws.next() => {
                let Some(msg) = msg else { return Err("Gateway 连接已关闭".into()); };
                let msg = msg.map_err(|e| format!("Gateway 读取失败：{e}"))?;
                match msg {
                    Message::Text(t) => {
                        let v: Value = serde_json::from_str(t.as_str())
                            .map_err(|e| format!("Gateway JSON 解析失败：{e}"))?;
                        if let Some(seq) = v.get("s").and_then(Value::as_i64) {
                            last_seq = Some(seq);
                        }
                        match v.get("op").and_then(Value::as_i64) {
                            Some(0) => {
                                handle_dispatch(&shared, &v);
                            }
                            Some(7) => return Err("服务端要求重连".into()),
                            Some(9) => {
                                return Err("Identify 被拒绝（无效 session / token / intents）".into());
                            }
                            Some(11) => {}
                            Some(1) => {
                                let p = json!({"op": 1, "d": last_seq});
                                let _ = ws.send(Message::Text(p.to_string().into())).await;
                            }
                            _ => {}
                        }
                    }
                    Message::Ping(p) => {
                        let _ = ws.send(Message::Pong(p)).await;
                    }
                    Message::Close(_) => return Err("Gateway 收到 Close".into()),
                    _ => {}
                }
            }
        }
    }
}

fn handle_dispatch(shared: &Arc<Shared>, v: &Value) {
    let t = v.get("t").and_then(Value::as_str).unwrap_or("");
    let d = v.get("d").unwrap_or(&Value::Null);
    match t {
        "READY" => {
            let sid = d.get("session_id").and_then(Value::as_str).unwrap_or("");
            if let Ok(mut g) = shared.gateway.write() {
                g.online = true;
                g.session_id = sid.to_string();
                g.last_error.clear();
                g.last_event = "READY".into();
                g.last_ready = Some(Instant::now());
            }
            if let Ok(mut u) = shared.ui.write() {
                u.gateway_online = true;
                u.gateway_text = "官方通道在线".into();
            }
        }
        "RESUMED" => {
            if let Ok(mut g) = shared.gateway.write() {
                g.online = true;
                g.last_error.clear();
                g.last_event = "RESUMED".into();
            }
        }
        "GROUP_ADD_ROBOT" | "GROUP_MSG_RECEIVE" | "GROUP_MSG_REJECT" => {
            if let Some(g) = d.get("group_openid").and_then(Value::as_str) {
                shared.remember_group(g);
            }
        }
        "GROUP_AT_MESSAGE_CREATE" | "GROUP_MESSAGE_CREATE" => {
            let group = d.get("group_openid").and_then(Value::as_str).unwrap_or("");
            let id = d.get("id").and_then(Value::as_str).unwrap_or("");
            shared.remember_passive(group, id);
        }
        _ => {}
    }
}

fn parse_msg(msg: Message) -> Result<Value, String> {
    match msg {
        Message::Text(t) => {
            serde_json::from_str(t.as_str()).map_err(|e| format!("Gateway JSON 解析失败：{e}"))
        }
        Message::Binary(b) => {
            serde_json::from_slice(&b).map_err(|e| format!("Gateway JSON 解析失败：{e}"))
        }
        Message::Close(_) => Err("Gateway 在握手阶段关闭".into()),
        other => Err(format!("Gateway 非文本首包：{other:?}")),
    }
}

// ---------------- HTTP ----------------

fn token_for(shared: &Shared, cfg: &AlertConfig) -> Result<String, String> {
    if let Ok(t) = shared.token.lock() {
        if let Some(t) = t.as_ref() {
            if t.key == cfg.key() && t.expires > Instant::now() + Duration::from_secs(60) {
                return Ok(t.token.clone());
            }
        }
    }
    let body = json!({
        "appId": cfg.app_id.trim(),
        "clientSecret": cfg.secret.trim(),
    });
    let resp = ureq::post(TOKEN_URL)
        .timeout(Duration::from_secs(10))
        .set("Content-Type", "application/json")
        .send_json(body);
    let v = read_ureq(resp).map_err(|e| format!("获取 access_token 失败：{e}"))?;
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        if code != 0 {
            return Err(format!(
                "获取 access_token 失败：code {code} {}",
                v.get("message").and_then(Value::as_str).unwrap_or("")
            ));
        }
    }
    let token = v
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("获取 access_token 失败：{}", clip_json(&v)))?
        .to_string();
    let expires_in = v
        .get("expires_in")
        .and_then(as_i64_flex)
        .unwrap_or(7200)
        .max(120) as u64;
    if let Ok(mut t) = shared.token.lock() {
        *t = Some(TokenCache {
            token: token.clone(),
            expires: Instant::now() + Duration::from_secs(expires_in.saturating_sub(60)),
            key: cfg.key(),
        });
    }
    Ok(token)
}

fn gateway_url(token: &str) -> Result<String, String> {
    let resp = ureq::get(GATEWAY_URL)
        .timeout(Duration::from_secs(10))
        .set("Authorization", &format!("QQBot {token}"))
        .call();
    let v = read_ureq(resp).map_err(|e| format!("获取 Gateway 地址失败：{e}"))?;
    v.get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("获取 Gateway 地址失败：{}", clip_json(&v)))
}

fn send_group(shared: &Shared, cfg: &AlertConfig, text: &str) -> Result<&'static str, String> {
    if !cfg.enabled {
        return Err("插件已停用，不发送".into());
    }
    if !cfg.ready() {
        return Err("AppID / ClientSecret / group_openid 还没填全".into());
    }
    let online = shared.gateway.read().map(|g| g.online).unwrap_or(false);
    let token = token_for(shared, cfg)?;
    let group = cfg.group_openid.trim();
    let content = clamp_text(text.to_string(), 1800);

    // 优先走被动回复：5 分钟内有群消息上下文时不消耗每月 4 条主动额度。
    // Gateway 离线时不尝试被动（事件可能已过期），直接走主动消息；主动消息
    // 只依赖 REST/token，不应因为官方 WS 正在重连而把告警一起卡住。
    let passive = if online {
        shared
            .passive
            .lock()
            .ok()
            .and_then(|m| m.get(group).cloned())
            .filter(|p| p.at.elapsed() < PASSIVE_WINDOW)
    } else {
        None
    };
    if let Some(p) = passive {
        let seq = shared.passive.lock().ok().and_then(|mut m| {
            let slot = m.get_mut(group)?;
            if slot.seq >= 5 {
                m.remove(group);
                return None;
            }
            slot.seq += 1;
            Some(slot.seq)
        });
        if let Some(seq) = seq {
            let body = json!({
                "content": content,
                "msg_type": 0,
                "msg_id": p.msg_id,
                "msg_seq": seq,
            });
            match post_group_message(&token, cfg, group, body) {
                Ok(()) => return Ok("被动回复"),
                Err(e) => {
                    // 被动上下文可能已过期/已用完；清掉，下一次尝试主动消息。
                    if let Ok(mut m) = shared.passive.lock() {
                        m.remove(group);
                    }
                    return Err(format!("被动回复失败（已清掉上下文）：{e}"));
                }
            }
        }
    }

    let limit = cfg.monthly_limit.min(ACTIVE_MONTHLY_LIMIT);
    if limit == 0 {
        return Err("主动消息额度设为 0，且当前没有可用的被动回复窗口".into());
    }
    // 先原子占额度再发请求：测试发送和后台告警可能同时进来，不能都看到
    // “还剩 1 条”然后各发一条，把每月 4 条撑破。失败再回滚。
    let month = china_month();
    {
        let mut q = shared
            .quota
            .lock()
            .map_err(|_| "额度锁已损坏".to_string())?;
        if q.month != month {
            q.month = month.clone();
            q.active_sent = 0;
        }
        if q.active_sent >= limit {
            return Err(format!(
                "本月主动消息额度已用完（{}/{}）；等群里有人说话后 5 分钟内可走被动回复",
                q.active_sent, limit
            ));
        }
        q.active_sent = q.active_sent.saturating_add(1);
    }
    let body = json!({"content": content, "msg_type": 0});
    if let Err(e) = post_group_message(&token, cfg, group, body) {
        if let Ok(mut q) = shared.quota.lock() {
            if q.month == month {
                q.active_sent = q.active_sent.saturating_sub(1);
            }
        }
        return Err(e);
    }
    Ok("主动消息")
}

fn post_group_message(
    token: &str,
    cfg: &AlertConfig,
    group: &str,
    body: Value,
) -> Result<(), String> {
    let url = format!("{API_BASE}/v2/groups/{group}/messages");
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(8))
        .set("Authorization", &format!("QQBot {token}"))
        .set("X-Union-Appid", cfg.app_id.trim())
        .set("Content-Type", "application/json")
        .send_json(body);
    let v = read_ureq(resp)?;
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        if code != 0 {
            return Err(format!(
                "官方接口拒绝：code {code} {}",
                v.get("message").and_then(Value::as_str).unwrap_or("")
            ));
        }
    }
    if v.get("id").is_some()
        || v.get("timestamp").is_some()
        || v.get("code").and_then(Value::as_i64) == Some(0)
    {
        Ok(())
    } else {
        Err(format!("官方接口返回异常：{}", clip_json(&v)))
    }
}

fn read_ureq(resp: Result<ureq::Response, ureq::Error>) -> Result<Value, String> {
    match resp {
        Ok(r) => r
            .into_json::<Value>()
            .map_err(|e| format!("响应不是 JSON：{e}")),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", clip_text(&body, 300)))
        }
        Err(e) => Err(e.to_string()),
    }
}

fn as_i64_flex(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn clip_json(v: &Value) -> String {
    clip_text(&v.to_string(), 300)
}

fn clip_text(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn clamp_text(mut s: String, max: usize) -> String {
    if s.chars().count() > max {
        s = s.chars().take(max).collect::<String>() + "…";
    }
    s
}

// ---------------- 时间 / 额度 ----------------

fn now_hm() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    crate::util::fmt_time(secs)[..5].to_string()
}

pub fn china_month() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + 8 * 3600;
    let days = secs.div_euclid(86400);
    let (y, m, _) = civil_from_days(days);
    format!("{y:04}-{m:02}")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m as u32, d as u32)
}

fn sleep_stop(stop: &AtomicBool, dur: Duration) {
    let step = Duration::from_millis(250);
    let mut left = dur;
    while !left.is_zero() && !stop.load(Ordering::Relaxed) {
        let s = left.min(step);
        std::thread::sleep(s);
        left = left.saturating_sub(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 官方配置缺一不可() {
        let mut c = AlertConfig::default();
        assert!(!c.ready());
        assert!(!c.has_credentials());
        c.app_id = "1".into();
        c.secret = "s".into();
        // 只有凭证也够连 Gateway 收群事件，拿来 group_openid
        assert!(c.has_credentials());
        assert!(!c.ready());
        c.group_openid = "g".into();
        assert!(c.ready());
    }

    #[test]
    fn 群事件会挂起自动填入() {
        let s = Shared::new();
        s.remember_group("g1");
        assert_eq!(s.take_pending_group().as_deref(), Some("g1"));
        assert_eq!(s.take_pending_group(), None);
        s.remember_group("g1");
        s.remember_group("g2");
        assert_eq!(s.take_pending_group().as_deref(), Some("g2"));
    }

    #[test]
    fn 月度键按中国时区生成() {
        let m = china_month();
        assert_eq!(m.len(), 7);
        assert_eq!(&m[4..5], "-");
    }

    #[test]
    fn 月份切换后主动额度归零() {
        let q = Quota {
            month: "2000-01".into(),
            active_sent: 3,
        };
        assert_ne!(q.month, china_month());
    }

    #[test]
    fn 文本裁剪不会切坏中文() {
        let s = clamp_text("一二三四五".into(), 3);
        assert_eq!(s, "一二三…");
    }
}
