//! 工作台的界面状态：信息台 / 监控 / 启动器 / 字幕共用。
//!
//! 数据本身在 sysmon / logs / subtitle / launcher 里，这里只存"界面选中了什么"。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use crate::Anim;
use crate::audio;
use crate::launcher::AppEntry;
use crate::scroll::ChatScroll;
use crate::subtitle::{Doc, Wave};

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

impl PerfPane {
    /// 在 [`Workbench::info_scroll`] 里的下标，也给动画槽位用。
    pub(crate) fn idx(self) -> usize {
        match self {
            PerfPane::Cpu => 0,
            PerfPane::Memory => 1,
            PerfPane::Disk => 2,
            PerfPane::Network => 3,
            PerfPane::Host => 4,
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
    pub proc_filter: String,
    pub proc_sel: Option<usize>,
    /// 信息台当前选中的组件（任务管理器「性能」页的左侧列表）
    pub info_pane: PerfPane,
    /// 信息台右侧详情的滚动位置：每个组件一份，切页不互相带偏。
    /// CPU 页比内存页多「内核」小图，内容会超出窗口，必须有可拖的滚动条。
    pub info_scroll: [ChatScroll; 5],
    /// 监控页进程列表的滚动位置（带可见滚动条，否则看不到列表还有多长）。
    pub proc_scroll: ChatScroll,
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
