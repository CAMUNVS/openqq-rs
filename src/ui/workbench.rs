//! 工作台：本地信息台 / 日志与进程监控 / 启动器 / 字幕波形。
//!
//! 四个工具放在同一页的标签里，侧栏只占一项；启动器另外有 Ctrl+K 与全局热键，
//! 不切页也能呼出。

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cpui::{Color, Font, IconName, Key, Painter, Rect, Shortcut, Sizing, Style, Theme};

use crate::audio;
use crate::launcher;
use crate::logs;
use crate::subtitle;
use crate::sysmon::{self, human_bytes, human_rate, Snapshot};
use crate::workbench::{PerfPane, Tab};
use crate::*;

/// 信息台各性能页的图表高度必须一致，否则 CPU/内存/磁盘/网络切换时
/// 图表下沿、统计卡片起点会上下跳，看起来像整页错位。
const PERF_CHART_HEIGHT: f32 = 236.0;

/// 一条启动器结果
enum Act {
    Page(Page),
    Launch(PathBuf),
    DataDir,
    Rescan,
}

struct Item {
    title: String,
    act: Act,
}

impl OpenQq {
    /// 侧栏「工作台」整页。
    pub(crate) fn workbench_page(&mut self, ui: &mut Ui<'_>) {
        let tabs = [
            (Tab::Info, Tab::Info.name()),
            (Tab::Monitor, Tab::Monitor.name()),
            (Tab::Launcher, Tab::Launcher.name()),
            (Tab::Sub, Tab::Sub.name()),
        ];
        ui.tabs(&mut self.wb.tab, &tabs).line();
        // 工作台标签切换：内容轻轻上浮 + 淡入，标签条本身保持不动。
        if self.wb.tab_last != Some(self.wb.tab) {
            self.wb.tab_last = Some(self.wb.tab);
            self.wb.tab_anim.replay();
        }
        self.wb.tab_anim.to(1.0);
        let (tab_e, tab_more) = self.wb.tab_anim.step();
        if tab_more {
            ui.request_repaint();
        }
        // 1 秒一帧就够看监控了；别用 request_repaint 每帧空转把 CPU 拉满
        if !self.wb.waker_started {
            self.wb.waker_started = true;
            let w = ui.waker();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                w.wake();
            });
        }
        ui.text(" ").text_size(14);
        let tab_off = (1.0 - ease_out(tab_e)) * 10.0;
        ui.column()
            .fill()
            .offset(0.0, tab_off)
            .opacity(0.65 + 0.35 * ease_out(tab_e))
            .children(|ui| match self.wb.tab {
                Tab::Info => self.wb_info(ui),
                Tab::Monitor => self.wb_monitor(ui),
                Tab::Launcher => self.wb_launcher(ui),
                Tab::Sub => self.wb_subtitle(ui),
            });
    }

    fn monitor(&mut self) -> sysmon::Monitor {
        if self.mon.is_none() {
            self.mon = Some(sysmon::start());
        }
        self.mon.clone().expect("monitor")
    }

    // ---------------------------------------------------------------- 信息台
    fn wb_info(&mut self, ui: &mut Ui<'_>) {
        let mon = self.monitor();
        let s = mon.snapshot();
        let theme = ui.theme();
        if s.at.is_none() {
            ui.text("正在采样…").muted();
            return;
        }
        let current = self.wb.info_pane;
        let mut pick = None;
        // 右侧详情切换：和左侧组件卡片的选中状态一起做淡入 / 上浮。
        if self.wb.info_last != Some(current) {
            self.wb.info_last = Some(current);
            self.wb.info_anim.replay();
        }
        self.wb.info_anim.to(1.0);
        let (info_e, info_more) = self.wb.info_anim.step();
        if info_more {
            ui.request_repaint();
        }
        // 每个性能页用独立滚动区：CPU 页比内存页多「内核」小图，如果共用滚动
        // 偏移，切页时会把标题/卡片/图表一起带偏。也顺便让每页记住自己的位置。
        ui.key(current as u8, |ui| {
            ui.scroll().w_fill().h_fill().children(|ui| {
                // 左栏必须顶对齐：右栏 CPU 页多出「内核」小图，整列更高；
                // 默认的垂直居中会把左侧卡片压到 CPU 页中部，切到内存页又弹回顶部。
                // 左右都留 14px：左侧卡片不再贴主内容区的边。
                ui.row().w_fill().gap(22).px(14).items_start().children(|ui| {
                    info_sidebar(ui, &s, theme, current, &mut pick);
                    let detail_off = (1.0 - ease_out(info_e)) * 8.0;
                    ui.column()
                        .w_fill()
                        .offset(0.0, detail_off)
                        .opacity(0.65 + 0.35 * ease_out(info_e))
                        .children(|ui| {
                            info_detail(ui, &s, theme, current);
                        });
                });
            });
        });
        if let Some(p) = pick {
            self.wb.info_pane = p;
        }
    }

    // ---------------------------------------------------------------- 监控
    fn wb_monitor(&mut self, ui: &mut Ui<'_>) {
        let mon = self.monitor();
        let s = mon.snapshot();
        match self.wb.mon_tab {
            0 => self.wb_process_page(ui, &s),
            _ => self.wb_logs(ui),
        }
    }

    fn wb_logs(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().gap(8).pb(8).children(|ui| {
            ui.text("应用日志").text_size(18).font_medium();
            ui.spacer();
            ui.text_input(&mut self.wb.log_filter)
                .placeholder("搜索日志")
                .w(220);
            self.monitor_toggle(ui);
            if ui.button("清空").small().ghost().clicked() {
                logs::clear();
            }
        });
        ui.text("最近 400 条，保存在内存里").text_sm().muted();
        let lines = logs::tail(300);
        let q = self.wb.log_filter.trim().to_lowercase();
        let shown: Vec<&String> = lines
            .iter()
            .filter(|line| q.is_empty() || line.to_lowercase().contains(&q))
            .collect();
        if !lines.is_empty() {
            ui.text(format!("{} / {} 条", shown.len(), lines.len()))
                .text_sm()
                .muted();
        }
        if shown.is_empty() {
            ui.text(if lines.is_empty() {
                "暂无日志：连接、收发和事件变化会记录在这里。"
            } else {
                "没有匹配的日志。"
            })
            .muted();
        }
        ui.scroll().w_fill().h_fill().children(|ui| {
            for line in shown.iter().rev() {
                ui.text(*line).text_sm().muted();
            }
        });
    }

    fn monitor_toggle(&mut self, ui: &mut Ui<'_>) {
        for (label, tab) in [("进程", 0u8), ("日志", 1u8)] {
            let on = self.wb.mon_tab == tab;
            let mut b = ui.button(label).small();
            b = if on { b.primary() } else { b.ghost() };
            if b.clicked() {
                self.wb.mon_tab = tab;
            }
        }
    }

    fn wb_process_page(&mut self, ui: &mut Ui<'_>, s: &Snapshot) {
        let theme = ui.theme();
        if s.at.is_none() {
            ui.text("正在采样…").muted();
            return;
        }
        let q = self.wb.proc_filter.trim().to_lowercase();
        let idx: Vec<usize> = s
            .procs
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                q.is_empty()
                    || p.name.to_lowercase().contains(&q)
                    || p.pid.to_string().contains(&q)
                    || p.exe.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();
        let groups = build_proc_groups(s, &idx);

        let selected_path = self
            .wb
            .proc_sel
            .and_then(|i| groups.get(i))
            .map(|g| g.exe.clone())
            .filter(|p| !p.is_empty());
        let mut copy_path = false;
        let mut refresh = false;

        ui.row().w_fill().gap(8).pb(8).pr(14).children(|ui| {
            ui.text_input(&mut self.wb.proc_filter)
                .placeholder("键入要搜索的进程名称或 PID")
                .icon(IconName::Search)
                .w(460);
            ui.spacer();
            if ui
                .button("刷新")
                .small()
                .ghost()
                .icon(IconName::Refresh)
                .icon_only()
                .tooltip("刷新")
                .clicked()
            {
                refresh = true;
            }
            if ui
                .button("复制路径")
                .small()
                .outline()
                .icon(IconName::Copy)
                .disabled(selected_path.is_none())
                .clicked()
            {
                copy_path = true;
            }
            self.monitor_toggle(ui);
        });
        if refresh {
            ui.request_repaint();
        }
        if copy_path && let Some(path) = selected_path {
            ui.copy_text(&path);
        }

        if groups.is_empty() {
            ui.text("没有匹配的进程").muted();
            self.wb.proc_sel = None;
            return;
        }

        proc_header(ui, s, &groups, theme);

        let mut app_groups: Vec<usize> = Vec::new();
        let mut bg_groups: Vec<usize> = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            if g.app {
                app_groups.push(gi);
            } else {
                bg_groups.push(gi);
            }
        }

        let mut sel = self.wb.proc_sel.filter(|i| *i < groups.len());
        let mut app_open = !self.wb.proc_app_closed;
        let mut bg_open = !self.wb.proc_bg_closed;

        if let Some(gi) = sel {
            let g = &groups[gi];
            ui.container(
                Style::column()
                    .w_fill()
                    .p(8)
                    .gap(2)
                    .bg(theme.muted)
                    .border(1, theme.border)
                    .rounded(theme.radius_sm),
            )
            .children(|ui| {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(format!(
                        "{}  ·  {} 个实例  ·  PID {}",
                        g.name, g.count, g.pid
                    ))
                    .text_sm();
                    ui.spacer();
                    ui.text(format!("共 {} 个进程 / {} 组", idx.len(), groups.len()))
                        .text_sm()
                        .muted();
                });
                let path = if g.exe.is_empty() {
                    "路径不可读".to_string()
                } else {
                    clip_mid(&g.exe, 96)
                };
                ui.text(format!("路径：{path}"))
                    .text_size(11)
                    .muted()
                    .truncate();
            });
        }

        ui.scroll().w_fill().h_fill().children(|ui| {
            if !app_groups.is_empty() {
                if proc_group_header(ui, theme, "应用", app_groups.len(), app_open) {
                    app_open = !app_open;
                }
                if app_open {
                    for &gi in &app_groups {
                        if proc_row(ui, theme, &groups[gi], sel == Some(gi)) {
                            sel = Some(gi);
                        }
                    }
                }
            }
            if !bg_groups.is_empty() {
                if proc_group_header(ui, theme, "后台进程", bg_groups.len(), bg_open) {
                    bg_open = !bg_open;
                }
                if bg_open {
                    for &gi in &bg_groups {
                        if proc_row(ui, theme, &groups[gi], sel == Some(gi)) {
                            sel = Some(gi);
                        }
                    }
                }
            }
        });

        self.wb.proc_app_closed = !app_open;
        self.wb.proc_bg_closed = !bg_open;
        self.wb.proc_sel = sel;
    }


    pub(crate) fn connect_astrbot(&mut self, waker: Waker) {
        crate::astrbot::attach_transport(self.tx.clone());
        let (rx, tx) = crate::astrbot::start(
            self.svc.cfg.astrbot_url.clone(),
            self.svc.cfg.astrbot_token.clone(),
            waker,
        );
        self.astrbot_rx = Some(rx);
        self.astrbot_tx = Some(tx);
        self.astrbot_connected = false;
        self.astrbot_status = format!("正在连接 {}", self.svc.cfg.astrbot_url);
    }

    pub(crate) fn disconnect_astrbot(&mut self) {
        if self.astrbot_tx.is_none() {
            self.astrbot_connected = false;
            return;
        }
        if let Some(tx) = &self.astrbot_tx {
            let _ = tx.send(crate::astrbot::Cmd::Disconnect);
        }
        self.astrbot_tx = None;
        self.astrbot_rx = None;
        self.astrbot_connected = false;
        self.astrbot_status = "AstrBot 已断开".into();
    }

    // ---------------------------------------------------------------- 启动器页
    fn wb_launcher(&mut self, ui: &mut Ui<'_>) {
        self.ensure_apps(ui);
        let items = self.launcher_items();
        if self.wb.app_sel >= items.len() {
            self.wb.app_sel = items.len().saturating_sub(1);
        }
        let mut run: Option<usize> = None;
        let mut rescan = false;
        let sel = self.wb.app_sel;
        ui.row().w_fill().children(|ui| {
            ui.text("快捷启动").font_bold().text_size(18);
            ui.spacer();
            ui.text("Ctrl+K 呼出 · Ctrl+Alt+Space 全局").text_sm().muted();
            ui.text(" ").text_size(1).w(16);
        });
        let mut submitted = false;
        ui.row().w_fill().children(|ui| {
            if ui
                .text_input(&mut self.wb.launcher_query)
                .placeholder("搜索页面、动作、开始菜单应用…")
                .autofocus()
                .w_fill()
                .submitted()
            {
                submitted = true;
            }
            ui.text(" ").text_size(1).w(16);
        });
        if submitted {
            run = Some(sel);
        }
        if ui.key_pressed(Key::Down) {
            self.wb.app_sel = (self.wb.app_sel + 1).min(items.len().saturating_sub(1));
        }
        if ui.key_pressed(Key::Up) {
            self.wb.app_sel = self.wb.app_sel.saturating_sub(1);
        }
        ui.row().w_fill().gap(8).children(|ui| {
            ui.text(format!(
                "上下键选择 · Enter 打开 · 已索引 {} 个应用",
                self.wb.apps.len()
            ))
            .text_sm()
            .muted();
            if ui.button("重新扫描").small().ghost().clicked() {
                rescan = true;
            }
            ui.text(" ").text_size(1).w(16);
        });
        ui.separator();
        ui.scroll().h_fill().children(|ui| {
            if items.is_empty() {
                ui.text("没有匹配项").muted();
            }
            for (i, it) in items.iter().enumerate() {
                let title = if i == sel {
                    format!("› {}", it.title)
                } else {
                    format!("   {}", it.title)
                };
                if ui.menu_item(title).clicked() {
                    run = Some(i);
                }
            }
        });
        if rescan {
            self.wb.apps.clear();
            self.wb.apps_scanned = false;
        }
        if let Some(i) = run
            && let Some(it) = items.get(i)
        {
            match &it.act {
                Act::Page(p) => self.page = *p,
                Act::Launch(p) => launcher::launch(p),
                Act::DataDir => launcher::launch(&util::app_dir()),
                Act::Rescan => {
                    self.wb.apps.clear();
                    self.wb.apps_scanned = false;
                }
            }
        }
    }

    fn launcher_items(&self) -> Vec<Item> {
        let q = self.wb.launcher_query.trim().to_lowercase();
        let mut items: Vec<Item> = Vec::new();
        for (page, name) in [
            (Page::Messages, "消息"),
            (Page::Events, "事件流"),
            (Page::Plugins, "插件"),
            (Page::Persona, "人格"),
            (Page::Look, "外观"),
            (Page::Connections, "连接"),
            (Page::Settings, "设置"),
            (Page::Workbench, "工作台"),
        ] {
            let title = format!("去 {name}");
            if q.is_empty() || title.to_lowercase().contains(&q) {
                items.push(Item {
                    title,
                    act: Act::Page(page),
                });
            }
        }
        for (title, act) in [
            ("打开数据目录", Act::DataDir),
            ("重新扫描开始菜单", Act::Rescan),
        ] {
            if q.is_empty() || title.to_lowercase().contains(&q) {
                items.push(Item {
                    title: title.into(),
                    act,
                });
            }
        }
        for a in &self.wb.apps {
            if items.len() >= 40 {
                break;
            }
            if q.is_empty()
                || a.name.to_lowercase().contains(&q)
                || a.group.to_lowercase().contains(&q)
            {
                items.push(Item {
                    title: a.name.clone(),
                    act: Act::Launch(a.path.clone()),
                });
            }
        }
        items
    }

    fn ensure_apps(&mut self, _ui: &mut Ui<'_>) {
        if self.wb.apps_scanned {
            // 结果到了就收
            if let Some(rx) = &self.wb.apps_rx
                && let Ok(v) = rx.try_recv()
            {
                self.wb.apps = v;
                self.wb.apps_rx = None;
            }
            return;
        }
        self.wb.apps_scanned = true;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(launcher::scan_apps());
        });
        self.wb.apps_rx = Some(rx);
    }

    // ---------------------------------------------------------------- 字幕
    fn wb_subtitle(&mut self, ui: &mut Ui<'_>) {
        // 打开字幕
        if let Some(p) = ui
            .file_dialog_result("wb-srt")
            .and_then(|v| v.first().cloned())
        {
            match subtitle::Doc::load(&p) {
                Ok(d) => {
                    self.wb.sub_cursor = d.cues.first().map(|c| c.start).unwrap_or(0.0);
                    self.wb.sub_sel = if d.cues.is_empty() { None } else { Some(0) };
                    self.wb.sub_doc = d;
                    self.wb.sub_err.clear();
                }
                Err(e) => self.wb.sub_err = e,
            }
        }
        // 打开音频：播放器先开，波形再在后台线程解
        if let Some(p) = ui
            .file_dialog_result("wb-audio")
            .and_then(|v| v.first().cloned())
        {
            self.wb.sub_err.clear();
            self.wb.sub_wave = subtitle::Wave::default();
            self.wb.player = audio::Player::open(&p).ok();
            self.wb.playing = false;
            self.wb.sub_cursor = 0.0;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(subtitle::load_wave(&p));
            });
            self.wb.sub_rx = Some(rx);
        }
        if let Some(rx) = &self.wb.sub_rx
            && let Ok(v) = rx.try_recv()
        {
            match v {
                Ok(w) => {
                    self.wb.sub_wave = w;
                }
                Err(e) => self.wb.sub_err = e,
            }
            self.wb.sub_rx = None;
        }
        // 另存为回来
        if self.wb.sub_pending_save
            && let Some(p) = ui
                .file_dialog_result("wb-save")
                .and_then(|v| v.first().cloned())
        {
            match self.wb.sub_doc.save(&p) {
                Ok(()) => {
                    self.wb.sub_saved_msg = format!("已保存 {}", p.display());
                    self.wb.sub_err.clear();
                }
                Err(e) => self.wb.sub_err = e,
            }
            self.wb.sub_pending_save = false;
        }

        // 播放中：游标跟着音频走，按帧重绘
        let dur_now = self.wb.sub_wave.dur.max(0.001);
        if self.wb.playing {
            let mut done = false;
            if let Some(p) = &self.wb.player {
                let mode = p.mode();
                if mode == "playing" {
                    self.wb.sub_cursor = p.position().clamp(0.0, dur_now);
                    ui.request_repaint();
                } else if mode == "stopped" || mode.is_empty() {
                    done = true;
                }
            } else {
                done = true;
            }
            if done {
                self.wb.playing = false;
            }
        }

        let mut open_srt = false;
        let mut open_audio = false;
        let mut save = false;
        let mut save_as = false;
        let mut toggle_play = false;
        let mut stop_play = false;

        let theme = ui.theme();
        let danger = theme.danger;
        let cursor = self.wb.sub_cursor;
        let dur = self.wb.sub_wave.dur.max(0.001);
        let has_player = self.wb.player.is_some();
        let playing = self.wb.playing;
        let wave_ok = !self.wb.sub_wave.peaks.is_empty();
        let srt_name = self
            .wb
            .sub_doc
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名.srt".into());
        let audio_name = self
            .wb
            .sub_wave
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未载入音频".into());
        // 标题、卡片统一从左侧 15px 起，右侧留 16px；宽度算死，避免 w_fill 把边界吃掉
        let content_w = ui.available_width().max(360.0);
        // 左列表 300 + 左侧 15 边界 + 两处 12 间距 + 右侧 16 边界
        let edit_w = (content_w - 343.0).max(320.0);

        ui.row().w_fill().gap(8).pl(15).children(|ui| {
            ui.text("字幕 / 波形").font_bold().text_size(18);
            ui.text(&srt_name).text_sm().muted();
            if ui.button("打开字幕").small().clicked() {
                open_srt = true;
            }
            if ui.button("打开音频").small().clicked() {
                open_audio = true;
            }
            if ui.button("保存").small().primary().clicked() {
                save = true;
            }
            if ui.button("另存为").small().ghost().clicked() {
                save_as = true;
            }
            ui.spacer();
            if !self.wb.sub_err.is_empty() {
                ui.text(&self.wb.sub_err).text_sm().text_color(danger);
            } else if !self.wb.sub_saved_msg.is_empty() {
                ui.text(&self.wb.sub_saved_msg).text_sm().muted();
            }
        });
        ui.text(" ").text_size(8);

        let hover = move |st: Style| {
            st.border(1, theme.accent.alpha(0.45))
                .shadow(18, 4, theme.shadow)
        };

        // 波形 + 播放控制
        ui.row().w_fill().pl(15).children(|ui| {
        ui.card()
            .w(content_w - 31.0)
            .p(12)
            .gap(8)
            .hover(hover)
            .children(|ui| {
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text(&audio_name).font_bold();
                    if wave_ok {
                        ui.text(format!(
                            "{} · {} Hz · {} 声道",
                            human_secs(self.wb.sub_wave.dur),
                            self.wb.sub_wave.sample_rate,
                            self.wb.sub_wave.channels
                        ))
                        .text_sm()
                        .muted();
                    }
                    ui.text(format!(
                        "{} / {}",
                        subtitle::fmt_time(cursor),
                        subtitle::fmt_time(dur)
                    ))
                    .text_sm()
                    .muted();
                    ui.spacer();
                    if ui
                        .button(if playing { "暂停" } else { "播放" })
                        .small()
                        .primary()
                        .disabled(!has_player)
                        .clicked()
                    {
                        toggle_play = true;
                    }
                    if ui
                        .button("停止")
                        .small()
                        .ghost()
                        .disabled(!has_player)
                        .clicked()
                    {
                        stop_play = true;
                    }
                    ui.text(" ").text_size(1).w(16);
                });
                self.wave_view(ui);
            });
        });
        ui.text(" ").text_size(22);

        // 左：条目列表；右：选中条目的编辑区
        let sel = self.wb.sub_sel;
        let mut add = false;
        let mut del = false;
        let mut set_start = false;
        let mut set_end = false;
        let mut pick: Option<usize> = None;
        let mut edited = false;
        {
            let doc = &mut self.wb.sub_doc;
            ui.row().w_fill().gap(12).pl(15).children(|ui| {
                ui.card()
                    .w(300.0)
                    .h(250.0)
                    .p(12)
                    .gap(6)
                    .hover(hover)
                    .children(|ui| {
                        ui.row().w_fill().children(|ui| {
                            ui.text("字幕条目").font_bold();
                            ui.text(format!("{} 条", doc.cues.len())).text_sm().muted();
                            ui.spacer();
                            if ui.button("＋ 新增").small().primary().clicked() {
                                add = true;
                            }
                            ui.text(" ").text_size(1).w(8);
                        });
                        ui.separator();
                        ui.scroll().h_fill().children(|ui| {
                            if doc.cues.is_empty() {
                                ui.text("还没有字幕，按「＋ 新增」").muted();
                            }
                            for (i, c) in doc.cues.iter().enumerate() {
                                let preview = if c.text.trim().is_empty() {
                                    "（空）".to_string()
                                } else {
                                    clip_mid(c.text.trim(), 16)
                                };
                                let label = if sel == Some(i) {
                                    format!("▸ {:02}  {}", i + 1, preview)
                                } else {
                                    format!("   {:02}  {}", i + 1, preview)
                                };
                                if ui
                                    .menu_item(label)
                                    .description(format!(
                                        "{} → {}",
                                        subtitle::fmt_time(c.start),
                                        subtitle::fmt_time(c.end)
                                    ))
                                    .clicked()
                                {
                                    pick = Some(i);
                                }
                            }
                        });
                    });

                ui.card()
                    .w(edit_w)
                    .h(250.0)
                    .p(16)
                    .gap(10)
                    .hover(hover)
                    .children(|ui| {
                        let Some(i) = sel.filter(|i| *i < doc.cues.len()) else {
                            ui.text("左侧选一条字幕，或先「打开字幕」").muted();
                            return;
                        };
                        let c = &mut doc.cues[i];
                        ui.row().w_fill().children(|ui| {
                            ui.text(format!("第 {} 条", i + 1)).font_bold().text_size(16);
                            ui.spacer();
                            ui.text(format!(
                                "时长 {:.1}s",
                                (c.end - c.start).max(0.0)
                            ))
                            .text_sm()
                            .muted();
                        });
                        ui.row().w_fill().gap(6).children(|ui| {
                            ui.text("起点").text_sm().muted();
                            ui.text(subtitle::fmt_time(c.start)).text_sm();
                            if ui.button("−0.1").small().ghost().clicked() {
                                c.start = (c.start - 0.1).max(0.0);
                            }
                            if ui.button("+0.1").small().ghost().clicked() {
                                c.start += 0.1;
                            }
                            ui.spacer();
                        });
                        ui.row().w_fill().gap(6).children(|ui| {
                            ui.text("终点").text_sm().muted();
                            ui.text(subtitle::fmt_time(c.end)).text_sm();
                            if ui.button("−0.1").small().ghost().clicked() {
                                c.end = (c.end - 0.1).max(c.start);
                            }
                            if ui.button("+0.1").small().ghost().clicked() {
                                c.end += 0.1;
                            }
                            ui.spacer();
                        });
                        if ui
                            .text_input(&mut c.text)
                            .multiline(3)
                            .w((edit_w - 32.0).max(200.0))
                            .changed()
                        {
                            edited = true;
                        }
                        ui.row().w_fill().gap(8).children(|ui| {
                            if ui.button("起点 = 游标").small().clicked() {
                                set_start = true;
                            }
                            if ui.button("终点 = 游标").small().ghost().clicked() {
                                set_end = true;
                            }
                            if ui.button("删除这条").small().danger().clicked() {
                                del = true;
                            }
                            ui.spacer();
                        });
                    });
            });
        }

        if let Some(i) = pick
            && i < self.wb.sub_doc.cues.len()
        {
            self.wb.sub_sel = Some(i);
            self.wb.sub_cursor = self.wb.sub_doc.cues[i].start;
            if self.wb.playing
                && let Some(p) = &self.wb.player
            {
                let _ = p.play_from(self.wb.sub_cursor);
            }
        }
        if add {
            let at = self
                .wb
                .sub_doc
                .cues
                .iter()
                .position(|x| x.start > self.wb.sub_cursor)
                .unwrap_or(self.wb.sub_doc.cues.len());
            self.wb.sub_doc.cues.insert(
                at,
                subtitle::Cue {
                    start: self.wb.sub_cursor,
                    end: self.wb.sub_cursor + 2.0,
                    text: String::new(),
                },
            );
            self.wb.sub_doc.dirty = true;
            self.wb.sub_sel = Some(at);
        }
        if del
            && let Some(i) = self.wb.sub_sel
            && i < self.wb.sub_doc.cues.len()
        {
            self.wb.sub_doc.cues.remove(i);
            self.wb.sub_doc.dirty = true;
            self.wb.sub_sel = if self.wb.sub_doc.cues.is_empty() {
                None
            } else {
                Some(i.min(self.wb.sub_doc.cues.len() - 1))
            };
        }
        if let Some(i) = self.wb.sub_sel
            && i < self.wb.sub_doc.cues.len()
        {
            if set_start {
                self.wb.sub_doc.cues[i].start = self.wb.sub_cursor;
                self.wb.sub_doc.cues[i].end = self.wb.sub_doc.cues[i].end.max(self.wb.sub_cursor);
                self.wb.sub_doc.dirty = true;
            }
            if set_end {
                self.wb.sub_doc.cues[i].end = self.wb.sub_cursor.max(self.wb.sub_doc.cues[i].start);
                self.wb.sub_doc.dirty = true;
            }
        }
        if edited {
            self.wb.sub_doc.dirty = true;
        }

        // 工具条动作
        if open_srt {
            ui.show_file_dialog(
                "wb-srt",
                cpui::FileDialog::open_file().filter("字幕", &["srt"]),
            );
        }
        if open_audio {
            ui.show_file_dialog(
                "wb-audio",
                cpui::FileDialog::open_file().filter("音频", &["wav", "mp3"]),
            );
        }
        if save {
            if let Some(p) = self.wb.sub_doc.path.clone() {
                match self.wb.sub_doc.save(&p) {
                    Ok(()) => {
                        self.wb.sub_saved_msg = format!("已保存 {}", p.display());
                        self.wb.sub_err.clear();
                    }
                    Err(e) => self.wb.sub_err = e,
                }
            } else {
                self.wb.sub_pending_save = true;
                ui.show_file_dialog(
                    "wb-save",
                    cpui::FileDialog::save_file()
                        .filter("字幕", &["srt"])
                        .file_name("subtitle.srt"),
                );
            }
        }
        if save_as {
            self.wb.sub_pending_save = true;
            ui.show_file_dialog(
                "wb-save",
                cpui::FileDialog::save_file()
                    .filter("字幕", &["srt"])
                    .file_name("subtitle.srt"),
            );
        }
        if toggle_play {
            if self.wb.playing {
                if let Some(p) = &self.wb.player {
                    p.pause();
                }
                self.wb.playing = false;
            } else if let Some(p) = &self.wb.player
                && p.play_from(self.wb.sub_cursor).is_ok()
            {
                self.wb.playing = true;
            }
        }
        if stop_play {
            if let Some(p) = &self.wb.player {
                p.stop();
            }
            self.wb.playing = false;
            self.wb.sub_cursor = 0.0;
        }
        if !self.wb.sub_doc.cues.is_empty() && self.wb.sub_sel.is_none() {
            self.wb.sub_sel = Some(0);
        }
    }

    /// 波形：时间刻度 + 字幕区间 + 峰值 + 游标；点哪儿就把游标挪到哪儿。
    fn wave_view(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let wave = self.wb.sub_wave.clone();
        let cues = self.wb.sub_doc.cues.clone();
        let sel = self.wb.sub_sel;
        let cursor = self.wb.sub_cursor;
        let dur = wave.dur.max(0.001);
        let resp = ui.canvas(Sizing::FILL, 130).paint(|p| {
            let (w, h) = p.size();
            p.rounded(Rect::new(0.0, 0.0, w, h), 8.0, theme.muted.alpha(0.45));
            let top = 22.0;

            // 时间刻度
            let step = ruler_step(dur);
            let mut t = 0.0;
            while t <= dur + 1e-9 {
                let x = (t / dur) as f32 * w;
                p.line((x, top), (x, h), 1.0, theme.border.alpha(0.35));
                p.text(
                    Font::ui(9.5),
                    (x + 3.0, 3.0),
                    ruler_time(t),
                    theme.muted_foreground,
                );
                t += step;
            }

            // 字幕区间
            for (i, c) in cues.iter().enumerate() {
                let x0 = (c.start / dur).clamp(0.0, 1.0) as f32 * w;
                let x1 = (c.end / dur).clamp(0.0, 1.0) as f32 * w;
                if x1 <= x0 {
                    continue;
                }
                let bw = (x1 - x0).max(1.0);
                let on = sel == Some(i);
                p.rect(
                    Rect::new(x0, top, bw, h - top),
                    theme.accent.alpha(if on { 0.30 } else { 0.14 }),
                );
                p.rect(
                    Rect::new(x0, top, bw, 3.0),
                    theme.accent.alpha(if on { 1.0 } else { 0.65 }),
                );
                if bw > 26.0 {
                    p.text(
                        Font::ui(9.5).bold(),
                        (x0 + 5.0, top + 5.0),
                        i + 1,
                        theme.foreground,
                    );
                }
            }

            // 波形
            if !wave.peaks.is_empty() {
                let n = wave.peaks.len();
                let mid = (top + h) / 2.0;
                let amp = (h - top) * 0.40;
                for (i, peak) in wave.peaks.iter().enumerate() {
                    let x = i as f32 / (n.saturating_sub(1).max(1) as f32) * w;
                    let hh = (peak * amp).max(0.5);
                    p.line((x, mid - hh), (x, mid + hh), 1.0, theme.accent);
                }
            } else {
                p.text(
                    Font::ui(11.0),
                    (12.0, top + 16.0),
                    "打开音频后在这里显示波形",
                    theme.muted_foreground,
                );
            }

            // 游标 + 时间气泡
            let cx = (cursor / dur).clamp(0.0, 1.0) as f32 * w;
            p.line((cx, top), (cx, h), 1.5, theme.foreground);
            let label = subtitle::fmt_time(cursor);
            let tw = p.measure(Font::ui(9.5), &label);
            let bx = (cx - tw / 2.0 - 5.0).clamp(0.0, (w - tw - 10.0).max(0.0));
            p.rect(Rect::new(bx, h - 17.0, tw + 10.0, 14.0), theme.foreground);
            p.text(
                Font::ui(9.5),
                (bx + 5.0, h - 15.0),
                &label,
                theme.background,
            );
        });
        if resp.clicked()
            && let Some((px, _)) = ui.pointer()
        {
            let r = resp.rect();
            if r.w > 1.0 {
                let t = ((px - r.x) / r.w).clamp(0.0, 1.0) as f64 * dur;
                self.wb.sub_cursor = t;
                if self.wb.playing
                    && let Some(p) = &self.wb.player
                {
                    let _ = p.play_from(t);
                }
            }
        }
    }
    // ---------------------------------------------------------------- 全局热键
    /// 全局热键 / Ctrl+K：切到工作台的启动器页，输入框自动聚焦。
    pub(crate) fn launcher_overlay(&mut self, ui: &mut Ui<'_>) {
        if self.wb.hotkey.is_none() {
            self.wb.hotkey = Some(launcher::spawn_hotkey(ui.waker()));
        }
        let hot = self
            .wb
            .hotkey
            .as_ref()
            .map(|f| f.swap(false, Ordering::SeqCst))
            .unwrap_or(false);
        if hot || ui.shortcut_pressed(Shortcut::command('k')) {
            self.page = Page::Workbench;
            self.wb.open_launcher();
            ui.request_repaint();
        }
    }
}

