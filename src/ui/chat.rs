//! 消息页：气泡列表、悬浮滚动条、回到底部 / 回到最新。
use crate::*;

impl OpenQq {
    /// 悬浮滚动条指示 + 回到底部 / 回到最新按钮。`to_bottom` 表示最新消息在底部。
    pub(crate) fn scroll_floats(&mut self, ui: &mut Ui<'_>, info: &ScrollInfo, to_bottom: bool) {
        // 滚动条指示：悬停在视口上时淡入
        let slot = if to_bottom { 0 } else { 1 };
        self.scroll_thumb(ui, info, scroll::PAD, slot);
        // 回到底部 / 回到最新：出现时从下方 8px 滑入
        let need_jump = if to_bottom { !info.at_bottom } else { !info.at_top };
        if !need_jump {
            self.jump_since = None;
            return;
        }
        let since = *self.jump_since.get_or_insert_with(std::time::Instant::now);
        let t = appear_t(since, APPEAR_SEC);
        if t < 1.0 {
            ui.request_repaint();
        }
        let label = if to_bottom { "回到底部 ↓" } else { "回到最新 ↑" };
        let bx = info.view.0 + info.view.2 - 150.0;
        let by = info.view.1 + info.view.3 - 64.0 + (1.0 - ease_out(t)) * 8.0;
        let mut clicked = false;
        ui.overlay(Place::At(bx, by)).children(|ui| {
            if ui.button(label).primary().clicked() {
                clicked = true;
            }
        });
        if clicked {
            self.jump_since = None;
            if to_bottom {
                self.msg_scroll.jump_to_bottom();
            } else {
                self.ev_scroll.jump_to_top();
            }
        }
    }

    /// 自绘滚动区的悬浮滚动条指示（`pad` 与对应滚动区的内边距一致）。
    /// `slot` 区分同页的多个滚动区，用于记录淡入起始帧。
    pub(crate) fn scroll_thumb(&mut self, ui: &mut Ui<'_>, info: &ScrollInfo, pad: f32, slot: usize) {
        let on = info.max_y > 0.5 && info.hover;
        if !on {
            self.thumb_since[slot] = None;
            return;
        }
        let since = *self.thumb_since[slot].get_or_insert_with(std::time::Instant::now);
        let t = appear_t(since, APPEAR_SEC);
        if t < 1.0 {
            ui.request_repaint();
        }
        let track = (info.view.3 - 2.0 * pad).max(1.0);
        let view_h = (info.view.3 - 2.0 * pad).max(0.0);
        let thumb_h = (track * view_h / info.content_h).max(24.0).min(track);
        let top = (track - thumb_h) * (info.y / info.max_y).clamp(0.0, 1.0);
        // 淡入 + 由细到正常宽度，悬停时"长出来"
        let e = ease_out(t);
        let theme = ui.theme();
        ui.overlay(Place::At(info.view.0 + info.view.2 - 6.0 - (1.0 - e) * 2.0, info.view.1 + pad + top))
            .w(4.0)
            .h(thumb_h * (0.7 + 0.3 * e))
            .bg(theme.foreground.alpha(0.35 * e))
            .rounded_full()
            .children(|_| {});
    }

    pub(crate) fn messages_page(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        // 和设置 / 插件卡片用同一套半透明面色；自己的消息只叠一点主题色，不再用不透明底色。
        let mine_bg = theme.surface.mix(theme.accent, 0.12);
        let auto = self.auto_scroll;
        // 拖文件进窗口 = 直接发图（只认图片，发到当前会话）
        let dropped: Vec<std::path::PathBuf> = ui.dropped_files().to_vec();
        if !dropped.is_empty() {
            for p in dropped {
                let path = p.to_string_lossy().to_string();
                if !looks_like_image(&path) {
                    continue;
                }
                if let Some((mtype, id)) = self.effective_target() {
                    let ok = self.enqueue_segs(mtype, id, &vec![Segment::Image(path.clone())]);
                    self.push_msg(Msg {
                        from: "我".into(),
                        time: "现在".into(),
                        text: if ok {
                            "[图片]".to_string()
                        } else {
                            "[图片]  （未发送：尚未连接）".to_string()
                        },
                        images: vec![path],
                        mine: true,
                        sess: Some((mtype, id)),
                        born: std::time::Instant::now(),
                    });
                }
            }
        }
        // 只显示当前会话的消息；系统消息（sess=None）始终显示
        let eff = self.effective_target();
        // 本帧要显示的图片先解码进缓存（同一路径只解码一次，之后每帧只取引用）
        let need: Vec<String> = self
            .messages
            .iter()
            .filter(|m| m.sess.is_none() || m.sess == eff)
            .flat_map(|m| m.images.iter().cloned())
            .collect();
        for p in need {
            if !self.img_cache.contains_key(&p) {
                let bmp = load_bitmap(&local_img_path(&p));
                self.img_cache.insert(p, bmp);
            }
        }
        let mut animating = false;
        let has_real = self.messages.iter().any(|m| m.sess.is_some());
        let (_r, info) = self.msg_scroll.show(ui, auto, 10.0, |ui| {
            for m in self.messages.iter().filter(|m| {
                let visible = m.sess.is_none() || m.sess == eff;
                let startup_tip = m.from == "系统"
                    && m.text.starts_with("RustQQ 消息区已就绪");
                visible && !(has_real && startup_tip)
            }) {
                // 新消息滑入：从下方 14px 上浮到位，时长固定 0.26s（约 16 级）
                let t = appear_t(m.born, APPEAR_SEC);
                if t < 1.0 {
                    animating = true;
                }
                let dy = (1.0 - ease_out(t)) * 14.0;
                let bg = if m.mine { mine_bg } else { theme.surface };
                let border = if m.mine {
                    theme.border.mix(theme.accent, 0.35)
                } else {
                    theme.border
                };
                let mut card = ui
                    .container(
                        card_style(theme)
                            .p(10)
                            .gap(4)
                            .bg(bg)
                            .border(1, border)
                            .offset(0.0, dy)
                            .opacity(0.55 + 0.45 * ease_out(t)),
                    );
                if m.mine {
                    card = card.w(420);
                }
                card.children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text(&m.from).text_sm().font_bold();
                        ui.text(&m.time).text_sm().muted();
                    });
                    ui.text(&m.text);
                    // 图片：最大宽 260，超出等比缩小；读不了画一行占位
                    for p in &m.images {
                        match self.img_cache.get(p).and_then(|o| o.as_ref()) {
                            Some(b) => {
                                let (w, h) = b.size();
                                let s = (260.0_f32 / w as f32).min(1.0);
                                let tw = (w as f32 * s).max(1.0) as i32;
                                let th = (h as f32 * s).max(1.0) as i32;
                                ui.image(b).size(tw, th);
                            }
                            None => {
                                // OneBot 通道给的是 URL，本地缓存的才画得出来
                                let hint = if p.starts_with("http") {
                                    "［图片·远程地址］"
                                } else {
                                    "［图片读取失败］"
                                };
                                ui.text(hint).text_sm().muted();
                            }
                        }
                    }
                });
            }
        });
        if animating {
            ui.request_repaint();
        }
        self.scroll_floats(ui, &info, true);
    }

}
