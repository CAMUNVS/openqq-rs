//! qq-idle-fallback：不注入、不读内存的 QQ 应急通道（Rust 原生 UIA）。
//!
//! 行为参考 Fish-YaoChen/qq-idle-input：默认只读；只有在「允许发送 + 可回白名单」
//! 同时命中时，才用 UIA + 真实键盘发一条纯文本。发送会抢前台约 2 秒。
//! 所有读取和发送都在后台线程做，UI 只收结果。
//!
//! 安全边界：
//! - 只读 Windows UIA 无障碍树，不注入 QQ 进程、不读内存；
//! - “打开会话”或“发送”会改变 QQ 当前会话；发送还会抢前台，UI 明确提示；
//! - 发送前检查键鼠空闲、会话标题、输入框回读；任一步对不上就停手；
//! - 多开 QQ 不猜账号：自动模式发现多个窗口时直接报错，要求填 PID；
//! - 不做定时轮询，不启动 qq-idle-input 的 8765 面板。

use super::Plugin;
use super::config::{Cfg, Field, boolean, int, multi, text};
use cpui::Ui;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError};

const ID: &str = "qq-idle-fallback";

const FIELDS: &[Field] = &[
    int(
        "qq_pid",
        "QQ 进程 PID",
        "0 = 自动；多于一个 QQ 时必须填，避免读错账号",
        0,
        0,
        999_999,
        "",
    ),
    text(
        "session",
        "目标会话名",
        "会话列表里显示的名字；打开、读取、发送时都用它",
        "",
    ),
    int(
        "max_messages",
        "最多读取条数",
        "只取最近 N 条，避免一次读太多卡住 QQ",
        20,
        1,
        50,
        "条",
    ),
    boolean(
        "show_time",
        "显示时间分隔",
        "把 QQ 的“昨天 18:21”这类时间戳带出来",
        true,
    ),
    boolean(
        "allow_send",
        "允许向可回白名单发送",
        "默认关闭；只有下方白名单里的会话能发，其他仍然只读",
        false,
    ),
    int(
        "min_idle_ms",
        "发送前空闲门槛",
        "从其他程序触发时，检测到你还在用键鼠就等这么久再发；手动点确认不受影响；0 = 不检查",
        1200,
        0,
        10_000,
        "ms",
    ),
    multi(
        "send_text",
        "要发送的文本",
        "纯文本；发送会抢前台约 1.8–2.4 秒，全屏程序可能还原不回来",
        "",
        4,
    ),
];

#[derive(Clone, Debug)]
struct WindowInfo {
    pid: u32,
    hwnd: isize,
    title: String,
    visible: bool,
    w: i32,
    h: i32,
}

#[derive(Clone, Debug)]
struct Session {
    name: String,
    time: String,
    preview: String,
}

#[derive(Clone, Debug)]
struct Message {
    time: String,
    who: String,
    content: String,
}

#[derive(Debug)]
enum IdleResult {
    Windows(Vec<WindowInfo>),
    Sessions(Vec<Session>),
    Messages {
        session: String,
        items: Vec<Message>,
        opened: bool,
    },
    Sent {
        session: String,
        preview: String,
    },
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Scan,
    Sessions,
    CurrentMessages,
    OpenAndRead,
    Send,
}

pub struct QqIdleFallback {
    cfg: Cfg,
    enabled: bool,
    rx: Option<Receiver<IdleResult>>,
    busy: bool,
    last: String,
    lines: Vec<String>,
    note: String,
    whitelist: Vec<String>,
    send_armed: bool,
    /// 预演通过时的（QQ PID，会话名，发送文本）。任何一项改过都必须重新预演，
    /// 避免预演 A、确认时却把 B 发出去，或换了 QQ 账号还沿用旧预演。
    armed_for: Option<(i64, String, String)>,
    dirty: bool,
}

impl Default for QqIdleFallback {
    fn default() -> Self {
        Self {
            cfg: Cfg::default(),
            enabled: false,
            rx: None,
            busy: false,
            last: String::new(),
            lines: Vec::new(),
            note: "默认只读；白名单内且允许发送时可发纯文本。".into(),
            whitelist: Vec::new(),
            send_armed: false,
            armed_for: None,
            dirty: false,
        }
    }
}

