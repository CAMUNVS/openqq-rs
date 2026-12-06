//! 日志页：事件 / 服务控制 / 协议端输出统一成一个终端式流水。
//!
//! 和 cmd 一样：旧日志在上、新日志在下，默认吸底；往上翻会暂停跟随，
//! 点「回到底部」或按 End 继续跟。
use cpui::Theme;

use crate::*;

/// 日志面板内边距；滚动条和视口共用，保证滑轨贴边。
const LOG_PAD: f32 = 10.0;

impl OpenQq {
    pub(crate) fn events_page(&mut self, ui: &mut Ui<'_>) {
        // 进程 stdout / stderr 是后台线程直接写日志环的，不会经过 UI 事件；
        // 靠全局 3 秒心跳刷新太慢，日志页自己起一个 1 秒的轻量唤醒。
        if !self.log_waker_started {
            self.log_waker_started = true;
            let w = ui.waker();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                w.wake();
            });
        }
        let theme = ui.theme();
        let follow_before = self.log_follow;
        let mut clear = false;
        let mut jump_bottom = false;

        ui.row().w_fill().gap(10).pb(8).items_center().children(|ui| {
            ui.text("事件 / 服务 / 应用输出 · 从上往下")
                .text_sm()
                .muted();
            ui.spacer();
            ui.text_input(&mut self.log_filter)
                .placeholder("搜索日志")
                .w(240);
            ui.checkbox(&mut self.log_follow, "自动滚动");
            if ui.button("清空").small().ghost().clicked() {
                clear = true;
            }
        });

        // 从关到开时立即吸底；否则用户可能停在历史里以为按钮没生效。
        if self.log_follow && !follow_before {
            self.ev_scroll.jump_to_bottom();
        }
        if clear {
            logs::clear();
            self.ev_scroll.jump_to_bottom();
        }

        let lines = logs::tail(logs::CAP);
        let q = self.log_filter.trim().to_lowercase();
        let shown: Vec<&String> = lines
            .iter()
            .filter(|line| q.is_empty() || line.to_lowercase().contains(&q))
            .collect();

        ui.row().w_fill().gap(8).pb(6).items_center().children(|ui| {
            ui.text(format!("{} 行", shown.len())).text_sm().muted();
            if !q.is_empty() {
                ui.text(format!("筛选自 {} 行", lines.len()))
                    .text_sm()
                    .muted();
            }
            ui.spacer();
            ui.text("Home / End 跳转；往上翻会自动暂停跟随")
                .text_sm()
                .muted();
        });

        let mut panel = Style::column()
            .w_fill()
            .fill()
            .bg(theme.surface)
            .border(1, theme.border)
            .rounded(theme.radius_lg)
            .shadow(12, 2, theme.shadow);
        panel.clip = true;
        ui.container(panel).p(0).children(|ui| {
            if shown.is_empty() {
                ui.column().p(14.0).children(|ui| {
                    ui.text(if lines.is_empty() {
                        "暂无日志：连接、收发、服务启停都会记录在这里。"
                    } else {
                        "没有匹配的日志。"
                    })
                    .muted();
                });
                return;
            }
            let (_, info) = self.ev_scroll.show_with(
                ui,
                scroll::ScrollOpts {
                    auto: self.log_follow,
                    gap: 0.0,
                    pad: LOG_PAD,
                    align_end: false,
                    ..scroll::ScrollOpts::default()
                },
                |ui| {
                    for line in &shown {
                        log_row(ui, line, theme);
                    }
                },
            );
            // 和消息页同一套滚动条，槽位 1 是日志。
            self.scroll_thumb(ui, &info, LOG_PAD, 1);
            if !info.at_bottom {
                let bx = info.view.0 + info.view.2 - 132.0;
                let by = info.view.1 + info.view.3 - 52.0;
                ui.overlay(Place::At(bx, by)).children(|ui| {
                    if ui.button("回到底部 ↓").small().primary().clicked() {
                        jump_bottom = true;
                    }
                });
            }
        });
        if jump_bottom {
            self.ev_scroll.jump_to_bottom();
        }
    }
}

