//! 和本体一致的视觉语言：同一套 cpui、同一套主题色、同样的动效曲线。
//!
//! 本体里的几个约定搬过来：顶栏「标题 + 版本徽标」、`rounded_md + bordered` 的卡片、
//! 说明文字一律 `text_sm().muted()`、主操作按钮 `primary()`、切页时内容从下方 14px
//! 上浮 0.26s（easeOutCubic）。安装器就贴着这套走，不做另一套设计。

use cpui::{Bitmap, Ui};
use std::time::Instant;

use crate::APP;

/// 切步动画时长，与本体 `APPEAR_SEC` 一致
pub const STEP_SEC: f32 = 0.26;
/// 上浮距离，与本体一致
pub const RISE: f32 = 14.0;

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// 从 `t0` 起算的入场进度（0~1），到 1 后不再变化
pub fn appear(t0: Instant) -> f32 {
    (t0.elapsed().as_secs_f32() / STEP_SEC).clamp(0.0, 1.0)
}

/// 应用图标：256×256 RGBA，与主程序标题栏同一个文件
pub fn app_icon() -> Bitmap {
    Bitmap::from_rgba(256, 256, include_bytes!("../../../assets/icon-256.rgba").as_slice())
        .expect("icon rgba")
}

/// 顶栏：图标 + 名称 + 版本徽标 + 右侧一句话说明
pub fn header<'a>(ui: &mut Ui<'a>, icon: &Bitmap, tagline: &str) {
    ui.row().w_fill().px(20).py(12).gap(10).children(|ui| {
        ui.image(icon).size(26, 26);
        ui.text(APP).font_semibold();
        ui.text(format!("v{}", crate::VERSION)).text_sm().muted();
        ui.spacer();
        ui.text(tagline).text_sm().muted();
    });
    ui.separator();
}

/// 卡片：抬升底色 + 细边框 + 圆角，内容自己排
pub fn card<'a>(ui: &mut Ui<'a>, f: impl FnOnce(&mut Ui<'a>)) {
    let surface = ui.theme().surface;
    ui.column()
        .w_fill()
        .p(14)
        .gap(10)
        .rounded_md()
        .bordered()
        .bg(surface)
        .children(f);
}

/// 说明文字
pub fn caption<'a>(ui: &mut Ui<'a>, text: &str) {
    ui.text(text).text_sm().muted();
}

/// 操作按钮行：右对齐，回车/空格也能触发
pub fn actions<'a>(ui: &mut Ui<'a>, f: impl FnOnce(&mut Ui<'a>)) {
    ui.row().w_fill().justify_end().gap(8).children(f);
}
