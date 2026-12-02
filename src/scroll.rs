//! 自绘可控滚动区域。
//!
//! cpui 0.1.2 没有公开的滚动位置读写 API，这里用 `Ui::input().scroll`
//! （滚轮 / 触摸增量）加 `Response::rect()`（几何测量）自己维护滚动位置，
//! 实现聊天窗口需要的：吸底跟随、回到底部、回到最新、
//! PageUp / PageDown / Home / End，以及悬停时的滚动条指示。

use cpui::{Key, Style, Ui};

/// 视口内边距，show() 里的 p() 与视口高度换算共用。
pub const PAD: f32 = 12.0;

/// 每轮渲染后测得的滚动状态。
pub struct ScrollInfo {
    /// 视口矩形 (x, y, w, h)
    pub view: (f32, f32, f32, f32),
    /// 内容高度
    pub content_h: f32,
    /// 最大滚动位置（0 表示内容没有超出视口）
    pub max_y: f32,
    /// 当前滚动位置
    pub y: f32,
    /// 是否贴在底部
    pub at_bottom: bool,
    /// 是否贴在顶部
    pub at_top: bool,
    /// 指针是否悬停在视口内
    pub hover: bool,
}

pub struct ChatScroll {
    /// 当前显示位置（每帧向 target 缓动，形成顺滑滚动）
    y: f32,
    /// 目标位置：滚轮 / 翻页键直接改这里
    target: f32,
    /// 吸底：内容增长时自动跟随到底部
    stick: bool,
    /// 待执行的回到底部(1.0) / 回到顶部(0.0)，需要先量出 max_y
    jump: Option<f32>,
    /// 上一帧时间戳，用来算 dt（时间驱动缓动，帧率高低都顺滑）
    last: Option<std::time::Instant>,
}

/// 缓动时间常数（秒）：滚动位置按指数曲线逼近目标。
/// 用**时间**推进而不是每帧固定比例，所以帧率越高动画越细腻、
/// 帧率低时也不会拖手。0.085 ≈ 250ms 到 95%，60fps 下约 16 帧。
const TAU: f32 = 0.085;
/// 与目标的差距小于此值就吸附到位。
const SNAP: f32 = 0.6;

/// 可配置滚动区域选项（`ChatScroll::show_with`）。
pub struct ScrollOpts {
    /// 显式滚轮增量（滚动衔接时由调用方路由）；`None` 表示自己读 `ui.input().scroll`
    pub wheel: Option<f32>,
    /// 是否响应 PageUp / PageDown / Home / End（表单页 false，避免抢输入框的按键）
    pub keys: bool,
    /// 内容增长时吸底跟随
    pub auto: bool,
    /// 内容列间距
    pub gap: f32,
    /// 视口内边距
    pub pad: f32,
    /// 内容不足时贴底（聊天 true，表单页 false）
    pub align_end: bool,
    /// 固定视口高度；`None` = 填满可用空间
    pub height: Option<f32>,
}

impl Default for ScrollOpts {
    fn default() -> Self {
        ScrollOpts {
            wheel: None,
            keys: true,
            auto: false,
            gap: 0.0,
            pad: PAD,
            align_end: true,
            height: None,
        }
    }
}

impl Default for ChatScroll {
    fn default() -> Self {
        ChatScroll::new(true)
    }
}

impl ChatScroll {
    /// `stick = true`：新内容到达时自动跟随到底部（聊天消息用）。
    pub const fn new(stick: bool) -> Self {
        ChatScroll {
            y: 0.0,
            target: 0.0,
            stick,
            jump: None,
            last: None,
        }
    }

    /// 回到底部（按钮点击），带缓动。
    pub fn jump_to_bottom(&mut self) {
        self.stick = true;
        self.jump = Some(1.0);
    }

    /// 回到顶部（事件流最新在顶部，用这个），带缓动。
    pub fn jump_to_top(&mut self) {
        self.stick = false;
        self.jump = Some(0.0);
    }