/// 一行终端日志：时间 / 来源 / 正文，正文允许换行，长 JSON 不会被吞掉。
fn log_row(ui: &mut Ui<'_>, line: &str, theme: Theme) {
    let (time, tag, text) = split_log(line);
    let lower = text.to_lowercase();
    let danger = lower.contains("错误")
        || lower.contains("失败")
        || lower.contains("error")
        || lower.contains("panic")
        || lower.contains("failed");
    let text_color = if danger {
        theme.danger
    } else {
        theme.foreground.alpha(0.86)
    };
    ui.row().w_fill().gap(10).py(1.0).items_start().children(|ui| {
        ui.text(if time.is_empty() { "" } else { &time })
            .mono()
            .text_sm()
            .muted()
            .w(58)
            .truncate();
        ui.text(&tag)
            .mono()
            .text_sm()
            .text_color(if danger { theme.danger } else { theme.accent })
            .w(82)
            .truncate();
        ui.text(text)
            .mono()
            .text_sm()
            .text_color(text_color)
            .w_fill();
    });
}

/// 尽量从各种日志格式里拆出 `(时间, 来源, 正文)`：
/// - `[12:34:56] message  detail`（事件流旧格式）
/// - `[12:34:56] [服务] 切换模式`（服务控制日志）
/// - `[12:34:56] [NapCat] [out] 输出`（协议端 stdout）
/// - `12:34:56 [out] 输出`（旧服务日志）
fn split_log(line: &str) -> (String, String, String) {
    let mut rest = line.trim_end();
    let mut time = String::new();
    let mut tag = String::new();

    if let Some(inner) = rest.strip_prefix('[')
        && let Some(end) = inner.find(']')
    {
        let first = &inner[..end];
        if first == "--:--:--" {
            // 早期 mock 事件用占位时间；不要把占位符当来源标签。
            rest = inner[end + 1..].trim_start();
        } else if looks_like_time(first) {
            time = first.to_string();
            rest = inner[end + 1..].trim_start();
        }
    }
    if time.is_empty()
        && let Some((first, tail)) = rest.split_once(' ')
        && looks_like_time(first)
    {
        time = first.to_string();
        rest = tail.trim_start();
    }

    if let Some(inner) = rest.strip_prefix('[')
        && let Some(end) = inner.find(']')
    {
        tag = inner[..end].trim().to_string();
        rest = inner[end + 1..].trim_start();
    }
    // 旧事件格式的时间后面直接跟 kind，中间是两个空格。
    if tag.is_empty()
        && let Some((first, tail)) = rest.split_once("  ")
        && !first.is_empty()
    {
        tag = first.trim().to_string();
        rest = tail.trim_start();
    }
    // `[服务] 21:55:54 ...` 这种来源在前、时间在后的，也把时间提到独立列。
    if time.is_empty()
        && let Some((first, tail)) = rest.split_once(' ')
        && looks_like_time(first)
    {
        time = first.to_string();
        rest = tail.trim_start();
    }
    if tag.is_empty() {
        tag = "app".into();
    }
    (time, tag, rest.to_string())
}

fn looks_like_time(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 8
        && b[2] == b':'
        && b[5] == b':'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 2 || i == 5 || c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::split_log;

    fn t(s: &str) -> (String, String, String) {
        split_log(s)
    }

    #[test]
    fn 拆事件日志() {
        assert_eq!(
            t("[12:34:56] message  hi"),
            ("12:34:56".into(), "message".into(), "hi".into())
        );
    }

    #[test]
    fn 拆服务日志() {
        assert_eq!(
            t("[12:34:56] [服务] 切换模式"),
            ("12:34:56".into(), "服务".into(), "切换模式".into())
        );
    }

    #[test]
    fn 拆协议端输出() {
        assert_eq!(
            t("[12:34:56] [NapCat] [out] 已连接"),
            ("12:34:56".into(), "NapCat".into(), "[out] 已连接".into())
        );
    }

    #[test]
    fn 无时间戳的启动行也能拆() {
        assert_eq!(
            t("[启动] RustQQ 开始运行"),
            ("".into(), "启动".into(), "RustQQ 开始运行".into())
        );
        assert_eq!(
            t("onebot: ok"),
            ("".into(), "app".into(), "onebot: ok".into())
        );
    }

    #[test]
    fn 旧服务日志时间在前也能拆() {
        assert_eq!(
            t("12:34:56 [out] hello"),
            ("12:34:56".into(), "out".into(), "hello".into())
        );
    }

    #[test]
    fn 占位时间不会变成来源() {
        assert_eq!(
            t("[--:--:--] lifecycle  界面就绪"),
            ("".into(), "lifecycle".into(), "界面就绪".into())
        );
    }
}
