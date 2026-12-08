//! 自绘可控滚动区域。
//!
//! cpui 0.1.2 没有公开的滚动位置读写 API，这里用 `Ui::input().scroll`
//! （滚轮 / 触摸增量）加 `Response::rect()`（几何测量）自己维护滚动位置，
//! 实现聊天窗口需要的：吸底跟随、回到底部、回到最新、
//! PageUp / PageDown / Home / End，以及悬停时的滚动条指示。

use cpui::{Key, Style, Ui};

/// 视口内边距，show() 里的 p() 与视口高度换算共用。
pub const PAD: f32 = 12.0;

/// 视口右侧给悬浮滚动条留的槽位。所有页面共用这一个常量，
/// 切页时正文右边界和滚动条位置不跳。
pub const GUTTER: f32 = 14.0;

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
    /// 滚动条拖拽中：按下时指针相对 thumb 顶部的偏移；`None` = 没在拖。
    drag: Option<f32>,
    /// 滚动条轨道点击排队的翻页（-1 向上 / +1 向下），下一帧生效。
    page_req: f32,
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
    /// 视口右侧额外留白：给悬浮滚动条留位置，正文不会被 thumb 压住。
    pub gutter: f32,
    /// 视口底色；`None` = 不画底（保留毛玻璃）。
    /// 高密度表单页传 [`crate::look::content_surface`]，壁纸不透进正文。
    pub bg: Option<cpui::Color>,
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
            gutter: GUTTER,
            bg: None,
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
            drag: None,
            page_req: 0.0,
        }
    }

    /// 滚动条 thumb 被按下：`grab` 是指针相对 thumb 顶部的偏移。
    /// 拖拽期间不再吸底，也不吃滚轮和翻页键。
    pub fn begin_drag(&mut self, grab: f32) {
        self.drag = Some(grab.max(0.0));
        self.jump = None;
        self.stick = false;
        self.page_req = 0.0;
    }

    /// 拖到 `pointer_y`：`track_top` 是轨道顶边，`travel` 是 thumb 可移动的距离。
    /// 位置连续、夹紧在两端；拖到底自动恢复吸底。
    pub fn drag_to(&mut self, pointer_y: f32, track_top: f32, travel: f32, max_y: f32) {
        let Some(grab) = self.drag else {
            return;
        };
        let t = if travel > 0.0 {
            ((pointer_y - track_top - grab) / travel).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.target = t * max_y.max(0.0);
        self.stick = self.target >= max_y - 1.0;
    }

    /// 同 [`drag_to`]，但 `pointer_y = None`（指针移出窗口）时**保持上一次位置**。
    ///
    /// 指针出窗口时坐标拿不到，早先用 `f32::MIN` 当占位值参与比例计算，
    /// 位置会直接夹到 0 —— 也就是拖出窗口就跳回顶部。这里直接不动。
    pub fn drag_to_opt(&mut self, pointer_y: Option<f32>, track_top: f32, travel: f32, max_y: f32) {
        if let Some(py) = pointer_y {
            self.drag_to(py, track_top, travel, max_y);
        }
    }

    /// 结束拖拽（松开按钮或指针离开窗口）。
    pub fn end_drag(&mut self) {
        self.drag = None;
    }

    /// 正在拖滚动条。
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 点击轨道空白处：按页滚动（-1 向上 / +1 向下），下一帧生效。
    pub fn page_by(&mut self, dir: f32) {
        self.page_req = dir.signum();
        self.jump = None;
        self.stick = false;
    }

    /// 回到底部（按钮点击），带缓动。
    pub fn jump_to_bottom(&mut self) {
        self.stick = true;
        self.jump = Some(1.0);
    }

    /// 回到顶部（日志 / 消息历史，带缓动）。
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
        // 轨道点击排队的翻页和翻页键合到一起处理。
        let mut page = std::mem::take(&mut self.page_req);
        let mut home = false;
        let mut end = false;
        if opts.keys && !self.dragging() {
            if ui.key_pressed(Key::PageDown) {
                page += 1.0;
            }
            if ui.key_pressed(Key::PageUp) {
                page -= 1.0;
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
            .container(Style { clip: true, ..base })
            .p(pad)
            .gap(opts.gap);
        if let Some(c) = opts.bg {
            viewport = viewport.bg(c);
        }
        if opts.gutter > 0.0 {
            // 右侧留出滚动条的槽位，正文最后一列不会被 thumb 盖住。
            viewport = viewport.pr(pad + opts.gutter);
        }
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

        if self.dragging() {
            // 拖拽中：target 由 drag_to 直接给，滚轮 / 翻页键 / 吸底都不掺和。
        } else if home {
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
        if self.dragging() {
            // 拖拽时不做缓动：thumb 要跟手，否则看起来像"拖不动"。
            self.y = self.target;
            self.last = Some(now);
            ui.request_repaint();
        } else if diff.abs() > SNAP {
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

#[cfg(test)]
mod tests {
    use super::ChatScroll;

    /// 轨道顶边 100、thumb 可移动 200、内容可滚 1000：比例一目了然。
    const TRACK_TOP: f32 = 100.0;
    const TRAVEL: f32 = 200.0;
    const MAX_Y: f32 = 1000.0;

    #[test]
    fn 拖到顶部和底部都夹紧() {
        let mut s = ChatScroll::new(true);
        s.begin_drag(0.0);
        s.drag_to(-500.0, TRACK_TOP, TRAVEL, MAX_Y);
        assert_eq!(s.target, 0.0, "越过顶边应该夹在 0");
        assert!(!s.stick);
        s.drag_to(9999.0, TRACK_TOP, TRAVEL, MAX_Y);
        assert_eq!(s.target, MAX_Y, "越过底边应该夹在 max_y");
        assert!(s.stick, "拖到底恢复吸底");
    }

    #[test]
    fn 指针离开窗口时保持原位() {
        let mut s = ChatScroll::new(true);
        s.begin_drag(0.0);
        s.drag_to(TRACK_TOP + TRAVEL / 2.0, TRACK_TOP, TRAVEL, MAX_Y);
        let before = s.target;
        assert!(before > 0.0 && before < MAX_Y);
        // 指针出窗口：不能拿占位值去算比例，否则会跳回顶部。
        s.drag_to_opt(None, TRACK_TOP, TRAVEL, MAX_Y);
        assert_eq!(s.target, before, "无指针时位置不变");
        assert!(s.dragging(), "按键还按着，拖拽不结束");
    }

    #[test]
    fn 轨道放不下时不会越界() {
        let mut s = ChatScroll::new(true);
        s.begin_drag(0.0);
        s.drag_to(500.0, TRACK_TOP, 0.0, MAX_Y);
        assert_eq!(s.target, 0.0, "travel = 0 时比例按 0 处理");
    }

    #[test]
    fn 松开就结束拖拽() {
        let mut s = ChatScroll::new(true);
        s.begin_drag(0.0);
        assert!(s.dragging());
        s.end_drag();
        assert!(!s.dragging());
        // 结束之后再给坐标不应该再动位置。
        s.drag_to(TRACK_TOP + TRAVEL, TRACK_TOP, TRAVEL, MAX_Y);
        assert_eq!(s.target, 0.0);
    }

    #[test]
    fn 没按下时拖拽坐标无效() {
        let mut s = ChatScroll::new(true);
        s.drag_to(TRACK_TOP + TRAVEL, TRACK_TOP, TRAVEL, MAX_Y);
        assert_eq!(s.target, 0.0, "没 begin_drag 就不该跟着走");
    }
}