impl QqIdleFallback {
    fn spawn(&mut self, action: Action) {
        if !self.enabled {
            self.note = "插件已停用；先打开右上角「启用这个插件」再操作".into();
            return;
        }
        if self.busy {
            self.note = "上一次读取或发送还没结束".into();
            return;
        }
        // 发送动作在最低层再校验一次：以后即使有别的入口调用 spawn，
        // 也不能绕过「启用 + allow_send + 白名单 + 非空文本」。
        if action == Action::Send {
            if let Err(e) = self.validate_send() {
                self.send_armed = false;
                self.armed_for = None;
                self.note = e;
                return;
            }
        }
        let pid = self.cfg.i("qq_pid").max(0) as u32;
        let session = self.cfg.s("session").trim().to_string();
        let max = self.cfg.i("max_messages").clamp(1, 50) as usize;
        let show_time = self.cfg.b("show_time");
        let send_text = self.cfg.s("send_text").trim().to_string();
        let min_idle_ms = self.cfg.i("min_idle_ms").clamp(0, 10_000) as u32;
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.busy = true;
        self.note = if action == Action::Send {
            "发送中…".into()
        } else {
            "读取中…".into()
        };
        let spawned = std::thread::Builder::new()
            .name("rustqq-qq-idle".into())
            .spawn(move || {
                let result = run(
                    action,
                    pid,
                    &session,
                    max,
                    show_time,
                    &send_text,
                    min_idle_ms,
                );
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            // 线程没起来时不能把 busy 永久挂在 true；否则以后所有按钮都点不动。
            self.rx = None;
            self.busy = false;
            self.send_armed = false;
            self.armed_for = None;
            self.note = "后台线程启动失败，什么都没做；请重试".into();
        }
    }

    fn validate_send(&self) -> Result<(), String> {
        if !self.enabled {
            return Err("插件已停用；先打开右上角「启用这个插件」再发送".into());
        }
        if self.busy {
            return Err("上一次读取或发送还没结束".into());
        }
        if !self.cfg.b("allow_send") {
            return Err("先在配置里打开「允许向可回白名单发送」".into());
        }
        let target = self.cfg.s("session").trim();
        if target.is_empty() {
            return Err("先填目标会话名".into());
        }
        if !self.whitelist.iter().any(|x| x == target) {
            return Err(format!("「{target}」不在可回白名单里，只能读"));
        }
        let text = self.cfg.s("send_text").trim();
        if text.is_empty() {
            return Err("要发送的文本为空".into());
        }
        if text.chars().count() > 1000 {
            return Err("一次最多发 1000 字".into());
        }
        Ok(())
    }

    fn armed_signature(&self) -> (i64, String, String) {
        (
            self.cfg.i("qq_pid"),
            self.cfg.s("session").trim().to_string(),
            self.cfg.s("send_text").trim().to_string(),
        )
    }

    fn validate_armed(&self) -> Result<(), String> {
        self.validate_send()?;
        if self.armed_for.as_ref() != Some(&self.armed_signature()) {
            return Err("目标会话或发送文本在预演后改过了，请重新预演".into());
        }
        Ok(())
    }

    fn send_target_allowed(&self) -> bool {
        let target = self.cfg.s("session").trim();
        !target.is_empty() && self.whitelist.iter().any(|x| x == target)
    }

    fn set_whitelist(&mut self, text: &str) {
        let mut out: Vec<String> = Vec::new();
        for line in text.lines() {
            let s = line.trim();
            if !s.is_empty() && !out.iter().any(|x| x == s) {
                out.push(s.to_string());
            }
        }
        if out != self.whitelist {
            self.whitelist = out;
            self.send_armed = false;
            self.armed_for = None;
            self.dirty = true;
        }
    }

    fn drain(&mut self) {
        let Some(rx) = self.rx.take() else { return };
        match rx.try_recv() {
            Ok(res) => {
                self.busy = false;
                match res {
                    IdleResult::Windows(w) => {
                        self.lines = w
                            .iter()
                            .map(|x| {
                                format!(
                                    "PID {} · {}x{} · {} · {}",
                                    x.pid,
                                    x.w,
                                    x.h,
                                    if x.visible { "可见" } else { "隐藏" },
                                    if x.title.is_empty() {
                                        "（无标题）"
                                    } else {
                                        &x.title
                                    }
                                )
                            })
                            .collect();
                        self.note = format!("找到 {} 个 QQ 主窗口", w.len());
                    }
                    IdleResult::Sessions(s) => {
                        self.lines = s
                            .iter()
                            .map(|x| {
                                let mut line = x.name.clone();
                                if !x.time.is_empty() {
                                    line.push_str("  ");
                                    line.push_str(&x.time);
                                }
                                if !x.preview.is_empty() {
                                    line.push_str("  ｜ ");
                                    line.push_str(&x.preview);
                                }
                                line
                            })
                            .collect();
                        self.note = format!("读到 {} 个会话", s.len());
                    }
                    IdleResult::Messages {
                        session,
                        items,
                        opened,
                    } => {
                        self.lines = items
                            .iter()
                            .map(|m| {
                                let mut line = String::new();
                                if !m.time.is_empty() {
                                    line.push('[');
                                    line.push_str(&m.time);
                                    line.push_str("] ");
                                }
                                line.push_str(&m.who);
                                line.push_str("：");
                                line.push_str(&m.content);
                                line
                            })
                            .collect();
                        self.note = format!(
                            "{}「{}」读到 {} 条消息",
                            if opened { "已打开" } else { "当前会话" },
                            if session.is_empty() {
                                "未命名"
                            } else {
                                &session
                            },
                            items.len()
                        );
                    }
                    IdleResult::Sent { session, preview } => {
                        self.lines = vec![format!("已发送到「{session}」：{preview}")];
                        self.note = format!("已发送到「{session}」");
                    }
                    IdleResult::Error(e) => {
                        self.lines.clear();
                        self.note = e;
                    }
                }
                self.last = self.note.clone();
            }
            Err(TryRecvError::Empty) => {
                self.rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {
                self.busy = false;
                self.note = "后台线程意外退出".into();
            }
        }
    }
}

impl Plugin for QqIdleFallback {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "QQ 应急通道"
    }

    fn version(&self) -> &'static str {
        env!("RUSTQQ_VERSION_STR")
    }