// ---------------------------------------------------------------- 任务管理器式信息台

const PROC_STATUS_W: f32 = 100.0;
const PROC_CPU_W: f32 = 78.0;
const PROC_MEM_W: f32 = 104.0;
const PROC_DISK_W: f32 = 100.0;

#[derive(Clone)]
struct ProcGroup {
    name: String,
    count: usize,
    cpu: f32,
    mem: u64,
    disk: u64,
    pid: u32,
    exe: String,
    status: String,
    app: bool,
}

fn build_proc_groups(s: &Snapshot, idx: &[usize]) -> Vec<ProcGroup> {
    let mut groups: Vec<ProcGroup> = Vec::new();
    for &pi in idx {
        let p = &s.procs[pi];
        let name = if p.name.is_empty() {
            "?".to_string()
        } else {
            p.name.clone()
        };
        if let Some(g) = groups
            .iter_mut()
            .find(|g| g.name.eq_ignore_ascii_case(&name))
        {
            g.count += 1;
            g.cpu += p.cpu;
            g.mem = g.mem.saturating_add(p.mem);
            g.disk = g
                .disk
                .saturating_add(p.disk_read.saturating_add(p.disk_write));
            if g.exe.is_empty() {
                g.exe = p.exe.clone();
            }
        } else {
            groups.push(ProcGroup {
                name,
                count: 1,
                cpu: p.cpu,
                mem: p.mem,
                disk: p.disk_read.saturating_add(p.disk_write),
                pid: p.pid,
                exe: p.exe.clone(),
                status: p.status.clone(),
                app: !proc_is_background(p),
            });
        }
    }
    groups.sort_by(|a, b| {
        b.cpu
            .partial_cmp(&a.cpu)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.mem.cmp(&a.mem))
    });
    groups
}

