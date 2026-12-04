//! 工作台：本地信息台 / 日志与进程监控 / 启动器 / 字幕波形。
//!
//! 四个工具放在同一页的标签里，侧栏只占一项；启动器另外有 Ctrl+K 与全局热键，
//! 不切页也能呼出。

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use cpui::{Color, Key, Rect, Shortcut, Sizing};

use crate::launcher;
use crate::logs;
use crate::subtitle;
use crate::sysmon::{self, human_bytes, human_rate, human_uptime, Snapshot};
use crate::workbench::Tab;
use crate::*;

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
        // 1 秒一帧就够看监控了；别用 request_repaint 每帧空转把 CPU 拉满
        if !self.wb.waker_started {
            self.wb.waker_started = true;
            let w = ui.waker();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                w.wake();
            });
        }
        ui.text(" ").text_size(6);
        match self.wb.tab {
            Tab::Info => self.wb_info(ui),
            Tab::Monitor => self.wb_monitor(ui),
            Tab::Launcher => self.wb_launcher(ui),
            Tab::Sub => self.wb_subtitle(ui),
        }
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
        let card = |ui: &mut Ui<'_>, title: &str| {
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text(title).text_sm().muted();
            });
        };
        let _ = card;

        ui.row().w_fill().gap(12).children(|ui| {
            // CPU
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("CPU").text_sm().muted();
                ui.row().w_fill().gap(6).children(|ui| {
                    ui.text(format!("{:.0}%", s.cpu)).text_size(26);
                    ui.spacer();
                    ui.text(format!("{} 核", s.cores.len())).text_sm().muted();
                });
                bar(ui, s.cpu / 100.0, theme.accent, 8.0);
                ui.text(if s.cpu_brand.is_empty() {
                    "—".to_string()
                } else {
                    clip_mid(&s.cpu_brand, 46)
                })
                .text_sm()
                .muted();
            });
            // 内存
            let mp = s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("内存").text_sm().muted();
                ui.row().w_fill().gap(6).children(|ui| {
                    ui.text(format!("{mp:.0}%")).text_size(26);
                    ui.spacer();
                    ui.text(format!(
                        "{} / {}",
                        human_bytes(s.mem_used),
                        human_bytes(s.mem_total)
                    ))
                    .text_sm()
                    .muted();
                });
                bar(ui, mp / 100.0, theme.accent, 8.0);
                let swap = if s.swap_total > 0 {
                    format!(
                        "交换 {} / {}",
                        human_bytes(s.swap_used),
                        human_bytes(s.swap_total)
                    )
                } else {
                    "无交换分区".to_string()
                };
                ui.text(swap).text_sm().muted();
            });
        });

        ui.row().w_fill().gap(12).children(|ui| {
            // 磁盘
            ui.card().w_fill().p(14).gap(8).children(|ui| {
                ui.text("磁盘").text_sm().muted();
                if s.disks.is_empty() {
                    ui.text("没有可读的磁盘").text_sm().muted();
                }
                for d in &s.disks {
                    let used = d.total.saturating_sub(d.free);
                    let pct = used as f32 / d.total.max(1) as f32;
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text(format!("{}  {}", d.mount, d.name)).text_sm();
                        ui.spacer();
                        ui.text(format!("{} 可用", human_bytes(d.free)))
                            .text_sm()
                            .muted();
                    });
                    bar(ui, pct, theme.accent, 6.0);
                }
            });
            // 网络
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("网络").text_sm().muted();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text(format!("↓ {}", human_rate(s.net_rx))).text_size(18);
                    ui.spacer();
                    ui.text(format!("↑ {}", human_rate(s.net_tx))).text_size(18);
                });
                ui.text(format!(
                    "累计 ↓ {}   ↑ {}",
                    human_bytes(s.net_rx_total),
                    human_bytes(s.net_tx_total)
                ))
                .text_sm()
                .muted();
            });
        });

        ui.row().w_fill().gap(12).children(|ui| {
            // 本机
            ui.card().w_fill().p(14).gap(4).children(|ui| {
                ui.text("本机").text_sm().muted();
                ui.text(&s.host);
                ui.text(format!("{}  {}", s.os, s.kernel)).text_sm().muted();
                ui.text(format!("已运行 {}", human_uptime(s.uptime)))
                    .text_sm()
                    .muted();
                ui.text(format!("进程 {} 个", s.proc_count)).text_sm().muted();
            });
            // 曲线
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.row().w_fill().children(|ui| {
                    ui.text("最近 90 秒").text_sm().muted();
                    ui.spacer();
                    ui.row().gap(8).children(|ui| {
                        ui.text("CPU").text_sm().text_color(theme.accent);
                        ui.text("内存").text_sm().text_color(theme.muted_foreground);
                    });
                });
                spark(ui, &s.hist, theme.accent, theme.muted_foreground);
            });
        });
    }

    // ---------------------------------------------------------------- 监控
    fn wb_monitor(&mut self, ui: &mut Ui<'_>) {
        let mon = self.monitor();
        let s = mon.snapshot();
        ui.row().w_fill().gap(10).children(|ui| {
            ui.text(format!("进程 {}", s.proc_count)).text_sm();
            ui.text(format!("CPU {:.0}%", s.cpu)).text_sm().muted();
            ui.text(format!(
                "内存 {}",
                human_bytes(s.mem_used)
            ))
            .text_sm()
            .muted();
            ui.spacer();
            {
                let on = self.wb.mon_tab == 0;
                let mut b = ui.button("进程").small();
                b = if on { b.primary() } else { b.ghost() };
                if b.clicked() {
                    self.wb.mon_tab = 0;
                }
            }
            {
                let on = self.wb.mon_tab == 1;
                let mut b = ui.button("日志").small();
                b = if on { b.primary() } else { b.ghost() };
                if b.clicked() {
                    self.wb.mon_tab = 1;
                }
            }
            ui.text(" ").text_size(1).w(16);
        });
        if self.wb.mon_tab == 0 {
            self.wb_procs(ui, &s);
        } else {
            ui.row().w_fill().children(|ui| {
                ui.text("应用日志（最近 400 条，内存里）").text_sm().muted();
                if ui.button("清空").small().ghost().clicked() {
                    logs::clear();
                }
                ui.spacer();
                ui.text(" ").text_size(1).w(16);
            });
            let lines = logs::tail(300);
            if lines.is_empty() {
                ui.text("暂无日志：连接、收发和事件变化会记录在这里。").muted();
            }
            ui.scroll().h_fill().children(|ui| {
                for line in lines.iter().rev() {
                    ui.text(line).text_sm().muted();
                }
            });
        }
    }

    fn wb_procs(&mut self, ui: &mut Ui<'_>, s: &Snapshot) {
        ui.row().w_fill().gap(8).children(|ui| {
            ui.text_input(&mut self.wb.proc_filter)
                .placeholder("按名称 / PID / 路径过滤")
                .w(280);
            ui.spacer();
        });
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
        let mut sel = self
            .wb
            .proc_sel
            .filter(|i| *i < idx.len());
        let cols = [
            cpui::TableColumn::new("名称"),
            cpui::TableColumn::new("PID").w(74),
            cpui::TableColumn::new("CPU").w(70),
            cpui::TableColumn::new("内存").w(92),
        ];
        let rows = idx.len();
        if rows == 0 {
            ui.text("没有匹配的进程").muted();
            self.wb.proc_sel = None;
            return;
        }
        ui.table(&cols, rows)
            .h_fill()
            .selected(&mut sel)
            .show(|row, i| {
                let p = &s.procs[idx[i]];
                let name = if p.name.is_empty() {
                    "?".to_string()
                } else {
                    clip_mid(&p.name, 52)
                };
                row.text(name);
                row.text(p.pid).muted();
                row.text(format!("{:.1}", p.cpu)).mono();
                row.text(human_bytes(p.mem)).mono();
            });
        self.wb.proc_sel = sel;
        if let Some(i) = self.wb.proc_sel
            && let Some(&pi) = idx.get(i)
        {
            let p = &s.procs[pi];
            ui.text(format!("{}  {}", p.name, p.exe))
                .text_sm()
                .muted();
        }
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
        // 打开音频
        if let Some(p) = ui
            .file_dialog_result("wb-audio")
            .and_then(|v| v.first().cloned())
        {
            self.wb.sub_err.clear();
            self.wb.sub_wave = subtitle::Wave::default();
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

        let mut open_srt = false;
        let mut open_audio = false;
        let mut save = false;
        let mut save_as = false;
        let danger = ui.theme().danger;
        ui.row().w_fill().gap(8).children(|ui| {
            if ui.button("打开字幕").clicked() {
                open_srt = true;
            }
            if ui.button("打开音频").clicked() {
                open_audio = true;
            }
            if ui.button("保存").primary().clicked() {
                save = true;
            }
            if ui.button("另存为").ghost().clicked() {
                save_as = true;
            }
            ui.spacer();
            if !self.wb.sub_err.is_empty() {
                ui.text(&self.wb.sub_err).text_sm().text_color(danger);
            } else if !self.wb.sub_saved_msg.is_empty() {
                ui.text(&self.wb.sub_saved_msg).text_sm().muted();
            }
            ui.text(" ").text_size(1).w(16);
        });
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

        self.wave_view(ui);

        // 选中条目的时间操作
        let mut add = false;
        let mut del = false;
        let mut set_start = false;
        let mut set_end = false;
        let cursor = self.wb.sub_cursor;
        ui.row().w_fill().gap(8).children(|ui| {
            ui.text(format!("游标 {}", subtitle::fmt_time(cursor))).text_sm().muted();
            ui.spacer();
            if ui.button("＋ 在游标处新增").small().clicked() {
                add = true;
            }
            if ui.button("起点=游标").small().ghost().clicked() {
                set_start = true;
            }
            if ui.button("终点=游标").small().ghost().clicked() {
                set_end = true;
            }
            if ui.button("删除").small().ghost().clicked() {
                del = true;
            }
            ui.text(" ").text_size(1).w(16);
        });
        if add {
            let c = subtitle::Cue {
                start: cursor,
                end: cursor + 2.0,
                text: String::new(),
            };
            let at = self
                .wb
                .sub_doc
                .cues
                .iter()
                .position(|x| x.start > cursor)
                .unwrap_or(self.wb.sub_doc.cues.len());
            self.wb.sub_doc.cues.insert(at, c);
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
                self.wb.sub_doc.cues[i].start = cursor;
                self.wb.sub_doc.cues[i].end = self.wb.sub_doc.cues[i].end.max(cursor);
                self.wb.sub_doc.dirty = true;
            }
            if set_end {
                self.wb.sub_doc.cues[i].end = cursor.max(self.wb.sub_doc.cues[i].start);
                self.wb.sub_doc.dirty = true;
            }
        }

        // 条目列表
        let mut pick: Option<usize> = None;
        let mut edited = false;
        let sel = self.wb.sub_sel;
        let doc = &mut self.wb.sub_doc;
        ui.scroll().h_fill().children(|ui| {
            for (i, c) in doc.cues.iter_mut().enumerate() {
                let on = sel == Some(i);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        let mut label = ui.button(format!("{}", i + 1));
                        label = if on { label.primary() } else { label.ghost() };
                        if label.small().clicked() {
                            pick = Some(i);
                        }
                        ui.text(format!(
                            "{} → {}",
                            subtitle::fmt_time(c.start),
                            subtitle::fmt_time(c.end)
                        ))
                        .text_sm()
                        .muted();
                        ui.spacer();
                        ui.text(format!("{:.1}s", (c.end - c.start).max(0.0)))
                            .text_sm()
                            .muted();
                    });
                    ui.row().w_fill().children(|ui| {
                        if ui
                            .text_input(&mut c.text)
                            .placeholder("字幕文本")
                            .w(520.0)
                            .changed()
                        {
                            edited = true;
                        }
                    });
                });
                ui.separator();
            }
        });
        if let Some(i) = pick {
            self.wb.sub_sel = Some(i);
            self.wb.sub_cursor = self.wb.sub_doc.cues[i].start;
        }
        if edited {
            self.wb.sub_doc.dirty = true;
        }
        if !self.wb.sub_doc.cues.is_empty() && self.wb.sub_sel.is_none() {
            self.wb.sub_sel = Some(0);
        }
    }

    fn wave_view(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let wave = self.wb.sub_wave.clone();
        let cues = self.wb.sub_doc.cues.clone();
        let cursor = self.wb.sub_cursor;
        let dur = wave.dur.max(0.001);
        let resp = ui.canvas(Sizing::FILL, 116).paint(|p| {
            let (w, h) = p.size();
            p.rounded(Rect::new(0.0, 0.0, w, h), 8.0, theme.muted);
            if wave.peaks.is_empty() {
                return;
            }
            // 波形
            let n = wave.peaks.len();
            let mid = h / 2.0;
            for (i, peak) in wave.peaks.iter().enumerate() {
                let x = i as f32 / (n.saturating_sub(1).max(1) as f32) * w;
                let hh = (peak * (h * 0.42)).max(0.5);
                p.line((x, mid - hh), (x, mid + hh), 1.0, theme.accent);
            }
            // 字幕区间（盖在波形上，顶部一条实线）
            for c in &cues {
                let x0 = (c.start / dur).clamp(0.0, 1.0) as f32 * w;
                let x1 = (c.end / dur).clamp(0.0, 1.0) as f32 * w;
                if x1 > x0 {
                    let bw = (x1 - x0).max(1.0);
                    p.rect(Rect::new(x0, 0.0, bw, h), theme.accent.alpha(0.22));
                    p.rect(Rect::new(x0, 0.0, bw, 3.0), theme.accent);
                }
            }
            // 游标
            let cx = (cursor / dur).clamp(0.0, 1.0) as f32 * w;
            p.line((cx, 0.0), (cx, h), 2.0, theme.foreground);
        });
        if resp.clicked()
            && let Some((px, _)) = ui.pointer()
        {
            let r = resp.rect();
            if r.w > 1.0 {
                let t = ((px - r.x) / r.w).clamp(0.0, 1.0) as f64;
                self.wb.sub_cursor = t * dur;
            }
        }
        if !wave.peaks.is_empty() {
            ui.row().w_fill().children(|ui| {
                if let Some(p) = &wave.path {
                    let name = p
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ui.text(name).text_sm();
                }
                ui.text(format!(
                    "{}   {} Hz  {} ch",
                    human_secs(wave.dur),
                    wave.sample_rate,
                    wave.channels
                ))
                .text_sm()
                .muted();
                ui.spacer();
                ui.text(format!("{} 条字幕", cues.len())).text_sm().muted();
            });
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

fn spark(ui: &mut Ui<'_>, hist: &std::collections::VecDeque<(f32, f32)>, cpu: Color, mem: Color) {
    let data: Vec<(f32, f32)> = hist.iter().copied().collect();
    ui.canvas(Sizing::FILL, 84).paint(move |p| {
        let (w, h) = p.size();
        let n = data.len();
        if n < 2 {
            return;
        }
        let mut prev: Option<(f32, f32, f32)> = None;
        for (i, (c, m)) in data.iter().enumerate() {
            let x = i as f32 / (n - 1) as f32 * w;
            let y = h - (c / 100.0).clamp(0.0, 1.0) * h;
            let ym = h - (m / 100.0).clamp(0.0, 1.0) * h;
            if let Some((px, py, pym)) = prev {
                p.line((px, py), (x, y), 1.5, cpu);
                p.line((px, pym), (x, ym), 1.0, mem);
            }
            prev = Some((x, y, ym));
        }
    });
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
