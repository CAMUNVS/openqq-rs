//! OpenQQ-rs 卸载程序。
//!
//! 独立的小程序（不带载荷），安装时由 setup 写到安装目录里。v0.1.0 的做法是把
//! 整个安装包复制一份当卸载器 —— 于是 8.5MB 的卸载器躺在安装目录里，比程序本身
//! 还占地方。
//!
//! 界面与安装器、与主程序同一套 cpui 主题。
//!
//! ```text
//! uninstall.exe               图形界面
//! uninstall.exe --silent      静默（保留配置）
//! ```
//!
//! 安全约束（比 GUI 更重要）：只删本程序写进去的文件，绝不递归删整个目录 ——
//! 安装位置是用户自己选的，万一选到桌面或盘根，递归删就是灾难。

#![windows_subsystem = "windows"]

use cpui::{App, Bitmap, Options, Ui, Waker, Window};
use setup_core::ops;
use setup_core::ui_kit;
use setup_core::APP;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Instant;

const WIDTH: f32 = 620.0;
const HEIGHT: f32 = 400.0;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Confirm,
    Busy,
    Done,
    Failed,
}

enum Evt {
    Step(f32, String),
    End(Result<(), String>),
}

struct Uninstaller {
    dir: PathBuf,
    keep_config: bool,
    has_config: bool,
    phase: Phase,
    pct: f32,
    step: String,
    error: String,
    rx: Option<Receiver<Evt>>,
    t0: Instant,
    icon: Bitmap,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |k: &str| args.iter().any(|a| a == k);
    let silent = has("--silent");

    let dir = args
        .iter()
        .position(|a| a == "--dir")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."));

    if silent {
        let mut quiet = |_: f32, _: &str| {};
        match ops::uninstall(&dir, !has("--no-keep-config"), &mut quiet) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let app = Uninstaller::new(dir, has("--keep-config"));
    let options = Options::new(format!("卸载 {APP}"))
        .size(WIDTH, HEIGHT)
        .min_size(560, 380)
        .resizable(false)
        .icon(app.icon.clone());
    if let Err(e) = cpui::run(options, app) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

impl Uninstaller {
    fn new(dir: PathBuf, keep_config: bool) -> Self {
        let has_config = ops::CONFIG_FILES.iter().any(|f| dir.join(f).exists());
        Uninstaller {
            dir,
            keep_config: keep_config || has_config,
            has_config,
            phase: Phase::Confirm,
            pct: 0.0,
            step: String::new(),
            error: String::new(),
            rx: None,
            t0: Instant::now(),
            icon: ui_kit::app_icon(),
        }
    }

    fn pump(&mut self) {
        let events: Vec<Evt> = match &self.rx {
            Some(rx) => rx.try_iter().collect(),
            None => return,
        };
        for ev in events {
            match ev {
                Evt::Step(pct, text) => {
                    self.pct = pct;
                    self.step = text;
                }
                Evt::End(Ok(())) => {
                    self.phase = Phase::Done;
                    self.t0 = Instant::now();
                    self.rx = None;
                }
                Evt::End(Err(e)) => {
                    self.error = e;
                    self.phase = Phase::Failed;
                    self.t0 = Instant::now();
                    self.rx = None;
                }
            }
        }
    }

    fn begin(&mut self, waker: Waker) {
        let dir = self.dir.clone();
        let keep = self.keep_config;
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.phase = Phase::Busy;
        self.pct = 0.0;
        self.step = "准备中…".into();
        self.t0 = Instant::now();

        std::thread::spawn(move || {
            let result = ops::uninstall(&dir, keep, &mut |pct, text| {
                let _ = tx.send(Evt::Step(pct, text.to_string()));
                waker.wake();
            });
            let _ = tx.send(Evt::End(result));
            waker.wake();
        });
    }

    fn confirm_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading(format!("卸载 {APP}"));
        ui_kit::caption(ui, "将删除程序文件，并移除开始菜单、桌面快捷方式与卸载信息。");

        ui_kit::card(ui, |ui| {
            ui.text("安装目录").text_sm().muted();
            ui.text(self.dir.display().to_string());
            let size = ops::dir_size_kb(&self.dir);
            ui.row().w_fill().children(|ui| {
                ui.text("占用空间").text_sm().muted();
                ui.spacer();
                ui.text(format!("{:.1} MB", size as f64 / 1024.0)).text_sm();
            });
        });

        ui_kit::card(ui, |ui| {
            if self.has_config {
                ui.checkbox(
                    &mut self.keep_config,
                    "保留配置（settings.json / plugins.json）",
                );
                ui_kit::caption(ui, "保留的话，重新安装后人格、Key、插件规则都还在。");
            } else {
                ui.text("没有找到配置文件。").text_sm().muted();
            }
        });

        let mut start = false;
        ui_kit::actions(ui, |ui| {
            if ui.button("取消").clicked() {
                ui.quit();
            }
            if ui.button("卸载").danger().clicked() {
                start = true;
            }
        });
        if start {
            let waker = ui.waker();
            self.begin(waker);
        }
    }

    fn busy_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("正在卸载");
        ui_kit::caption(ui, &self.step);
        ui.progress(self.pct as f64);
    }

    fn done_page(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        ui.heading("卸载完成");
        ui.text(if self.keep_config {
            "程序已删除，配置文件保留在原目录。"
        } else {
            "程序和配置都已删除。"
        })
        .text_sm()
        .text_color(theme.success);

        if self.keep_config {
            ui_kit::card(ui, |ui| {
                ui.text("留下的配置").text_sm().muted();
                ui.text(self.dir.join("settings.json").display().to_string());
                ui_kit::caption(ui, "重新安装到同一目录时，人格、Key 和插件规则都会自动接着用。");
            });
        }

        let mut quit = false;
        ui_kit::actions(ui, |ui| {
            if ui.button("关闭").primary().clicked() {
                quit = true;
            }
        });
        if quit {
            ui.quit();
        }
    }

    fn failed_page(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        ui.heading("卸载没有完成");
        ui_kit::card(ui, |ui| {
            ui.text(&self.error).text_color(theme.danger);
        });
        ui_kit::caption(ui, "程序正在运行时无法删除自身文件，请先从托盘或任务管理器退出 OpenQQ-rs。");

        let mut back = false;
        let mut quit = false;
        ui_kit::actions(ui, |ui| {
            if ui.button("重试").clicked() {
                back = true;
            }
            if ui.button("关闭").primary().clicked() {
                quit = true;
            }
        });
        if back {
            self.phase = Phase::Confirm;
            self.t0 = Instant::now();
        }
        if quit {
            ui.quit();
        }
    }
}

impl App for Uninstaller {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.pump();
        if self.phase == Phase::Busy {
            ui.request_repaint();
        }
        let e = ui_kit::ease_out(ui_kit::appear(self.t0));

        ui.column().fill().children(|ui| {
            ui_kit::header(ui, &self.icon, "卸载程序");
            ui.column()
                .w_fill()
                .p(20)
                .gap(12)
                .offset(0.0, (1.0 - e) * ui_kit::RISE)
                .children(|ui| match self.phase {
                    Phase::Confirm => self.confirm_page(ui),
                    Phase::Busy => self.busy_page(ui),
                    Phase::Done => self.done_page(ui),
                    Phase::Failed => self.failed_page(ui),
                });
        });
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        self.phase != Phase::Busy
    }
}