fn info_sidebar(
    ui: &mut Ui<'_>,
    s: &Snapshot,
    theme: Theme,
    current: PerfPane,
    pick: &mut Option<PerfPane>,
) {
    let mem_pct = s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
    let cpu_hist: Vec<f32> = s.hist.iter().map(|(c, _)| *c).collect();
    let mem_hist: Vec<f32> = s.hist.iter().map(|(_, m)| *m).collect();
    let disk_hist: Vec<f32> = s.disk_hist.iter().copied().collect();
    let rx_hist: Vec<f32> = s.net_hist.iter().map(|(r, _)| *r).collect();
    let tx_hist: Vec<f32> = s.net_hist.iter().map(|(_, t)| *t).collect();
    let disk = s.disks.first();
    let disk_pct = disk
        .map(|d| d.total.saturating_sub(d.free) as f32 / d.total.max(1) as f32 * 100.0)
        .unwrap_or(0.0);

    ui.column().w(232).gap(6).children(|ui| {
        let cpu_value = if s.cpu_freq > 0 {
            format!("{:.0}%  {:.2} GHz", s.cpu, s.cpu_freq as f32 / 1000.0)
        } else {
            format!("{:.0}%", s.cpu)
        };
        info_card(
            ui,
            theme,
            PerfPane::Cpu,
            current,
            pick,
            "CPU",
            &cpu_value,
            &short_cpu(&s.cpu_brand),
            &[(&cpu_hist, theme.accent)],
            IconName::Cpu,
        );
        info_card(
            ui,
            theme,
            PerfPane::Memory,
            current,
            pick,
            "内存",
            &format!("{mem_pct:.0}%"),
            &format!("{} / {}", human_bytes(s.mem_used), human_bytes(s.mem_total)),
            &[(&mem_hist, theme.accent)],
            IconName::Database,
        );
        let (disk_title, disk_sub) = match disk {
            Some(d) => (format!("磁盘 {}", d.mount), d.name.clone()),
            None => ("磁盘".to_string(), "没有可读磁盘".to_string()),
        };
        info_card(
            ui,
            theme,
            PerfPane::Disk,
            current,
            pick,
            &disk_title,
            &format!("{disk_pct:.0}%"),
            &clip_mid(&disk_sub, 28),
            &[(&disk_hist, theme.accent)],
            IconName::HardDrive,
        );
        info_card(
            ui,
            theme,
            PerfPane::Network,
            current,
            pick,
            "网络",
            &format!("↓ {}", human_rate(s.net_rx)),
            &format!("↑ {}", human_rate(s.net_tx)),
            &[(&rx_hist, theme.accent), (&tx_hist, theme.success)],
            IconName::Wifi,
        );
        info_card(
            ui,
            theme,
            PerfPane::Host,
            current,
            pick,
            "本机",
            &clip_mid(&s.host, 26),
            &format!("{} 个进程", s.proc_count),
            &[],
            IconName::Laptop,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn info_card(
    ui: &mut Ui<'_>,
    theme: Theme,
    pane: PerfPane,
    current: PerfPane,
    pick: &mut Option<PerfPane>,
    title: &str,
    value: &str,
    sub: &str,
    series: &[(&[f32], Color)],
    icon: IconName,
) {
    let selected = pane == current;
    // 选中态用 animate 过渡，点左侧卡片时边框和底色是慢慢亮起来的，不是硬切。
    let sel_t = ui.animate(("perf_card", pane as u8), if selected { 1.0 } else { 0.0 });
    let style = Style::row()
        .w_fill()
        .h(68)
        .p(8)
        .gap(9)
        .items_center()
        .bg(theme.surface.mix(theme.accent, 0.06 * sel_t))
        .border(1, theme.border.mix(theme.accent.alpha(0.75), sel_t))
        .rounded(theme.radius_lg)
        .shadow(10, 1, theme.shadow);
    let (_, resp) = ui
        .container(style)
        .hover(move |s| {
            if selected {
                s.bg(theme.accent.alpha(0.10))
                    .border(1, theme.accent.alpha(0.9))
            } else {
                s.bg(theme.muted).border(1, theme.border_strong)
            }
        })
        .active(move |s| s.bg(theme.accent.alpha(0.12)))
        .children_with_response(|ui| {
            if series.is_empty() {
                ui.icon(icon)
                    .size(28)
                    .text_color(if selected {
                        theme.accent
                    } else {
                        theme.muted_foreground
                    });
            } else {
                mini_chart(ui, series, theme, 56.0, 46.0);
            }
            ui.column().w_fill().gap(1).children(|ui| {
                ui.text(title).text_size(13).font_medium().truncate();
                ui.text(value).text_size(14).font_medium().truncate();
                if !sub.is_empty() {
                    ui.text(sub).text_sm().muted().truncate();
                }
            });
        });
    if resp.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }
    if resp.clicked() {
        *pick = Some(pane);
    }
}

fn info_detail(ui: &mut Ui<'_>, s: &Snapshot, theme: Theme, pane: PerfPane) {
    let mem_pct = s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
    ui.column().w_fill().gap(12).children(|ui| match pane {
        PerfPane::Cpu => {
            detail_head(ui, theme, "CPU", &s.cpu_brand);
            let hist: Vec<f32> = s.hist.iter().map(|(c, _)| *c).collect();
            chart_caption(ui, "利用率", &format!("{:.0}%", s.cpu), theme);
            perf_chart(
                ui,
                vec![(hist, theme.accent)],
                PERF_CHART_HEIGHT,
                100.0,
                theme,
                "正在采样…",
            );
            let speed = if s.cpu_freq > 0 {
                format!("{:.2} GHz", s.cpu_freq as f32 / 1000.0)
            } else {
                "—".to_string()
            };
            stat_grid(
                ui,
                theme,
                &[
                    ("利用率", format!("{:.0}%", s.cpu), "最近 90 秒"),
                    ("速度", speed, "第一个逻辑核"),
                    ("逻辑处理器", s.cores.len().to_string(), "线程"),
                    ("进程", s.proc_count.to_string(), "系统总数"),
                ],
            );
            core_grid(ui, s, theme);
        }
        PerfPane::Memory => {
            detail_head(ui, theme, "内存", &format!("{} 物理内存", human_bytes(s.mem_total)));
            let hist: Vec<f32> = s.hist.iter().map(|(_, m)| *m).collect();
            chart_caption(
                ui,
                "使用中",
                &format!(
                    "{} / {}",
                    human_bytes(s.mem_used),
                    human_bytes(s.mem_total)
                ),
                theme,
            );
            perf_chart(
                ui,
                vec![(hist, theme.accent)],
                PERF_CHART_HEIGHT,
                100.0,
                theme,
                "正在采样…",
            );
            let avail = s.mem_total.saturating_sub(s.mem_used);
            let (swap_value, swap_sub) = if s.swap_total > 0 {
                (
                    human_bytes(s.swap_used),
                    format!("共 {}", human_bytes(s.swap_total)),
                )
            } else {
                ("—".to_string(), "无交换分区".to_string())
            };
            stat_grid(
                ui,
                theme,
                &[
                    ("使用中", human_bytes(s.mem_used), &format!("{mem_pct:.0}%")),
                    ("可用", human_bytes(avail), "物理内存"),
                    ("已提交", swap_value, &swap_sub),
                    ("使用率", format!("{mem_pct:.0}%"), "当前"),
                ],
            );
        }
        PerfPane::Disk => {
            let disk = s.disks.first();
            let title = disk
                .map(|d| format!("磁盘 {}", d.mount))
                .unwrap_or_else(|| "磁盘".to_string());
            let meta = disk.map(|d| d.name.as_str()).unwrap_or("");
            detail_head(ui, theme, &title, meta);
            let hist: Vec<f32> = s.disk_hist.iter().copied().collect();
            let pct = disk
                .map(|d| {
                    d.total.saturating_sub(d.free) as f32 / d.total.max(1) as f32 * 100.0
                })
                .unwrap_or(0.0);
            chart_caption(ui, "磁盘活动", &human_rate(s.disk_rate), theme);
            let max = hist.iter().copied().fold(0.0, f32::max).max(1.0) * 1.15;
            perf_chart(
                ui,
                vec![(hist, theme.accent)],
                PERF_CHART_HEIGHT,
                max,
                theme,
                "暂无磁盘活动",
            );
            let (total, free) = disk
                .map(|d| (human_bytes(d.total), human_bytes(d.free)))
                .unwrap_or(("—".to_string(), "—".to_string()));
            let used = disk
                .map(|d| human_bytes(d.total.saturating_sub(d.free)))
                .unwrap_or_else(|| "—".to_string());
            stat_grid(
                ui,
                theme,
                &[
                    ("容量", total, "总空间"),
                    ("可用", free, "剩余空间"),
                    ("已使用", used, "当前"),
                    ("使用率", format!("{pct:.0}%"), "容量占用"),
                ],
            );
            if s.disks.len() > 1 {
                disk_rows(ui, s, theme);
            }
        }
        PerfPane::Network => {
            detail_head(ui, theme, "网络", "接收 / 发送");
            let rx: Vec<f32> = s.net_hist.iter().map(|(r, _)| *r).collect();
            let tx: Vec<f32> = s.net_hist.iter().map(|(_, t)| *t).collect();
            let max = rx
                .iter()
                .chain(tx.iter())
                .copied()
                .fold(0.0, f32::max)
                .max(1.0);
            ui.row().w_fill().gap(16).children(|ui| {
                ui.text(format!("● 接收 {}", human_rate(s.net_rx)))
                    .text_sm()
                    .text_color(theme.accent);
                ui.text(format!("● 发送 {}", human_rate(s.net_tx)))
                    .text_sm()
                    .text_color(theme.success);
            });
            perf_chart(
                ui,
                vec![(rx, theme.accent), (tx, theme.success)],
                PERF_CHART_HEIGHT,
                max * 1.15,
                theme,
                "正在采样…",
            );
            stat_grid(
                ui,
                theme,
                &[
                    ("接收", human_rate(s.net_rx), "当前"),
                    ("发送", human_rate(s.net_tx), "当前"),
                    ("累计接收", human_bytes(s.net_rx_total), "本次开机"),
                    ("累计发送", human_bytes(s.net_tx_total), "本次开机"),
                ],
            );
        }
        PerfPane::Host => {
            detail_head(ui, theme, "本机", &s.host);
            stat_grid(
                ui,
                theme,
                &[
                    ("操作系统", short_os(&s.os), "当前系统"),
                    ("内核", s.kernel.clone(), "版本"),
                    ("已运行", human_uptime_short(s.uptime), "本次开机"),
                    ("进程", s.proc_count.to_string(), "系统总数"),
                ],
            );
            ui.container(
                Style::column()
                    .w_fill()
                    .p(14)
                    .gap(8)
                    .bg(theme.surface)
                    .border(1, theme.border)
                    .rounded(theme.radius_sm),
            )
            .children(|ui| {
                ui.text("磁盘").text_sm().muted();
                disk_rows(ui, s, theme);
            });
            ui.container(
                Style::column()
                    .w_fill()
                    .p(14)
                    .gap(6)
                    .bg(theme.surface)
                    .border(1, theme.border)
                    .rounded(theme.radius_sm),
            )
            .children(|ui| {
                ui.text("设备").text_sm().muted();
                ui.text(format!("处理器：{}", clip_mid(&s.cpu_brand, 58))).text_sm();
                ui.text(format!(
                    "内存：{} / {} · 交换分区：{} / {}",
                    human_bytes(s.mem_used),
                    human_bytes(s.mem_total),
                    human_bytes(s.swap_used),
                    human_bytes(s.swap_total)
                ))
                .text_sm()
                .muted();
                ui.text(format!(
                    "网络：累计接收 {} · 发送 {}",
                    human_bytes(s.net_rx_total),
                    human_bytes(s.net_tx_total)
                ))
                .text_sm()
                .muted();
            });
        }
    });
}

fn detail_head(ui: &mut Ui<'_>, _theme: Theme, title: &str, meta: &str) {
    // 固定标题行高度：中文标题（内存）和拉丁标题（CPU）的字形行高不同，
    // 不固定会把下面的图表起点带出几个像素的差。
    ui.row().w_fill().h(40.0).items_center().children(|ui| {
        ui.text(title).text_size(30).font_bold();
        ui.spacer();
        if !meta.is_empty() {
            ui.text(clip_mid(meta, 52)).text_size(14).muted().truncate();
        }
    });
}

fn chart_caption(ui: &mut Ui<'_>, label: &str, value: &str, theme: Theme) {
    ui.row().w_fill().h(30.0).items_center().children(|ui| {
        ui.text(label).text_sm().muted();
        ui.spacer();
        ui.text(value).text_size(22).text_color(theme.foreground);
    });
}

fn short_cpu(name: &str) -> String {
    name.replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "")
        .replace("CPU ", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn short_os(os: &str) -> String {
    let base = os.split('(').next().unwrap_or(os).trim();
    if base.to_ascii_lowercase().starts_with("windows") {
        let parts: Vec<&str> = base.split_whitespace().take(2).collect();
        if parts.len() == 2 {
            return parts.join(" ");
        }
    }
    if base.is_empty() {
        "—".to_string()
    } else {
        base.to_string()
    }
}

fn human_uptime_short(secs: u64) -> String {
    let d = secs / 86400;
    let h = secs % 86400 / 3600;
    let m = secs % 3600 / 60;
    if d > 0 {
        format!("{d} 天 {h} 小时")
    } else if h > 0 {
        format!("{h} 小时 {m} 分")
    } else {
        format!("{m} 分")
    }
}

fn stat_grid(ui: &mut Ui<'_>, _theme: Theme, cells: &[(&str, String, &str)]) {    ui.row().w_fill().gap(20).children(|ui| {
        for (label, value, sub) in cells {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(*label).text_sm().muted();
                let size = if *label == "操作系统" { 18.0 } else { 21.0 };
                ui.text(value).text_size(size).truncate();
                if !sub.is_empty() {
                    ui.text(*sub).text_sm().muted().truncate();
                }
            });
        }
    });
}

