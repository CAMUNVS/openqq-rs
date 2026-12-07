//! qq-idle-fallback：不注入、不读内存的 QQ 只读应急通道（Rust 原生 UIA）。
//!
//! 行为参考 Fish-YaoChen/qq-idle-input，但 0.2.10 只做“读”：列会话、读当前聊天、
//! 手动打开某个会话再读。发送留到后续版本。所有读取都在后台线程做，UI 只收结果。
//!
//! 安全边界：
//! - 只读 Windows UIA 无障碍树，不碰键鼠、不注入 QQ 进程、不读内存；
//! - “打开会话”会改变 QQ 当前会话（Invoke 会话行），UI 会明确提示；
//! - 多开 QQ 不猜账号：自动模式发现多个窗口时直接报错，要求填 PID；
//! - 不做定时轮询，不启动 qq-idle-input 的 8765 面板。

use super::config::{boolean, int, text, Cfg, Field};
use super::{Plugin};
use cpui::Ui;
use serde_json::{json, Value};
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
        "会话列表里显示的名字；打开并读取时用",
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
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Scan,
    Sessions,
    CurrentMessages,
    OpenAndRead,
}

pub struct QqIdleFallback {
    cfg: Cfg,
    enabled: bool,
    rx: Option<Receiver<IdleResult>>,
    busy: bool,
    last: String,
    lines: Vec<String>,
    note: String,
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
            note: "只读模式；不会发送任何消息。".into(),
            dirty: false,
        }
    }
}

impl QqIdleFallback {
    fn spawn(&mut self, action: Action) {
        if self.busy {
            self.note = "上一次读取还没结束".into();
            return;
        }
        let pid = self.cfg.i("qq_pid").max(0) as u32;
        let session = self.cfg.s("session").trim().to_string();
        let max = self.cfg.i("max_messages").clamp(1, 50) as usize;
        let show_time = self.cfg.b("show_time");
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        self.busy = true;
        self.note = "读取中…".into();
        std::thread::Builder::new()
            .name("rustqq-qq-idle".into())
            .spawn(move || {
                let result = run(action, pid, &session, max, show_time);
                let _ = tx.send(result);
            })
            .ok();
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
                                    if x.title.is_empty() { "（无标题）" } else { &x.title }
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
                    IdleResult::Messages { session, items, opened } => {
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
                            if session.is_empty() { "未命名" } else { &session },
                            items.len()
                        );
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
                self.note = "读取线程意外退出".into();
            }
        }
    }
}

impl Plugin for QqIdleFallback {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "QQ 应急只读通道"
    }

    fn version(&self) -> &'static str {
        "0.2.10"
    }

    fn desc(&self) -> &'static str {
        "注入链路失效时，用 Windows UIA 只读 QQ 会话与消息；不注入、不读内存、不发消息。"
    }

    fn mark(&self) -> &'static str {
        "读"
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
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
        ui.text("只读：不会发送、不会注入、不会读内存；「打开并读取」会切换 QQ 当前会话。")
            .text_sm()
            .muted();
        ui.text("只读 UIA 无障碍树；QQ 最小化时会自动恢复但不抢焦点。读不到时先把 QQ 主窗点开再试。")
            .text_sm()
            .muted();
        if self.busy {
            ui.text("读取中…").text_sm().muted();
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
            ui.text(format!("……还有 {} 条，先只显示前 {max} 条", self.lines.len() - max))
                .text_sm()
                .muted();
        }
        if self.lines.is_empty() && !self.busy {
            ui.text("点上面的按钮开始；会话名可以留空，先「刷新会话」看名字。")
                .text_sm()
                .muted();
        }
        ui.text("限制：只能读纯文本；图片 / 语音 / 文件 / 表情读不出来；不能替代 NapCat / SnowLuma。")
            .text_sm()
            .muted();
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn save(&self) -> Value {
        let mut v = json!({ "last": self.last });
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        self.last = v.get("last").and_then(Value::as_str).unwrap_or("").to_string();
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg.reset(fields);
        self.lines.clear();
        self.note = "只读模式；不会发送任何消息。".into();
        self.dirty = true;
    }

    fn status_text(&self) -> String {
        if !self.enabled {
            "已停用".into()
        } else if self.busy {
            "读取中…".into()
        } else if self.lines.is_empty() {
            "只读 · 未读取".into()
        } else {
            format!("只读 · {} 条结果", self.lines.len())
        }
    }
}

