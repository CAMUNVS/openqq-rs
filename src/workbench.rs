//! 工作台的界面状态：信息台 / 监控 / 启动器 / 字幕共用。
//!
//! 数据本身在 sysmon / logs / subtitle / launcher 里，这里只存"界面选中了什么"。

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use crate::audio;
use crate::launcher::AppEntry;
use crate::subtitle::{Doc, Wave};
use crate::Anim;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tab {
    #[default]
    Info,
    Monitor,
    Launcher,
    Sub,
}

/// 信息台左侧的组件列表，对应任务管理器「性能」页的 CPU / 内存 / 磁盘 / 网络。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PerfPane {
    #[default]
    Cpu,
    Memory,
    Disk,
    Network,
    Host,
}

impl Tab {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Tab::Info => "信息台",
            Tab::Monitor => "监控",
            Tab::Launcher => "启动器",
            Tab::Sub => "字幕",
        }
    }
}

#[derive(Default)]
pub(crate) struct Workbench {
    pub tab: Tab,
    /// 上一次渲染的工作台标签，用于触发切换过渡
    pub tab_last: Option<Tab>,
    /// 工作台标签切换时的淡入 / 上浮过渡
    pub tab_anim: Anim,
    /// 信息台左侧组件切换时的右侧详情过渡
    pub info_anim: Anim,
    pub info_last: Option<PerfPane>,
    /// 1 秒唤醒线程是否已起（监控页刷新用，不靠 60fps 空转）
    pub waker_started: bool,
    /// 监控子页：0 进程 / 1 日志
    pub mon_tab: u8,
    pub proc_filter: String,
    /// 日志页过滤：按行内文本搜索
    pub log_filter: String,
    pub proc_sel: Option<usize>,
    /// 信息台当前选中的组件（任务管理器「性能」页的左侧列表）
    pub info_pane: PerfPane,
    /// 监控页分组折叠状态
    pub proc_app_closed: bool,
    pub proc_bg_closed: bool,

    // ---- 启动器 ----
    /// 开始菜单应用（后台扫描一次）
    pub apps: Vec<AppEntry>,
    pub apps_rx: Option<Receiver<Vec<AppEntry>>>,
    pub apps_scanned: bool,
    pub app_sel: usize,
    /// 全局热键是否按下（热键线程置位）
    pub hotkey: Option<Arc<AtomicBool>>,
    pub launcher_query: String,

    // ---- 字幕 ----
    pub sub_doc: Doc,
    pub sub_wave: Wave,
    /// 当前音频的播放器（MCI），打开音频时建
    pub player: Option<audio::Player>,
    pub playing: bool,
    pub sub_rx: Option<Receiver<Result<Wave, String>>>,
    pub sub_err: String,
    pub sub_sel: Option<usize>,
    pub sub_cursor: f64,
    /// 等「另存为」对话框回来
    pub sub_pending_save: bool,
    /// 自动保存失败只提示一次
    pub sub_saved_msg: String,
}

impl Workbench {
    pub(crate) fn open_launcher(&mut self) {
        self.tab = Tab::Launcher;
        self.launcher_query.clear();
        self.app_sel = 0;
    }
}