/// 任务管理器 CPU 页底部的「内核」小图：每个逻辑核一条 90 秒曲线。
fn core_grid(ui: &mut Ui<'_>, s: &Snapshot, theme: Theme) {
    if s.core_hist.is_empty() {
        return;
    }
    const COLS: usize = 8;
    ui.text("内核").text_sm().muted();
    ui.column().w_fill().gap(8).children(|ui| {
        for (row, chunk) in s.core_hist.chunks(COLS).enumerate() {
            ui.row().w_fill().gap(6).children(|ui| {
                for col in 0..COLS {
                    let Some(hist) = chunk.get(col) else {
                        ui.spacer();
                        continue;
                    };
                    let idx = row * COLS + col;
                    let latest = hist.back().copied().unwrap_or(0.0);
                    let data: Vec<f32> = hist.iter().copied().collect();
                    ui.column().w_fill().gap(1).children(|ui| {
                        ui.row().w_fill().items_center().children(|ui| {
                            ui.text(format!("CPU{idx}")).text_size(9).muted();
                            ui.spacer();
                            ui.text(format!("{latest:.0}%")).text_size(9).muted();
                        });
                        ui.canvas(Sizing::FILL, 20.0).paint(move |p| {
                            let (w, h) = p.size();
                            p.line((0.0, h - 0.5), (w, h - 0.5), 1.0, theme.border.alpha(0.7));
                            draw_series(p, &data, w, h, 100.0, theme.accent, 0.10);
                        });
                    });
                }
            });
        }
    });
}