fn run(action: Action, pid: u32, session: &str, max: usize, show_time: bool) -> IdleResult {
    #[cfg(windows)]
    {
        match uia::run(action, pid, session, max, show_time) {
            Ok(r) => r,
            Err(e) => IdleResult::Error(e),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (action, pid, session, max, show_time);
        IdleResult::Error("QQ 应急只读通道只支持 Windows".into())
    }
}

#[cfg(windows)]
mod uia {
    use super::*;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationElementArray,
        IUIAutomationInvokePattern, IUIAutomationTreeWalker, TreeScope_Children,
        TreeScope_Descendants, UIA_CONTROLTYPE_ID, UIA_GroupControlTypeId,
        UIA_InvokePatternId, UIA_TextControlTypeId,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND as SysHwnd, LPARAM, RECT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowPlacement, GetWindowRect, GetWindowTextW,
        GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SW_SHOWNOACTIVATE, ShowWindow, WINDOWPLACEMENT,
    };

    pub fn run(action: Action, pid: u32, session: &str, max: usize, show_time: bool) -> Result<IdleResult, String> {
        if action == Action::Scan {
            let wins = qq_windows();
            if wins.is_empty() {
                return Err("没找到 QQ.exe 的 Chrome_WidgetWin_1 窗口；QQ 启动了吗？".into());
            }
            return Ok(IdleResult::Windows(wins));
        }
        // 最小化的 Chromium 窗口会把无障碍树收成 9 个壳节点；
        // 读会话/打开会话前先“不激活地恢复”，否则会误读成空列表。
        if matches!(action, Action::Sessions | Action::OpenAndRead) {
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
                Ok(IdleResult::Messages { session: target.to_string(), items, opened: true })
            }
            Action::Scan => unreachable!(),
        }
    }

    #[cfg(test)]
    pub(super) fn debug_tree(hwnd: isize) -> Result<String, String> {
        let u = Uia::new(hwnd)?;
        let all = u.descendants(&u.root)?;
        let mut s = format!("root {} / {}；后代 {}\n", class(&u.root), name(&u.root), all.len());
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
            Ok(Self { _com: com, uia, root, hwnd })
        }

        fn descendants(&self, e: &IUIAutomationElement) -> Result<Vec<IUIAutomationElement>, String> {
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

        fn sessions(&self) -> Result<Vec<Session>, String> {
            let all = self.descendants(&self.root)?;
            let mut out: Vec<Session> = Vec::new();
            for e in &all {
                let cls = class(e);
                if !cls.starts_with("recent-contact-item") {
                    continue;
                }
                let texts = self.text_children(e)?;
                if texts.len() < 2 || texts.len() > 3 {
                    continue;
                }
                let name = texts[0].clone();
                if name.is_empty() {
                    continue;
                }
                let s = Session {
                    name,
                    time: texts.get(1).cloned().unwrap_or_default(),
                    preview: texts.get(2).cloned().unwrap_or_default(),
                };
                if !out.iter().any(|x| x.name == s.name && x.preview == s.preview) {
                    out.push(s);
                }
                if out.len() >= 200 {
                    break;
                }
            }
            // 有些 QQ 版本的会话行没有 recent-contact-item 类名；退回“Group 直接子节点
            // 有 2~3 个 Text”的形态（qq-idle-input 的老办法），但只收左半边。
            if out.is_empty() {
                for e in &all {
                    if control_type(e) != UIA_GroupControlTypeId {
                        continue;
                    }
                    let texts = self.text_children(e)?;
                    if texts.len() < 2 || texts.len() > 3 {
                        continue;
                    }
                    if texts[0].is_empty() {
                        continue;
                    }
                    let s = Session {
                        name: texts[0].clone(),
                        time: texts.get(1).cloned().unwrap_or_default(),
                        preview: texts.get(2).cloned().unwrap_or_default(),
                    };
                    if !out.iter().any(|x| x.name == s.name && x.preview == s.preview) {
                        out.push(s);
                    }
                }
            }
            Ok(out)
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
            let row = all.into_iter().find(|e| {
                if !class(e).starts_with("recent-contact-item") {
                    return false;
                }
                self.text_children(e)
                    .ok()
                    .and_then(|t| t.first().cloned())
                    .as_deref()
                    == Some(target)
            });
            let Some(row) = row else {
                return Err(format!("会话列表里没有「{target}」（只认会话行，不认同名元素）"));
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
                    time: if show_time { last_time.clone() } else { String::new() },
                    who: if mine { "我".into() } else { "对方".into() },
                    content: body.join("\n"),
                });
            }
            if out.len() > max {
                out = out.split_off(out.len() - max);
            }
            Ok(out)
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
        unsafe { e.CurrentClassName().map(|s| s.to_string()).unwrap_or_default() }
    }

    fn control_type(e: &IUIAutomationElement) -> UIA_CONTROLTYPE_ID {
        unsafe { e.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)) }
    }

    fn ancestor_has_class(walker: &IUIAutomationTreeWalker, e: &IUIAutomationElement, prefix: &str) -> bool {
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
                || (score == slot.0 && w.visible == slot.1.visible && w.w * w.h > slot.1.w * slot.1.h);
            if better {
                *slot = (score, w);
            }
        }
        if best.len() > 1 {
            let list = best
                .values()
                .map(|(_, w)| format!("PID {} {}", w.pid, if w.title.is_empty() { "QQ" } else { &w.title }))
                .collect::<Vec<_>>()
                .join("；");
            return Err(format!(
                "同时找到多个 QQ 账号窗口，不猜账号：{list}。请在设置里填 QQ 进程 PID。"
            ));
        }
        Ok(best.into_values().next().map(|(_, w)| w).expect("至少一个窗口"))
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
        let title = if tn > 0 { String::from_utf16_lossy(&title_buf[..tn as usize]) } else { String::new() };

        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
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
        assert_eq!(FIELDS.len(), 4);
    }

    #[test]
    fn 结果行会把时间放在前面() {
        let m = Message { time: "18:21".into(), who: "对方".into(), content: "在吗".into() };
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

    /// 真机冒烟：需要当前桌面有 QQ（最小化也可以，会自动恢复）。
    /// 默认不跑；用 `cargo test uia_smoke_real_qq -- --ignored --nocapture` 手动验收。
    #[test]
    #[ignore]
    fn uia_smoke_real_qq() {
        #[cfg(windows)]
        {
            let scan = uia::run(Action::Scan, 0, "", 1, true).expect("扫描 QQ 窗口");
            let IdleResult::Windows(wins) = scan else { panic!("scan 返回类型不对") };
            eprintln!("QQ 窗口：{wins:#?}");
            assert!(!wins.is_empty());
            let pid = wins[0].pid;
            for w in &wins {
                match uia::debug_tree(w.hwnd) {
                    Ok(s) => eprintln!("UIA 树 hwnd={}：\n{s}", w.hwnd),
                    Err(e) => eprintln!("UIA 调试失败 hwnd={}：{e}", w.hwnd),
                }
            }
            match uia::run(Action::Sessions, pid, "", 1, true) {
                Ok(IdleResult::Sessions(s)) => eprintln!("会话 {} 个：{:?}", s.len(), s.iter().take(5).collect::<Vec<_>>()),
                Ok(_) => panic!("sessions 返回类型不对"),
                Err(e) => eprintln!("会话读取失败（可能 QQ 主窗未渲染）：{e}"),
            }
            match uia::run(Action::CurrentMessages, pid, "", 5, true) {
                Ok(IdleResult::Messages { session, items, .. }) => {
                    eprintln!("当前会话 {session}，{} 条：{:?}", items.len(), items);
                }
                Ok(_) => panic!("messages 返回类型不对"),
                Err(e) => eprintln!("消息读取失败（可能 QQ 主窗未渲染）：{e}"),
            }
        }
    }
}
