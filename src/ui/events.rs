//! 事件流页：原始事件列表。
use crate::*;

impl OpenQq {
    pub(crate) fn events_page(&mut self, ui: &mut Ui<'_>) {
        let mut animating = false;
        let (_r, info) = self.ev_scroll.show(ui, false, 0.0, |ui| {
            for (i, e) in self.events.iter().enumerate() {
                // 新事件从上方滑入（事件流最新在最上面）
                let t = appear_t(e.born, APPEAR_SEC);
                if t < 1.0 {
                    animating = true;
                }
                let dy = -(1.0 - ease_out(t)) * 14.0;
                let theme = ui.theme();
                let stripe = theme.background.mix(theme.foreground, 0.035);
                let bg = if i % 2 == 1 { stripe } else { theme.background };
                ui.row().w_fill().px(16).gap(12).bg(bg).offset(0.0, dy).children(|ui| {
                    ui.text(&e.time).text_sm().muted().w(80);
                    ui.text(&e.kind).text_sm().w(140);
                    ui.text(&e.detail).text_sm().truncate();
                });
            }
        });
        if animating {
            ui.request_repaint();
        }
        self.scroll_floats(ui, &info, false);
    }

}