fn disk_rows(ui: &mut Ui<'_>, s: &Snapshot, theme: Theme) {
    for d in &s.disks {
        let used = d.total.saturating_sub(d.free);
        let pct = used as f32 / d.total.max(1) as f32;
        ui.row().w_fill().gap(8).children(|ui| {
            ui.text(format!("{}  {}", d.mount, d.name)).text_sm();
            ui.spacer();
            ui.text(format!("{} 可用 / {}", human_bytes(d.free), human_bytes(d.total)))
                .text_sm()
                .muted();
        });
        bar(ui, pct, theme.accent, 5.0);
    }
}

fn perf_chart(
    ui: &mut Ui<'_>,
    series: Vec<(Vec<f32>, Color)>,
    height: f32,
    max: f32,
    theme: Theme,
    empty: &'static str,
) {
    ui.canvas(Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        p.rect(Rect::new(0.0, 0.0, w, h), theme.surface);
        let grid = theme.border.alpha(0.55);
        for i in 0..=4 {
            let y = h * i as f32 / 4.0;
            p.line((0.0, y), (w, y), 1.0, grid);
        }
        for i in 0..=8 {
            let x = w * i as f32 / 8.0;
            p.line((x, 0.0), (x, h), 1.0, grid);
        }
        p.line((0.0, 0.0), (w, 0.0), 1.0, theme.border);
        p.line((0.0, h - 0.5), (w, h - 0.5), 1.0, theme.border);
        p.line((0.0, 0.0), (0.0, h), 1.0, theme.border);
        p.line((w - 0.5, 0.0), (w - 0.5, h), 1.0, theme.border);

        let has_data = series.iter().any(|(d, _)| d.len() >= 2);
        if !has_data {
            p.text(
                Font::ui(11.0),
                (12.0, h / 2.0 - 6.0),
                empty,
                theme.muted_foreground,
            );
            return;
        }
        for (data, color) in &series {
            draw_series(p, data, w, h, max, *color, 0.10);
        }
    });
}