    fn desc(&self) -> &'static str {
        "注入链路失效时，用 Windows UIA 读 QQ 会话；只有可回白名单能发纯文本。不注入、不读内存。"
    }

    fn mark(&self) -> &'static str {
        "急"
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            // 停用时清掉预演状态，重新启用后必须重新预演。
            self.send_armed = false;
            self.armed_for = None;
        }
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    fn cfg(&self) -> &Cfg {
        &self.cfg
    }

    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        self.drain();
        ui.text("默认只读；只有「允许发送 + 可回白名单」同时命中，才会发一条纯文本。")
            .text_sm()
            .muted();
        ui.text("打开会话或发送都会切换 QQ 当前会话；发送还会抢前台约 1.8–2.4 秒，全屏程序可能还原不回来。")
            .text_sm()
            .muted();
        if self.busy {
            ui.text("处理中…").text_sm().muted();
        } else if !self.note.is_empty() {
            ui.text(self.note.clone()).text_sm().muted();
        }

        ui.row().w_fill().gap(8).children(|ui| {
            if ui.button("扫描 QQ 窗口").ghost().clicked() {
                self.spawn(Action::Scan);
            }
            if ui.button("刷新会话").ghost().clicked() {
                self.spawn(Action::Sessions);
            }
            if ui.button("读取当前聊天").ghost().clicked() {
                self.spawn(Action::CurrentMessages);
            }
            if ui.button("打开并读取").primary().clicked() {
                self.spawn(Action::OpenAndRead);
            }
        });

        let max = 40usize;
        for line in self.lines.iter().take(max) {
            ui.text(line.clone()).text_sm();
        }
        if self.lines.len() > max {
            ui.text(format!(
                "……还有 {} 条，先只显示前 {max} 条",
                self.lines.len() - max
            ))
            .text_sm()
            .muted();
        }
        if self.lines.is_empty() && !self.busy {
            ui.text("点上面的按钮开始；会话名可以留空，先「刷新会话」看名字。")
                .text_sm()
                .muted();
        }

        ui.separator();
        ui.text("可回白名单").font_bold();
        ui.text("一行一个会话名；只有这里列出的会话能发送，其他会话仍然只读。")
            .text_sm()
            .muted();
        let mut wl = self.whitelist.join("\n");
        if ui.text_input(&mut wl).multiline(4).w_fill().changed() {
            self.set_whitelist(&wl);
        }
        let target = self.cfg.s("session").trim().to_string();
        let allowed = !target.is_empty() && self.whitelist.iter().any(|x| x == &target);
        ui.text(format!(
            "目标「{}」：{}",
            if target.is_empty() { "未填" } else { &target },
            if allowed { "可回" } else { "只读" }
        ))
        .text_sm()
        .muted();
        ui.text("发送前会检查：会话标题、键鼠空闲、输入框回读；任一步对不上就停手。")
            .text_sm()
            .muted();

        ui.row().w_fill().gap(8).children(|ui| {
            if !self.send_armed {
                if ui.button("预演发送").ghost().clicked() {
                    match self.validate_send() {
                        Ok(()) => {
                            let sig = self.armed_signature();
                            self.send_armed = true;
                            self.armed_for = Some(sig);
                            self.note = "预演通过：再点「确认发送」才会真的发".into();
                        }
                        Err(e) => {
                            self.send_armed = false;
                            self.armed_for = None;
                            self.note = e;
                        }
                    }
                }
            } else {
                if ui.button("确认发送（抢前台）").primary().clicked() {
                    match self.validate_armed() {
                        Ok(()) => {
                            self.spawn(Action::Send);
                            self.send_armed = false;
                            self.armed_for = None;
                        }
                        Err(e) => {
                            self.send_armed = false;
                            self.armed_for = None;
                            self.note = e;
                        }
                    }
                }
                if ui.button("取消").ghost().clicked() {
                    self.send_armed = false;
                    self.armed_for = None;
                    self.note = "已取消发送".into();
                }
            }
        });
        ui.text("限制：只能读/发纯文本；图片 / 语音 / 文件 / 表情都不支持；不能替代 NapCat / SnowLuma。")
            .text_sm()
            .muted();
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn save(&self) -> Value {
        // 先把 schema 配置写进去，再写插件自己的顶层字段。
        // 反过来会被 Cfg::absorb 读进来的旧值（例如 last）覆盖。
        let mut v = Value::Object(serde_json::Map::new());
        self.cfg.merge_into(&mut v);
        if let Some(o) = v.as_object_mut() {
            o.insert("last".into(), json!(self.last));
            o.insert("whitelist".into(), json!(self.whitelist));
        }
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        self.last = v
            .get("last")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut out: Vec<String> = Vec::new();
        if let Some(a) = v.get("whitelist").and_then(Value::as_array) {
            for s in a.iter().filter_map(Value::as_str).map(str::trim) {
                if !s.is_empty() && !out.iter().any(|x| x == s) {
                    out.push(s.to_string());
                }
            }
        }
        self.whitelist = out;
        self.send_armed = false;
        self.armed_for = None;
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg.reset(fields);
        self.lines.clear();
        self.last.clear();
        self.whitelist.clear();
        self.send_armed = false;
        self.armed_for = None;
        self.note = "默认只读；白名单内且允许发送时可发纯文本。".into();
        self.dirty = true;
    }

    fn status_text(&self) -> String {
        if !self.enabled {
            "已停用".into()
        } else if self.busy {
            "处理中…".into()
        } else if self.lines.is_empty() {
            "只读 · 未读取".into()
        } else if self.cfg.b("allow_send") && self.send_target_allowed() {
            format!("可回 · {} 条结果", self.lines.len())
        } else {
            format!("只读 · {} 条结果", self.lines.len())
        }
    }
}