    /// 渲染滚动区域（消息 / 事件页）：读滚轮与翻页键。
    /// 外层是裁剪视口（内容不足时贴底），内层整体偏移 -y。
    /// 返回构建闭包的结果与本轮测量 / 状态信息。
    pub fn show<'a, R>(
        &mut self,
        ui: &mut Ui<'a>,
        auto: bool,
        gap: f32,
        build: impl FnOnce(&mut Ui<'a>) -> R,
    ) -> (R, ScrollInfo) {
        self.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: true,
                auto,
                gap,
                ..ScrollOpts::default()
            },
            build,
        )
    }

    /// 可配置滚动区域：显式滚轮增量（滚动衔接）、翻页键开关、内边距、固定高度等。
    pub fn show_with<'a, R>(
        &mut self,
        ui: &mut Ui<'a>,
        opts: ScrollOpts,
        build: impl FnOnce(&mut Ui<'a>) -> R,
    ) -> (R, ScrollInfo) {
        // ---- 本帧输入 ----
        let wheel = opts.wheel.unwrap_or_else(|| ui.input().scroll);
        let pointer = ui.input().pointer;
        let mut page = 0.0f32;
        let mut home = false;
        let mut end = false;
        if opts.keys {
            if ui.key_pressed(Key::PageDown) {
                page = 1.0;
            }
            if ui.key_pressed(Key::PageUp) {
                page = -1.0;
            }
            if ui.key_pressed(Key::Home) {
                home = true;
            }
            if ui.key_pressed(Key::End) {
                end = true;
            }
        }

        // ---- 渲染并测量 ----
        // 外层：裁剪视口，内容不足时按需贴底；
        // 内层：内容列，用 offset 平移实现滚动（offset 只移绘制、不占空间）。
        let pad = opts.pad;
        let y = self.y;
        let base = if let Some(h) = opts.height {
            Style::column().w_fill().h(h)
        } else {
            Style::column().fill()
        };
        let mut viewport = ui
            .container(Style {
                clip: true,
                ..base
            })
            .p(pad)
            .gap(opts.gap);
        if opts.align_end {
            viewport = viewport.justify_end();
        }
        let ((result, content_h), view_resp) = viewport.children_with_response(|ui| {
            let (r, c) = ui
                .column()
                .w_fill()
                .gap(opts.gap)
                .offset(0.0, -y)
                .children_with_response(build);
            let rect = c.rect();
            (r, rect.h)
        });
        let v = view_resp.rect();
        let view = (v.x, v.y, v.w, v.h);

        // ---- 滚动位置更新 ----
        let view_h = (view.3 - 2.0 * pad).max(0.0);
        let max_y = (content_h - view_h).max(0.0);
        let hover = pointer.is_some_and(|(px, py)| {
            px >= view.0 && px <= view.0 + view.2 && py >= view.1 && py <= view.1 + view.3
        });

        if home {
            self.target = 0.0;
            self.jump = None;
            self.stick = false;
        } else if end {
            self.target = max_y;
            self.jump = None;
            self.stick = true;
        } else {
            let mut delta = page * view_h * 0.9;
            if hover {
                delta += wheel;
            }
            if delta != 0.0 {
                self.target = (self.target + delta).clamp(0.0, max_y);
                self.stick = self.target >= max_y - 1.0;
            } else if self.stick && opts.auto {
                self.target = max_y;
            }
        }
        if let Some(to) = self.jump.take() {
            self.target = if to > 0.5 { max_y } else { 0.0 };
        }
        self.target = self.target.clamp(0.0, max_y);

        // ---- 缓动逼近（顺滑滚动）：按真实时间推进，未到位就继续请求重绘 ----
        let now = std::time::Instant::now();
        // 首帧按 60fps 估；卡顿时 dt 上限 50ms，避免一步跳完
        let dt = match self.last {
            Some(t) => (now - t).as_secs_f32().clamp(0.0, 0.05),
            None => 1.0 / 60.0,
        };
        self.last = Some(now);
        let diff = self.target - self.y;
        if diff.abs() > SNAP {
            // 指数逼近：k 只取决于经过的时间，与帧率无关
            let k = 1.0 - (-dt / TAU).exp();
            self.y += diff * k;
            ui.request_repaint();
        } else {
            self.y = self.target;
            self.last = None;
        }
        self.y = self.y.clamp(0.0, max_y);

        let info = ScrollInfo {
            view,
            content_h,
            max_y,
            y: self.y,
            at_bottom: self.target >= max_y - 1.0,
            at_top: self.target <= 1.0,
            hover,
        };
        (result, info)
    }
}