fn draw_series(
    p: &mut Painter<'_>,
    data: &[f32],
    w: f32,
    h: f32,
    max: f32,
    color: Color,
    fill_alpha: f32,
) {
    let n = data.len();
    if n < 2 {
        return;
    }
    let max = max.max(1.0);
    let step = w / (n - 1) as f32;
    let pad = 3.0_f32.min(h * 0.08);
    let inner = (h - pad * 2.0).max(1.0);
    if fill_alpha > 0.0 {
        for i in 0..n - 1 {
            let x0 = i as f32 * step;
            let x1 = (i + 1) as f32 * step;
            let y0 = pad + (1.0 - (data[i] / max).clamp(0.0, 1.0)) * inner;
            let y1 = pad + (1.0 - (data[i + 1] / max).clamp(0.0, 1.0)) * inner;
            let y = (y0 + y1) * 0.5;
            p.rect(
                Rect::new(x0, y, (x1 - x0).max(1.0), (h - pad - y).max(0.0)),
                color.alpha(fill_alpha),
            );
        }
    }
    let mut prev: Option<(f32, f32)> = None;
    for (i, v) in data.iter().enumerate() {
        let x = i as f32 * step;
        let y = pad + (1.0 - (*v / max).clamp(0.0, 1.0)) * inner;
        if let Some((px, py)) = prev {
            p.line((px, py), (x, y), 1.5, color);
        }
        prev = Some((x, y));
    }
}