fn run(
    action: Action,
    pid: u32,
    session: &str,
    max: usize,
    show_time: bool,
    send_text: &str,
    min_idle_ms: u32,
) -> IdleResult {
    #[cfg(windows)]
    {
        match uia::run(action, pid, session, max, show_time, send_text, min_idle_ms) {
            Ok(r) => r,
            Err(e) => IdleResult::Error(e),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (action, pid, session, max, show_time, send_text, min_idle_ms);
        IdleResult::Error("QQ 应急通道只支持 Windows".into())
    }
}

#[cfg(windows)]
mod uia {
    use super::*;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationElementArray,
        IUIAutomationInvokePattern, IUIAutomationTextPattern, IUIAutomationTreeWalker,
        TreeScope_Children, TreeScope_Descendants, UIA_CONTROLTYPE_ID, UIA_GroupControlTypeId,
        UIA_InvokePatternId, UIA_TextControlTypeId, UIA_TextPatternId,
    };
    use windows_sys::Win32::Foundation::{BOOL, CloseHandle, HWND as SysHwnd, LPARAM, RECT};
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, LASTINPUTINFO, SendInput, VIRTUAL_KEY, VK_A,
        VK_CONTROL, VK_DELETE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowPlacement, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SW_RESTORE, SW_SHOWNOACTIVATE, SetForegroundWindow, ShowWindow, WINDOWPLACEMENT,
    };

    pub fn run(
        action: Action,
        pid: u32,
        session: &str,
        max: usize,
        show_time: bool,
        send_text: &str,
        min_idle_ms: u32,
    ) -> Result<IdleResult, String> {
        if action == Action::Scan {
            let wins = qq_windows();
            if wins.is_empty() {
                return Err("没找到 QQ.exe 的 Chrome_WidgetWin_1 窗口；QQ 启动了吗？".into());
            }
            return Ok(IdleResult::Windows(wins));
        }
        // 最小化的 Chromium 窗口会把无障碍树收成 9 个壳节点；
        // 读会话/打开会话前先“不激活地恢复”，否则会误读成空列表。
        if matches!(
            action,
            Action::Sessions | Action::OpenAndRead | Action::Send
        ) {
            wake_minimized(pid);
        }
        let win = pick_window(pid)?;
        let uia = Uia::new(win.hwnd)?;
        match action {
            Action::Sessions => Ok(IdleResult::Sessions(uia.sessions()?)),
            Action::CurrentMessages => {
                let items = uia.messages(max, show_time)?;
                Ok(IdleResult::Messages {
                    session: uia.current_header().unwrap_or_else(|| win.title.clone()),
                    items,
                    opened: false,
                })
            }
            Action::OpenAndRead => {
                let target = session.trim();
                if target.is_empty() {
                    return Err("「打开并读取」要先在设置里填目标会话名".into());
                }
                uia.open_session(target)?;
                let items = uia.messages(max, show_time)?;
                Ok(IdleResult::Messages {
                    session: target.to_string(),
                    items,
                    opened: true,
                })
            }
            Action::Send => {
                let target = session.trim();
                if target.is_empty() {
                    return Err("发送前要先在设置里填目标会话名".into());
                }
                if send_text.trim().is_empty() {
                    return Err("要发送的文本为空".into());
                }
                if send_text.chars().count() > 1000 {
                    return Err("一次最多发 1000 字".into());
                }
                uia.send_message(target, send_text.trim(), min_idle_ms)
            }
            Action::Scan => unreachable!(),
        }
    }

    #[cfg(test)]
    pub(super) fn debug_tree(hwnd: isize) -> Result<String, String> {
        let u = Uia::new(hwnd)?;
        let all = u.descendants(&u.root)?;
        let mut s = format!(
            "root {} / {}；后代 {}\n",
            class(&u.root),
            name(&u.root),
            all.len()
        );
        for e in all.iter().take(40) {
            s.push_str(&format!(
                "ct={} class={} name={}\n",
                control_type(e).0,
                class(e),
                name(e)
            ));
        }
        Ok(s)
    }

    fn looks_like_time(s: &str) -> bool {
        let s = s.trim();
        if s.is_empty() {
            return false;
        }
        s.contains(':')
            || s.contains('：')
            || s.starts_with("昨天")
            || s.starts_with("前天")
            || s.starts_with("星期")
            || s.starts_with("周")
            || s.contains("上午")
            || s.contains("下午")
            || s.contains('/')
            || (s.contains('月') && s.contains('日'))
            || s == "刚刚"
    }

    /// 会话行的文本可能是 [名字, 时间, 预览]；有未读角标时是
    /// [名字, 时间, 预览片段, 未读数字]。第二个不是时间时按“名字 + 预览”解析。
    pub(super) fn parse_session_texts(texts: &[String]) -> Option<Session> {
        let name = texts.first()?.trim();
        if name.is_empty() {
            return None;
        }
        let mut idx = 1;
        let mut time = String::new();
        if texts.len() > 1 && looks_like_time(&texts[1]) {
            time = texts[1].trim().to_string();
            idx = 2;
        }
        let preview = texts
            .get(idx..)
            .map(|rest| rest.join(""))
            .unwrap_or_default();
        Some(Session {
            name: name.to_string(),
            time,
            preview: preview.trim().to_string(),
        })
    }

    struct Uia {
        _com: ComGuard,
        uia: IUIAutomation,
        root: IUIAutomationElement,
        hwnd: isize,
    }

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    impl Uia {
        fn new(hwnd: isize) -> Result<Self, String> {
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED)
                    .ok()
                    .map_err(|e| format!("COM 初始化失败：{e}"))?;
            }
            let com = ComGuard;
            let uia: IUIAutomation = unsafe {
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("创建 UIAutomation 失败：{e}"))?
            };
            let root = unsafe {
                uia.ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void))
                    .map_err(|e| format!("拿到 QQ 窗口的 UIA 根节点失败：{e}"))?
            };
            Ok(Self {
                _com: com,
                uia,
                root,
                hwnd,
            })
        }

        fn descendants(
            &self,
            e: &IUIAutomationElement,
        ) -> Result<Vec<IUIAutomationElement>, String> {
            let cond = unsafe { self.uia.CreateTrueCondition().map_err(|e| e.to_string())? };
            let arr = unsafe {
                e.FindAll(TreeScope_Descendants, &cond)
                    .map_err(|e| format!("枚举 UIA 元素失败：{e}"))?
            };
            collect(&arr)
        }

        fn children(&self, e: &IUIAutomationElement) -> Result<Vec<IUIAutomationElement>, String> {
            let cond = unsafe { self.uia.CreateTrueCondition().map_err(|e| e.to_string())? };
            let arr = unsafe {
                e.FindAll(TreeScope_Children, &cond)
                    .map_err(|e| format!("枚举 UIA 子元素失败：{e}"))?
            };
            collect(&arr)
        }

        fn walker(&self) -> Result<IUIAutomationTreeWalker, String> {
            unsafe { self.uia.ControlViewWalker().map_err(|e| e.to_string()) }
        }

        /// QQ 的会话行经常是 recent-contact-item → item__content → Text；
        /// 直接读 recent-contact-item 的 Children 会得到空列表。这里向下看一层，
        /// 并跳过“1条未读”后面的数字角标。
        fn row_content_texts(&self, e: &IUIAutomationElement) -> Vec<String> {
            let mut out = Vec::new();
            let Ok(kids) = self.children(e) else {
                return out;
            };
            for k in kids {
                let ct = control_type(&k);
                if ct == UIA_TextControlTypeId {
                    let n = name(&k);
                    if !n.is_empty() {
                        out.push(n);
                    }
                } else if ct == UIA_GroupControlTypeId && name(&k).contains("未读") {
                    break;
                }
            }
            out
        }

        fn row_texts(&self, e: &IUIAutomationElement) -> Vec<String> {
            let cls = class(e);
            if cls.contains("recent-contact-item") {
                if let Ok(kids) = self.children(e) {
                    for k in kids {
                        if class(&k).contains("item__content") {
                            return self.row_content_texts(&k);
                        }
                    }
                }
            }
            if cls.contains("item__content") {
                return self.row_content_texts(e);
            }
            self.text_children(e).unwrap_or_default()
        }

        fn sessions(&self) -> Result<Vec<Session>, String> {
            let all = self.descendants(&self.root)?;
            let mut out: Vec<Session> = Vec::new();
            for e in &all {
                if !class(e).starts_with("recent-contact-item") {
                    continue;
                }
                let Some(s) = parse_session_texts(&self.row_texts(e)) else {
                    continue;
                };
                if !out
                    .iter()
                    .any(|x| x.name == s.name && x.preview == s.preview)
                {
                    out.push(s);
                }
                if out.len() >= 200 {
                    break;
                }
            }
            // 有些 QQ 版本的会话行没有 recent-contact-item 类名；退回左侧栏的
            // Group 行（qq-idle-input 的老办法），但只收左半边，避免把消息气泡当会话。
            if out.is_empty() {
                for e in &all {
                    if control_type(e) != UIA_GroupControlTypeId || !self.in_left_sidebar(e) {
                        continue;
                    }
                    let Some(s) = parse_session_texts(&self.row_texts(e)) else {
                        continue;
                    };
                    if !out
                        .iter()
                        .any(|x| x.name == s.name && x.preview == s.preview)
                    {
                        out.push(s);
                    }
                }
            }
            Ok(out)
        }

        /// 会话列表在左侧栏；消息气泡也是 Group，不能把气泡当会话行。
        fn in_left_sidebar(&self, e: &IUIAutomationElement) -> bool {
            let (Ok(root), Ok(r)) = (unsafe { self.root.CurrentBoundingRectangle() }, unsafe {
                e.CurrentBoundingRectangle()
            }) else {
                return false;
            };
            let width = root.right - root.left;
            width > 0
                && r.right > r.left
                && r.bottom > r.top
                && r.left < root.left + width * 35 / 100
        }

        fn text_children(&self, e: &IUIAutomationElement) -> Result<Vec<String>, String> {
            let kids = self.children(e)?;
            let mut out = Vec::new();
            for k in kids {
                if control_type(&k) == UIA_TextControlTypeId {
                    let n = name(&k);
                    if !n.is_empty() {
                        out.push(n);
                    }
                }
            }
            Ok(out)
        }

        fn current_header(&self) -> Option<String> {
            let all = self.descendants(&self.root).ok()?;
            all.iter()
                .find(|e| class(e) == "chat-header__contact-name")
                .map(name)
                .filter(|s| !s.is_empty())
        }

        fn open_session(&self, target: &str) -> Result<(), String> {
            ensure_visible(self.hwnd)?;
            if self.current_header().as_deref() == Some(target) {
                return Ok(());
            }
            let all = self.descendants(&self.root)?;
            let mut row = None;
            // 先认真实类名；没有再退回左侧栏的 Group 行，绝不能把消息气泡当会话。
            for e in &all {
                if !class(e).starts_with("recent-contact-item") {
                    continue;
                }
                let Some(s) = parse_session_texts(&self.row_texts(e)) else {
                    continue;
                };
                if s.name == target {
                    row = Some(e.clone());
                    break;
                }
            }
            if row.is_none() {
                for e in &all {
                    if control_type(e) != UIA_GroupControlTypeId || !self.in_left_sidebar(e) {
                        continue;
                    }
                    let Some(s) = parse_session_texts(&self.row_texts(e)) else {
                        continue;
                    };
                    if s.name == target {
                        row = Some(e.clone());
                        break;
                    }
                }
            }
            let Some(row) = row else {
                return Err(format!(
                    "会话列表里没有「{target}」（只认会话行，不认同名元素）"
                ));
            };
            let walker = self.walker()?;
            let mut cur = Some(row);
            let mut clicked = false;
            for _ in 0..6 {
                let Some(e) = cur else { break };
                if let Ok(inv) = unsafe {
                    e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                } {
                    let _ = unsafe { inv.Invoke() };
                    clicked = true;
                    break;
                }
                cur = unsafe { walker.GetParentElement(&e).ok() };
            }
            if !clicked {
                return Err(format!("「{target}」这一行不支持 Invoke，没法安全打开"));
            }
            // 等标题真的变成目标名；绝不能拿旧标题误判。
            for _ in 0..12 {
                std::thread::sleep(std::time::Duration::from_millis(300));
                if self.current_header().as_deref() == Some(target) {
                    return Ok(());
                }
            }
            Err(format!(
                "点了「{target}」，3 秒多后标题还没变；可能没进对会话，已停手"
            ))
        }

        fn messages(&self, max: usize, show_time: bool) -> Result<Vec<Message>, String> {
            let all = self.descendants(&self.root)?;
            let walker = self.walker()?;
            let mut out = Vec::new();
            let mut last_time = String::new();
            for e in &all {
                let cls = class(e);
                if cls.starts_with("message__timestamp") {
                    if let Ok(t) = self.text_children(e) {
                        if let Some(t) = t.first() {
                            last_time = t.clone();
                        }
                    }
                    continue;
                }
                if !cls.starts_with("msg-content-container") {
                    continue;
                }
                if ancestor_has_class(&walker, e, "msg-content-container") {
                    continue;
                }
                let mine = cls.contains("container--self");
                let mut seen = std::collections::HashSet::new();
                let mut body = Vec::new();
                if let Ok(texts) = self.descendants(e) {
                    for t in texts {
                        if control_type(&t) != UIA_TextControlTypeId {
                            continue;
                        }
                        let n = name(&t);
                        if !n.is_empty() && seen.insert(n.clone()) {
                            body.push(n);
                        }
                    }
                }
                if body.is_empty() {
                    // 有些版本把整条消息文本挂在容器 Name 上，子节点没有 Text。
                    let n = name(e);
                    if !n.is_empty() {
                        body.push(n);
                    }
                }
                if body.is_empty() {
                    continue;
                }
                out.push(Message {
                    time: if show_time {
                        last_time.clone()
                    } else {
                        String::new()
                    },
                    who: if mine { "我".into() } else { "对方".into() },
                    content: body.join("\n"),
                });
            }
            if out.len() > max {
                out = out.split_off(out.len() - max);
            }
            Ok(out)
        }

        fn editor(&self) -> Result<IUIAutomationElement, String> {
            let all = self.descendants(&self.root)?;
            all.into_iter()
                .find(|e| class(e).contains("ExEditor"))
                .ok_or_else(|| "没找到输入框（会话可能没打开）".into())
        }

        fn editor_text(&self) -> Option<String> {
            let ed = self.editor().ok()?;
            let pat =
                unsafe { ed.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
                    .ok()?;
            let range = unsafe { pat.DocumentRange() }.ok()?;
            let text = unsafe { range.GetText(600) }.ok()?;
            Some(text.to_string())
        }

        fn wait_editor_text(&self, needle: &str, ms: u64) -> String {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            let mut last = String::new();
            loop {
                if let Some(doc) = self.editor_text() {
                    last = doc;
                    if last.contains(needle) {
                        return last;
                    }
                }
                if std::time::Instant::now() >= deadline {
                    return last;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }

        fn send_button(&self) -> Result<IUIAutomationElement, String> {
            let all = self.descendants(&self.root)?;
            all.into_iter()
                .find(|e| class(e) == "send-msg")
                .ok_or_else(|| "没找到「发送」按钮；字留在输入框里，没发".into())
        }

        fn send_message(
            &self,
            target: &str,
            text: &str,
            min_idle_ms: u32,
        ) -> Result<IdleResult, String> {
            let prev = unsafe { GetForegroundWindow() };
            let result = self.send_message_inner(target, text, min_idle_ms);
            if !prev.is_null() {
                activate(prev as isize);
            }
            result
        }

        fn send_message_inner(
            &self,
            target: &str,
            text: &str,
            min_idle_ms: u32,
        ) -> Result<IdleResult, String> {
            // 点「确认发送」这一下本身就是键鼠输入；如果按空闲门槛硬卡，
            // 手动按钮永远发不出去。只有从别的程序（不是 RustQQ）发起时才检查空闲。
            let manual = foreground_pid() == std::process::id();
            self.open_session(target)?;
            let idle = idle_ms();
            if min_idle_ms > 0 && !manual && idle < min_idle_ms {
                return Err(format!(
                    "你正在用电脑（{idle} ms 内有输入），这一条不发；等空下来再试"
                ));
            }
            ensure_visible(self.hwnd)?;
            // Windows 默认不给后台程序抢前台；先敲一下 Alt，让系统把这当成一次用户输入，
            // 后面的 AttachThreadInput + SetForegroundWindow 才不会被拒。
            send_vk(0x12); // VK_MENU（Alt）
            std::thread::sleep(std::time::Duration::from_millis(60));
            if !activate(self.hwnd) {
                return Err("没抢到 QQ 前台，什么都没输入（避免把字打到别的窗口）".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            if unsafe { GetForegroundWindow() } != self.hwnd as SysHwnd {
                return Err("QQ 不是前台窗口，什么都没输入".into());
            }

            let ed = self.editor()?;
            unsafe { ed.SetFocus() }.map_err(|e| format!("输入框拿不到焦点：{e}"))?;
            std::thread::sleep(std::time::Duration::from_millis(150));
            let focused = unsafe { ed.CurrentHasKeyboardFocus() }
                .map(|b| b.as_bool())
                .unwrap_or(false);
            if !focused {
                return Err("输入框没拿到键盘焦点，什么都没输入".into());
            }
            send_ctrl_a();
            std::thread::sleep(std::time::Duration::from_millis(100));
            send_vk(VK_DELETE);
            std::thread::sleep(std::time::Duration::from_millis(80));

            for ch in text.chars() {
                send_unicode(ch);
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            let head: String = text.chars().take(6).collect();
            let doc = self.wait_editor_text(&head, 2000);
            if !doc.contains(&head) {
                return Err(format!(
                    "输入框里没读到刚打进去的字，没有按发送（框里 {} 字）",
                    doc.chars().count()
                ));
            }

            let btn = self.send_button()?;
            let inv = unsafe {
                btn.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            }
            .map_err(|e| format!("发送按钮不支持 Invoke：{e}"))?;
            unsafe { inv.Invoke() }.map_err(|e| format!("点发送失败：{e}"))?;
            std::thread::sleep(std::time::Duration::from_millis(450));

            let left = self.editor_text().unwrap_or_default();
            if left.contains(&head) {
                return Err("字还留在输入框里，这条没发出去".into());
            }
            let preview: String = text.chars().take(40).collect();
            Ok(IdleResult::Sent {
                session: target.to_string(),
                preview,
            })
        }
    }

    fn foreground_pid() -> u32 {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(fg, &mut pid) };
        pid
    }

    fn idle_ms() -> u32 {
        let mut li = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if unsafe { GetLastInputInfo(&mut li) } != 0 {
            unsafe { GetTickCount().wrapping_sub(li.dwTime) }
        } else {
            u32::MAX
        }
    }

    fn activate(hwnd: isize) -> bool {
        let target = hwnd as SysHwnd;
        let fg = unsafe { GetForegroundWindow() };
        if fg == target {
            return true;
        }
        let mut fg_pid = 0u32;
        let fg_thread = unsafe { GetWindowThreadProcessId(fg, &mut fg_pid) };
        let me = unsafe { GetCurrentThreadId() };
        let attached = fg_thread != 0
            && fg_thread != me
            && unsafe { AttachThreadInput(me, fg_thread, 1) } != 0;
        if unsafe { IsIconic(target) } != 0 {
            unsafe { ShowWindow(target, SW_RESTORE) };
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        let mut ok = unsafe { SetForegroundWindow(target) } != 0;
        if !ok {
            unsafe { ShowWindow(target, SW_RESTORE) };
            ok = unsafe { SetForegroundWindow(target) } != 0;
        }
        if attached {
            unsafe { AttachThreadInput(me, fg_thread, 0) };
        }
        ok
    }

    fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk as VIRTUAL_KEY,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn send_vk(vk: u16) {
        let down = key_input(vk, 0, 0);
        let up = key_input(vk, 0, KEYEVENTF_KEYUP);
        unsafe {
            SendInput(1, &down, std::mem::size_of::<INPUT>() as i32);
            SendInput(1, &up, std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn send_ctrl_a() {
        let ctrl = key_input(VK_CONTROL, 0, 0);
        let a = key_input(VK_A, 0, 0);
        let a_up = key_input(VK_A, 0, KEYEVENTF_KEYUP);
        let ctrl_up = key_input(VK_CONTROL, 0, KEYEVENTF_KEYUP);
        unsafe {
            SendInput(1, &ctrl, std::mem::size_of::<INPUT>() as i32);
            SendInput(1, &a, std::mem::size_of::<INPUT>() as i32);
            SendInput(1, &a_up, std::mem::size_of::<INPUT>() as i32);
            SendInput(1, &ctrl_up, std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn send_unicode(ch: char) {
        let mut buf = [0u16; 2];
        for unit in ch.encode_utf16(&mut buf) {
            let down = key_input(0, *unit, KEYEVENTF_UNICODE);
            let up = key_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
            unsafe {
                SendInput(1, &down, std::mem::size_of::<INPUT>() as i32);
                SendInput(1, &up, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }

    fn collect(arr: &IUIAutomationElementArray) -> Result<Vec<IUIAutomationElement>, String> {
        let len = unsafe { arr.Length().map_err(|e| e.to_string())? };
        let mut out = Vec::with_capacity(len.max(0) as usize);
        for i in 0..len {
            if let Ok(e) = unsafe { arr.GetElement(i) } {
                out.push(e);
            }
        }
        Ok(out)
    }

    fn name(e: &IUIAutomationElement) -> String {
        unsafe { e.CurrentName().map(|s| s.to_string()).unwrap_or_default() }
    }

    fn class(e: &IUIAutomationElement) -> String {
        unsafe {
            e.CurrentClassName()
                .map(|s| s.to_string())
                .unwrap_or_default()
        }
    }

    fn control_type(e: &IUIAutomationElement) -> UIA_CONTROLTYPE_ID {
        unsafe { e.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)) }
    }

    fn ancestor_has_class(
        walker: &IUIAutomationTreeWalker,
        e: &IUIAutomationElement,
        prefix: &str,
    ) -> bool {
        let mut cur = unsafe { walker.GetParentElement(e).ok() };
        for _ in 0..12 {
            let Some(p) = cur else { return false };
            if class(&p).starts_with(prefix) {
                return true;
            }
            cur = unsafe { walker.GetParentElement(&p).ok() };
        }
        false
    }

    fn ensure_visible(hwnd: isize) -> Result<(), String> {
        let h = hwnd as SysHwnd;
        if unsafe { IsWindowVisible(h) } != 0 {
            return Ok(());
        }
        unsafe {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        std::thread::sleep(std::time::Duration::from_millis(900));
        if unsafe { IsWindowVisible(h) } != 0 {
            Ok(())
        } else {
            Err("QQ 窗口显示不出来，不做任何操作（对隐藏窗口 Invoke 可能把 QQ 卡死）".into())
        }
    }

    fn wake_minimized(pid: u32) {
        let wins = qq_windows();
        let mut woke = false;
        for w in wins.iter().filter(|w| pid == 0 || w.pid == pid) {
            if unsafe { IsIconic(w.hwnd as SysHwnd) } != 0 {
                // 不抢焦点，只让 Chromium 重新铺无障碍树。
                unsafe {
                    ShowWindow(w.hwnd as SysHwnd, SW_SHOWNOACTIVATE);
                }
                woke = true;
            }
        }
        if woke {
            std::thread::sleep(std::time::Duration::from_millis(450));
        }
    }

    fn pick_window(pid: u32) -> Result<WindowInfo, String> {
        let mut wins = qq_windows();
        if wins.is_empty() {
            return Err("没找到 QQ.exe 的 Chrome_WidgetWin_1 窗口；QQ 启动了吗？".into());
        }
        if pid > 0 {
            wins.retain(|w| w.pid == pid);
            if wins.is_empty() {
                return Err(format!("没有找到 PID {pid} 的 QQ 主窗口"));
            }
        }
        // QQ 同一个进程会有主窗、聊天窗、托盘幽灵窗。不能只看“可见/面积”：
        // 主窗白屏时 UIA 树可能只有 9 个节点，真正的聊天窗反而在后台。
        // 按 UIA 节点数挑“信息最全”的窗口；不同 PID 才是真的多账号。
        use std::collections::BTreeMap;
        let mut best: BTreeMap<u32, (usize, WindowInfo)> = BTreeMap::new();
        for w in wins {
            let score = tree_size(w.hwnd);
            let slot = best.entry(w.pid).or_insert((0, w.clone()));
            let better = score > slot.0
                || (score == slot.0 && w.visible && !slot.1.visible)
                || (score == slot.0
                    && w.visible == slot.1.visible
                    && w.w * w.h > slot.1.w * slot.1.h);
            if better {
                *slot = (score, w);
            }
        }
        if best.len() > 1 {
            let list = best
                .values()
                .map(|(_, w)| {
                    format!(
                        "PID {} {}",
                        w.pid,
                        if w.title.is_empty() { "QQ" } else { &w.title }
                    )
                })
                .collect::<Vec<_>>()
                .join("；");
            return Err(format!(
                "同时找到多个 QQ 账号窗口，不猜账号：{list}。请在设置里填 QQ 进程 PID。"
            ));
        }
        Ok(best
            .into_values()
            .next()
            .map(|(_, w)| w)
            .expect("至少一个窗口"))
    }

    fn tree_size(hwnd: isize) -> usize {
        Uia::new(hwnd)
            .and_then(|u| u.descendants(&u.root))
            .map(|v| v.len())
            .unwrap_or(0)
    }

    fn qq_windows() -> Vec<WindowInfo> {
        let mut out: Vec<WindowInfo> = Vec::new();
        unsafe {
            EnumWindows(Some(enum_cb), &mut out as *mut _ as isize);
        }
        out.sort_by_key(|w| std::cmp::Reverse((w.visible as i64, i64::from(w.w) * i64::from(w.h))));
        out
    }

    unsafe extern "system" fn enum_cb(hwnd: SysHwnd, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam as *mut Vec<WindowInfo>) };
        if let Some(w) = window_info(hwnd) {
            out.push(w);
        }
        1
    }

    fn window_info(hwnd: SysHwnd) -> Option<WindowInfo> {
        let mut cls = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32) };
        if n <= 0 {
            return None;
        }
        let class = String::from_utf16_lossy(&cls[..n as usize]);
        if class != "Chrome_WidgetWin_1" {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 || !is_qq_process(pid) {
            return None;
        }
        let mut title_buf = vec![0u16; unsafe { GetWindowTextLengthW(hwnd) as usize + 1 }];
        let tn = unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
        let title = if tn > 0 {
            String::from_utf16_lossy(&title_buf[..tn as usize])
        } else {
            String::new()
        };

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return None;
        }
        let (mut w, mut h) = (rect.right - rect.left, rect.bottom - rect.top);
        if unsafe { IsIconic(hwnd) } != 0 {
            let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
            wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if unsafe { GetWindowPlacement(hwnd, &mut wp) } != 0 {
                let r = wp.rcNormalPosition;
                if r.right > r.left && r.bottom > r.top {
                    w = r.right - r.left;
                    h = r.bottom - r.top;
                }
            }
        }
        Some(WindowInfo {
            pid,
            hwnd: hwnd as isize,
            title,
            visible: unsafe { IsWindowVisible(hwnd) } != 0,
            w,
            h,
        })
    }

    fn is_qq_process(pid: u32) -> bool {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("QQ.exe"))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认配置只读且字段齐全() {
        let p = QqIdleFallback::default();
        assert!(!p.enabled());
        assert_eq!(p.status_text(), "已停用");
        assert_eq!(FIELDS.len(), 7);
        assert!(!p.cfg.b("allow_send"));
        assert!(p.whitelist.is_empty());
    }

    #[test]
    fn 白名单去重并保留顺序() {
        let mut p = QqIdleFallback::default();
        p.set_whitelist("小林\n\n 阿杰 \n小林\n");
        assert_eq!(p.whitelist, vec!["小林", "阿杰"]);
        assert!(p.dirty);
    }

    #[test]
    fn 发送前必须命中白名单() {
        let mut p = QqIdleFallback::default();
        p.set_enabled(true);
        p.cfg.set("allow_send", json!(true));
        p.cfg.set("session", json!("小林"));
        p.cfg.set("send_text", json!("在吗"));
        assert!(p.validate_send().is_err());
        p.set_whitelist("小林");
        assert!(p.validate_send().is_ok());
    }

    #[test]
    fn 停用后不能发送() {
        let mut p = QqIdleFallback::default();
        p.cfg.set("allow_send", json!(true));
        p.cfg.set("session", json!("小林"));
        p.cfg.set("send_text", json!("在吗"));
        p.set_whitelist("小林");
        assert!(p.validate_send().is_err());
        p.set_enabled(true);
        assert!(p.validate_send().is_ok());
    }

    #[test]
    fn 预演后改文本必须重新预演() {
        let mut p = QqIdleFallback::default();
        p.set_enabled(true);
        p.cfg.set("allow_send", json!(true));
        p.cfg.set("session", json!("小林"));
        p.cfg.set("send_text", json!("在吗"));
        p.set_whitelist("小林");
        p.armed_for = Some(p.armed_signature());
        assert!(p.validate_armed().is_ok());
        p.cfg.set("send_text", json!("改过了"));
        assert!(p.validate_armed().is_err());
    }

    #[test]
    fn 会话行能解析时间和多段预览() {
        let s = uia::parse_session_texts(&[
            "ASMR专享群".into(),
            "22:18".into(),
            "添猫CAMUNVS：".into(),
            "0.2.8.1发布".into(),
        ])
        .expect("会话行");
        assert_eq!(s.name, "ASMR专享群");
        assert_eq!(s.time, "22:18");
        assert_eq!(s.preview, "添猫CAMUNVS：0.2.8.1发布");
    }

    #[test]
    fn 会话行没有时间时按预览解析() {
        let s = uia::parse_session_texts(&["小林".into(), "在吗".into()]).expect("会话行");
        assert_eq!(s.name, "小林");
        assert!(s.time.is_empty());
        assert_eq!(s.preview, "在吗");
    }

    #[test]
    fn 结果行会把时间放在前面() {
        let m = Message {
            time: "18:21".into(),
            who: "对方".into(),
            content: "在吗".into(),
        };
        let mut line = String::new();
        if !m.time.is_empty() {
            line.push('[');
            line.push_str(&m.time);
            line.push_str("] ");
        }
        line.push_str(&m.who);
        line.push_str("：");
        line.push_str(&m.content);
        assert_eq!(line, "[18:21] 对方：在吗");
    }

    /// 真机发送冒烟：需要当前桌面有 QQ，目标会话在会话列表里。
    /// 默认不跑；用 `RUSTQQ_TEST_QQ_SESSION=我的手机 cargo test uia_send_smoke -- --ignored --nocapture` 手动验收。
    #[test]
    #[ignore]
    fn uia_send_smoke() {
        #[cfg(windows)]
        {
            let to = std::env::var("RUSTQQ_TEST_QQ_SESSION").unwrap_or_else(|_| "我的手机".into());
            let text = std::env::var("RUSTQQ_TEST_QQ_TEXT")
                .unwrap_or_else(|_| "RustQQ 0.2.8.1 应急通道发送测试".into());
            match uia::run(Action::Send, 0, &to, 1, true, &text, 0) {
                Ok(IdleResult::Sent { session, preview }) => {
                    eprintln!("发送成功：{session} ← {preview}");
                }
                Ok(_) => panic!("send 返回类型不对"),
                Err(e) => panic!("发送失败：{e}"),
            }
        }
    }

    /// 真机冒烟：需要当前桌面有 QQ（最小化也可以，会自动恢复）。
    /// 默认不跑；用 `cargo test uia_smoke_real_qq -- --ignored --nocapture` 手动验收。
    #[test]
    #[ignore]
    fn uia_smoke_real_qq() {
        #[cfg(windows)]
        {
            let scan = uia::run(Action::Scan, 0, "", 1, true, "", 0).expect("扫描 QQ 窗口");
            let IdleResult::Windows(wins) = scan else {
                panic!("scan 返回类型不对")
            };
            eprintln!("QQ 窗口：{wins:#?}");
            assert!(!wins.is_empty());
            let pid = wins[0].pid;
            for w in &wins {
                match uia::debug_tree(w.hwnd) {
                    Ok(s) => eprintln!("UIA 树 hwnd={}：\n{s}", w.hwnd),
                    Err(e) => eprintln!("UIA 调试失败 hwnd={}：{e}", w.hwnd),
                }
            }
            match uia::run(Action::Sessions, pid, "", 1, true, "", 0) {
                Ok(IdleResult::Sessions(s)) => eprintln!(
                    "会话 {} 个：{:?}",
                    s.len(),
                    s.iter().take(5).collect::<Vec<_>>()
                ),
                Ok(_) => panic!("sessions 返回类型不对"),
                Err(e) => eprintln!("会话读取失败（可能 QQ 主窗未渲染）：{e}"),
            }
            match uia::run(Action::CurrentMessages, pid, "", 5, true, "", 0) {
                Ok(IdleResult::Messages { session, items, .. }) => {
                    eprintln!("当前会话 {session}，{} 条：{:?}", items.len(), items);
                }
                Ok(_) => panic!("messages 返回类型不对"),
                Err(e) => eprintln!("消息读取失败（可能 QQ 主窗未渲染）：{e}"),
            }
        }
    }
}
