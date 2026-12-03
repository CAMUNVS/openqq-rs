//! OpenQQ-rs 安装程序（图形界面）。
//!
//! 命令行兼容老用法（脚本、静默部署还在用）：
//!
//! ```text
//! OpenQQ-rs-Setup.exe                      图形向导
//! OpenQQ-rs-Setup.exe --silent --dir D:\App  静默安装
//! OpenQQ-rs-Setup.exe --desktop              同时建桌面快捷方式
//! OpenQQ-rs-Setup.exe --no-launch            装完不提示启动
//! ```
//!
//! 界面用 cpui —— 和主程序同一套即时模式渲染器、同一份主题、同一套动效，
//! 所以安装器的观感和本体是一致的，而不是一个系统 MessageBox 弹窗。

#![windows_subsystem = "windows"]

mod payload {
    include!(concat!(env!("OUT_DIR"), "/payload.rs"));
}

use cpui::{App, Bitmap, FileDialog, Options, Ui, Waker, Window};
use setup_core::ops::{self, Check};
use setup_core::ui_kit;
use setup_core::{shell, APP};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Instant;

const WIDTH: f32 = 660.0;
const HEIGHT: f32 = 500.0;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// 填选项
    Form,
    /// 正在装
    Busy,
    /// 装好了
    Done,
    /// 装失败了
    Failed,
}

enum Evt {
    Step(f32, String),
    End(Result<ops::Outcome, String>),
}

struct Setup {
    phase: Phase,
    dir: String,
    start_menu: bool,
    desktop: bool,
    auto_launch: bool,
    /// 目录校验结果：true 表示拒绝安装
    notice: Option<(bool, String)>,
    checked: String,
    pct: f32,
    step: String,
    rx: Option<Receiver<Evt>>,
    /// 每次切步重置，用来驱动入场动画
    t0: Instant,
    outcome: Option<ops::Outcome>,
    error: String,
    launched: bool,
    icon: Bitmap,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |k: &str| args.iter().any(|a| a == k);
    let dir_arg = args
        .iter()
        .position(|a| a == "--dir")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let silent = has("--silent");