fn mini_chart(
    ui: &mut Ui<'_>,
    series: &[(&[f32], Color)],
    theme: Theme,
    width: f32,
    height: f32,
) {
    let data: Vec<(Vec<f32>, Color)> = series
        .iter()
        .map(|(d, c)| (d.to_vec(), *c))
        .collect();
    let max = data
        .iter()
        .flat_map(|(d, _)| d.iter())
        .copied()
        .fold(0.0, f32::max)
        .max(1.0)
        * 1.10;
    ui.canvas(Sizing::Fixed(width), height).paint(move |p| {
        let (w, h) = p.size();
        p.line(
            (0.0, h - 0.5),
            (w, h - 0.5),
            1.0,
            theme.border.alpha(0.7),
        );
        for (d, color) in &data {
            draw_series(p, d, w, h, max, *color, 0.10);
        }
    });
}

// ---------------------------------------------------------------- 任务管理器式进程表

fn proc_header(ui: &mut Ui<'_>, s: &Snapshot, groups: &[ProcGroup], theme: Theme) {
    let mem_pct = s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
    let disk_rate: u64 = groups.iter().map(|g| g.disk).sum();
    ui.container(
        Style::row()
            .w_fill()
            .bg(theme.surface)
            .border(1, theme.border.alpha(0.7)),
    )
    .children(|ui| {
        ui.container(
            Style::row()
                .w_fill()
                .h(62)
                .pl(10)
                .items_center()
                .gap(5)
                .border(1, theme.border.alpha(0.5)),
        )
        .children(|ui| {
            ui.text("名称").text_sm().muted();
            ui.icon(IconName::ChevronUp)
                .size(11)
                .text_color(theme.muted_foreground);
        });
        proc_header_cell(
            ui,
            theme,
            Sizing::Fixed(PROC_STATUS_W),
            "",
            "状态",
            theme.surface,
        );
        proc_header_cell(
            ui,
            theme,
            Sizing::Fixed(PROC_CPU_W),
            &format!("{:.0}%", s.cpu),
            "CPU",
            theme.accent.alpha(0.05),
        );
        proc_header_cell(
            ui,
            theme,
            Sizing::Fixed(PROC_MEM_W),
            &format!("{mem_pct:.0}%"),
            "内存",
            theme.accent.alpha(0.10),
        );
        proc_header_cell(
            ui,
            theme,
            Sizing::Fixed(PROC_DISK_W),
            &human_rate(disk_rate),
            "磁盘",
            theme.accent.alpha(0.05),
        );
    });
}

fn proc_header_cell(
    ui: &mut Ui<'_>,
    theme: Theme,
    width: Sizing,
    value: &str,
    label: &str,
    bg: Color,
) {
    ui.container(
        Style::column()
            .w(width)
            .h(62)
            .items_center()
            .justify_center()
            .gap(2)
            .bg(bg)
            .border(1, theme.border.alpha(0.5)),
    )
    .children(|ui| {
        if value.is_empty() {
            ui.text(" ").text_size(13);
        } else {
            ui.text(value).text_size(13).font_medium();
        }
        ui.text(label).text_sm().muted();
    });
}

fn proc_group_header(
    ui: &mut Ui<'_>,
    theme: Theme,
    title: &str,
    count: usize,
    open: bool,
) -> bool {
    let (_, resp) = ui
        .container(
            Style::row()
                .w_fill()
                .h(34)
                .pl(8)
                .gap(6)
                .items_center()
                .bg(theme.surface),
        )
        .hover(|st| st.bg(theme.muted))
        .children_with_response(|ui| {
            ui.icon(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size(12)
            .text_color(theme.muted_foreground);
            ui.text(format!("{title} ({count})"))
                .text_size(15)
                .font_medium();
        });
    resp.clicked()
}

fn proc_row(ui: &mut Ui<'_>, theme: Theme, g: &ProcGroup, selected: bool) -> bool {
    let row_bg = if selected {
        theme.accent.alpha(0.09)
    } else {
        theme.surface
    };
    let num_bg = theme.accent.alpha(if selected { 0.16 } else { 0.10 });
    let (_, resp) = ui
        .container(
            Style::row()
                .w_fill()
                .h(30)
                .bg(row_bg),
        )
        .hover(|st| {
            st.bg(if selected {
                theme.accent.alpha(0.12)
            } else {
                theme.muted
            })
        })
        .children_with_response(|ui| {
            ui.container(
                Style::row()
                    .w_fill()
                    .h(30)
                    .pl(10)
                    .pr(8)
                    .gap(7)
                    .items_center(),
            )
            .children(|ui| {
                ui.icon(if g.app {
                    IconName::Package
                } else {
                    IconName::Cpu
                })
                .size(14)
                .text_color(if g.app {
                    theme.accent
                } else {
                    theme.muted_foreground
                });
                let name = if g.count > 1 {
                    format!("{} ({})", clip_mid(&g.name, 44), g.count)
                } else {
                    clip_mid(&g.name, 52)
                };
                ui.text(name).text_size(13).truncate();
            });
            ui.container(
                Style::row()
                    .w(Sizing::Fixed(PROC_STATUS_W))
                    .h(30)
                    .pl(10)
                    .items_center(),
            )
            .children(|ui| {
                if g.app && g.cpu < 0.5 {
                    ui.icon(IconName::Leaf)
                        .size(13)
                        .text_color(theme.success);
                } else {
                    let status = proc_status_label(&g.status);
                    if !status.is_empty() {
                        ui.text(status).text_sm().muted();
                    }
                }
            });
            proc_num_cell(
                ui,
                theme,
                PROC_CPU_W,
                format!("{:.1}%", g.cpu),
                num_bg,
                true,
            );
            proc_num_cell(ui, theme, PROC_MEM_W, human_bytes(g.mem), num_bg, false);
            proc_num_cell(
                ui,
                theme,
                PROC_DISK_W,
                human_rate(g.disk),
                num_bg,
                false,
            );
        });
    resp.clicked()
}

fn proc_num_cell(
    ui: &mut Ui<'_>,
    theme: Theme,
    width: f32,
    text: String,
    bg: Color,
    mono: bool,
) {
    ui.container(
        Style::row()
            .w(Sizing::Fixed(width))
            .h(30)
            .px(8)
            .justify_end()
            .items_center()
            .bg(bg),
    )
    .children(|ui| {
        if mono {
            ui.text(text)
                .text_size(12.5)
                .text_color(theme.foreground)
                .mono();
        } else {
            ui.text(text).text_size(12.5).text_color(theme.foreground);
        }
    });
}

fn proc_status_label(raw: &str) -> &'static str {
    match raw {
        "Zombie" => "已挂起",
        "Stop" => "已暂停",
        "Dead" => "已结束",
        "Tracing" => "跟踪中",
        "Idle" => "空闲",
        _ => "",
    }
}

fn proc_is_background(p: &sysmon::ProcInfo) -> bool {
    let exe = p.exe.to_ascii_lowercase();
    if exe.is_empty() {
        return true;
    }
    if (exe.contains("\\windows\\") && !exe.ends_with("\\explorer.exe"))
        || exe.contains("\\windowsapps\\")
    {
        return true;
    }
    let name = p.name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "system"
            | "registry"
            | "memory compression"
            | "secure system"
            | "svchost.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "smss.exe"
            | "dwm.exe"
            | "fontdrvhost.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "ctfmon.exe"
            | "dllhost.exe"
            | "conhost.exe"
            | "runtimebroker.exe"
            | "searchindexer.exe"
            | "securityhealthservice.exe"
            | "msmpeng.exe"
    )
}

fn bar(ui: &mut Ui<'_>, pct: f32, color: Color, h: f32) {
    let pct = pct.clamp(0.0, 1.0);
    let bg = ui.theme().muted;
    ui.canvas(Sizing::FILL, h).paint(move |p| {
        let (w, _) = p.size();
        p.rounded(Rect::new(0.0, 0.0, w, h), h / 2.0, bg);
        let fw = (w * pct).max(if pct > 0.0 { h } else { 0.0 });
        if fw > 0.0 {
            p.rounded(Rect::new(0.0, 0.0, fw, h), h / 2.0, color);
        }
    });
}

fn ruler_step(dur: f64) -> f64 {
    for s in [
        0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0,
    ] {
        if dur / s <= 7.0 {
            return s;
        }
    }
    900.0
}

fn ruler_time(t: f64) -> String {
    if t >= 60.0 {
        let m = (t / 60.0).floor() as u32;
        let s = t % 60.0;
        format!("{m}:{s:04.1}")
    } else {
        format!("{t:.1}s")
    }
}

fn clip_mid(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        return s.to_string();
    }
    let half = n / 2;
    let head: String = s.chars().take(half).collect();
    let tail: String = s.chars().skip(count - half).collect();
    format!("{head}…{tail}")
}

fn human_secs(t: f64) -> String {
    let m = (t / 60.0).floor() as u32;
    let s = (t % 60.0).floor() as u32;
    if m > 0 {
        format!("{m}:{s:02}")
    } else {
        format!("{s} 秒")
    }
}