    // 兼容：老版本写进注册表的 UninstallString 指向安装器本身
    if has("--uninstall") {
        let dir = dir_arg
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)));
        let Some(dir) = dir else { std::process::exit(2) };
        let mut quiet = |_: f32, _: &str| {};
        match ops::uninstall(&dir, has("--keep-config"), &mut quiet) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let dir = dir_arg.unwrap_or_else(|| shell::default_dir().display().to_string());

    if silent {
        let mut quiet = |_: f32, _: &str| {};
        let opts = ops::InstallOpts {
            start_menu: true,
            desktop: has("--desktop"),
            uninstaller: payload::UNINSTALLER,
        };
        match ops::install(Path::new(&dir), payload::FILES, &opts, &mut quiet) {
            Ok(_) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    let app = Setup::new(dir, has("--desktop"), has("--no-launch"));
    let options = Options::new(format!("{APP} 安装程序"))
        .size(WIDTH, HEIGHT)
        .min_size(600, 440)
        .resizable(false)
        .icon(app.icon.clone());
    if let Err(e) = cpui::run(options, app) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

impl Setup {
    fn new(dir: String, desktop: bool, no_launch: bool) -> Self {
        let mut s = Setup {
            phase: Phase::Form,
            dir,
            start_menu: true,
            desktop,
            auto_launch: !no_launch,
            notice: None,
            checked: String::new(),
            pct: 0.0,
            step: String::new(),
            rx: None,
            t0: Instant::now(),
            outcome: None,
            error: String::new(),
            launched: false,
            icon: ui_kit::app_icon(),
        };
        s.validate();
        s
    }

    /// 目录校验：只在路径变化时做（要真的去试写文件，别每帧都试）
    fn validate(&mut self) {
        if self.checked == self.dir {
            return;
        }
        self.checked = self.dir.clone();
        self.notice = match ops::check_dir(Path::new(&self.dir)) {
            Check::Ok => None,
            Check::Warn(m) => Some((false, m)),
            Check::Deny(m) => Some((true, m)),
        };
    }

    fn denied(&self) -> bool {
        self.notice.as_ref().is_some_and(|(deny, _)| *deny)
    }

    /// 收后台线程的消息。先整体取出再处理，免得一边借 rx 一边改 self。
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
                Evt::End(Ok(outcome)) => {
                    self.outcome = Some(outcome);
                    self.phase = Phase::Done;
                    self.t0 = Instant::now();
                    self.rx = None;
                    self.pct = 1.0;
                    if self.auto_launch && !self.launched {
                        self.launched = true;
                        self.spawn_app();
                    }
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

    fn begin_install(&mut self, waker: Waker) {
        let dir = PathBuf::from(self.dir.trim());
        let opts = ops::InstallOpts {
            start_menu: self.start_menu,
            desktop: self.desktop,
            uninstaller: payload::UNINSTALLER,
        };
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.phase = Phase::Busy;
        self.pct = 0.0;
        self.step = "准备中…".into();
        self.t0 = Instant::now();

        std::thread::spawn(move || {
            let mut quiet = |_: f32, _: &str| {};
            let _ = &mut quiet;
            let result = ops::install(&dir, payload::FILES, &opts, &mut |pct, text| {
                let _ = tx.send(Evt::Step(pct, text.to_string()));
                waker.wake();
            });
            let _ = tx.send(Evt::End(result));
            waker.wake();
        });
    }

    fn spawn_app(&mut self) {
        if let Some(o) = &self.outcome {
            let _ = std::process::Command::new(&o.exe)
                .current_dir(o.exe.parent().unwrap_or(Path::new(".")))
                .spawn();
        }
    }

    // ---------------- 三个页面 ----------------

    fn form_page(&mut self, ui: &mut Ui<'_>) {
        // 文件选择对话框的结果（非阻塞，回来是后面的帧）
        if let Some(paths) = ui.file_dialog_result("pick-dir")
            && let Some(p) = paths.first()
        {
            self.dir = p.display().to_string();
            self.notice = None;
            self.checked.clear();
        }
        self.validate();

        ui.heading("安装到这台电脑");
        ui_kit::caption(
            ui,
            "程序把配置写在程序旁边，装到当前用户目录才能正常保存设置 —— 全程无需管理员权限。",
        );

        let mut dir = self.dir.clone();
        let mut browse = false;
        ui_kit::card(ui, |ui| {
            ui.text("安装位置").text_sm().muted();
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text_input(&mut dir).w_fill();
                if ui.button("浏览…").clicked() {
                    browse = true;
                }
            });
            ui.text(format!("默认 {}  —  可改到任意有写入权限的位置", default_hint()))
                .text_sm()
                .muted();
        });
        if browse {
            ui.show_file_dialog(
                "pick-dir",
                FileDialog::open_folder().title("选择安装位置"),
            );
        }
        if dir != self.dir {
            self.dir = dir;
            self.validate();
        }

        // 校验提示：固定占一行，没有提示也留白 —— 高度不跳，下面的按钮就不会被挤出去
        let theme = ui.theme();
        let (text, color) = match &self.notice {
            Some((true, t)) => (t.as_str(), theme.danger),
            Some((false, t)) => (t.as_str(), theme.warning),
            None => (" ", theme.muted_foreground),
        };
        ui.text(text).text_sm().text_color(color);

        ui_kit::card(ui, |ui| {
            ui.text("快捷方式").text_sm().muted();
            ui.checkbox(&mut self.start_menu, "创建开始菜单快捷方式");
            ui.checkbox(&mut self.desktop, "创建桌面快捷方式");
            ui.separator();
            ui.checkbox(&mut self.auto_launch, "安装完成后启动 OpenQQ-rs");
        });

        // 操作按钮跟着内容走（放在底部固定栏里点不到，见 ui_kit::actions 的注释）
        let mut go = false;
        let solid = !self.denied();
        ui.row().w_fill().justify_between().children(|ui| {
            ui.text(format!("安装后约 {} MB · 无需管理员权限", payload_mb()))
                .text_sm()
                .muted();
            ui.row().gap(8).children(|ui| {
                if ui.button("取消").clicked() {
                    ui.quit();
                }
                // 位置不可用时按钮降级成次要样式，点了也不动（原因已用红字写在上面）
                if solid {
                    if ui.button("安装").primary().clicked() {
                        go = true;
                    }
                } else {
                    ui.button("安装");
                }
            });
        });
        if go {
            let waker = ui.waker();
            self.begin_install(waker);
        }
    }

    fn busy_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("正在安装");
        ui_kit::caption(ui, &self.step);
        ui.progress(self.pct as f64);
        ui_kit::card(ui, |ui| {
            ui.row().w_fill().children(|ui| {
                ui.text(format!("{:.0}%", self.pct * 100.0)).font_semibold();
                ui.spacer();
                ui.text(&self.dir).text_sm().muted().truncate();
            });
        });
        ui_kit::caption(ui, "安装期间请不要关闭窗口。");
    }

    fn done_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("安装完成");
        let theme = ui.theme();
        ui.text("可以直接用了。").text_sm().text_color(theme.success);

        let (size, kept) = match &self.outcome {
            Some(o) => (o.size_kb, o.kept_config),
            None => (0, false),
        };
        ui_kit::card(ui, |ui| {
            ui.text("安装目录").text_sm().muted();
            ui.text(&self.dir);
            ui.separator();
            ui.row().w_fill().children(|ui| {
                ui.text("开始菜单").text_sm().muted();
                ui.spacer();
                if self.start_menu {
                    ui.text("已创建").text_sm();
                } else {
                    ui.text("未创建").text_sm().muted();
                }
            });
            ui.row().w_fill().children(|ui| {
                ui.text("桌面").text_sm().muted();
                ui.spacer();
                if self.desktop {
                    ui.text("已创建").text_sm();
                } else {
                    ui.text("未创建").text_sm().muted();
                }
            });
            ui.row().w_fill().children(|ui| {
                ui.text("占用空间").text_sm().muted();
                ui.spacer();
                ui.text(format!("{:.1} MB", size as f64 / 1024.0)).text_sm();
            });
            if kept {
                ui.separator();
                ui.text("已保留原有 settings.json / plugins.json")
                    .text_sm()
                    .text_color(theme.success);
            }
        });
        ui_kit::caption(ui, "卸载：开始菜单右键，或在「应用和功能」里找 OpenQQ-rs。");

        let mut launch = false;
        let mut finish = false;
        let mut open_dir = false;
        ui_kit::actions(ui, |ui| {
            if ui.button("打开安装目录").clicked() {
                open_dir = true;
            }
            if ui.button("启动 OpenQQ-rs").primary().clicked() {
                launch = true;
            }
            if ui.button("完成").clicked() {
                finish = true;
            }
        });
        if open_dir {
            let _ = shell::ps(&format!(
                "Start-Process explorer.exe -ArgumentList '{}'",
                self.dir.replace('\'', "''")
            ));
        }
        if launch {
            self.spawn_app();
            finish = true;
        }
        if finish {
            ui.quit();
        }
    }

    fn failed_page(&mut self, ui: &mut Ui<'_>) {
        ui.heading("安装没有完成");
        let theme = ui.theme();
        ui_kit::card(ui, |ui| {
            ui.text(&self.error).text_color(theme.danger);
        });
        ui_kit::caption(ui, "常见原因：程序正在运行、目标目录没有写入权限、路径里有特殊字符。");

        let mut back = false;
        let mut quit = false;
        ui_kit::actions(ui, |ui| {
            if ui.button("返回").clicked() {
                back = true;
            }
            if ui.button("退出").primary().clicked() {
                quit = true;
            }
        });
        if back {
            self.phase = Phase::Form;
            self.t0 = Instant::now();
        }
        if quit {
            ui.quit();
        }
    }
}

impl App for Setup {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.pump();
        if self.phase == Phase::Busy {
            ui.request_repaint();
        }
        let e = ui_kit::ease_out(ui_kit::appear(self.t0));

        ui.column().fill().children(|ui| {
            ui_kit::header(ui, &self.icon, "非官方 Rust 重写");
            ui.column()
                .w_fill()
                .p(20)
                .gap(12)
                .offset(0.0, (1.0 - e) * ui_kit::RISE)
                .children(|ui| match self.phase {
                    Phase::Form => self.form_page(ui),
                    Phase::Busy => self.busy_page(ui),
                    Phase::Done => self.done_page(ui),
                    Phase::Failed => self.failed_page(ui),
                });
        });
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        // 安装过程中不许关：一半文件写下去再中断，目录会残废
        self.phase != Phase::Busy
    }
}

/// 载荷总大小（MB），给底栏那句提示用
fn payload_mb() -> String {
    let bytes: usize = payload::FILES.iter().map(|(_, b)| b.len()).sum::<usize>()
        + payload::UNINSTALLER.len();
    format!("{:.1}", bytes as f64 / 1024.0 / 1024.0)
}

fn default_hint() -> String {
    shell::default_dir().display().to_string()
}
