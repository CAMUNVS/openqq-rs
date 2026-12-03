//! 人格页：提示词编辑与预览。
use crate::*;

impl OpenQq {
    pub(crate) fn persona_page(&mut self, ui: &mut Ui<'_>) {
        // ---- 滚轮路由（按上一帧测量）：指针在提示词输入框上时先滚输入框，
        //      到顶 / 到底后余量继续滚动整页（滚动衔接） ----
        let raw = ui.input().scroll;
        let (inner_wheel, page_wheel) = match &self.prompt_info {
            Some(info) if info.hover => {
                let room_down = (info.max_y - info.y).max(0.0);
                let room_up = info.y.max(0.0);
                let consumed = if raw > 0.0 { raw.min(room_down) } else { raw.max(-room_up) };
                (consumed, raw - consumed)
            }
            _ => (raw, raw),
        };

        // ---- 动作收集（在滚动区外执行，避免借用冲突） ----
        let mut pick: Option<String> = None;
        let mut add_clicked = false;
        let mut del_clicked = false;
        let mut save_preset = false;
        let mut cancel_add = false;
        let mut save_config = false;
        let mut wake_changed = false;
        let mut prompt_info_new: Option<ScrollInfo> = None;
        // 预设名列表（只克隆名字，避免每帧克隆整段提示词）
        let preset_names: Vec<String> = self.custom_presets.iter().map(|(n, _)| n.clone()).collect();

        let (_r, page_info) = self.persona_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: Some(page_wheel),
                keys: false,
                auto: false,
                gap: 14.0,
                pad: 16.0,
                align_end: false,
                height: None,
            },
            |ui| {
                // 预装人格选择
                ui.card().w_fill().p(14).gap(10).children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::User);
                        ui.text("预装人格").font_bold();
                        ui.spacer();
                        ui.badge(format!("当前：{}", self.persona_name));
                    });
                    ui.text("点击切换预设，切换后可在下方微调；也可以把当前提示词存为新的预设。").text_sm().muted();
                    ui.row().w_fill().gap(8).children(|ui| {
                        let mut b = ui.button("大肥鱼");
                        if self.persona_name == "大肥鱼" {
                            b = b.primary();
                        }
                        if b.clicked() {
                            pick = Some("大肥鱼".into());
                        }
                        for name in &preset_names {
                            let mut b = ui.button(name.as_str());
                            if self.persona_name == *name {
                                b = b.primary();
                            }
                            if b.clicked() {
                                pick = Some(name.clone());
                            }
                        }
                        if ui.button("＋ 添加预设").clicked() {
                            add_clicked = true;
                        }
                    });
                    // 删除当前选中的自定义预设（内置的大肥鱼不可删）
                    if self.custom_presets.iter().any(|(n, _)| *n == self.persona_name)
                        && ui.button("删除该预设").clicked()
                    {
                        del_clicked = true;
                    }
                    // 添加预设：展开 / 收起过渡（高度按进度卷出，内容轻微跟进）
                    self.preset_anim.to(if self.show_add_preset { 1.0 } else { 0.0 });
                    let (e, more) = self.preset_anim.step();
                    if more {
                        ui.request_repaint();
                    }
                    if e > 0.001 {
                        ui.container(Style {
                            clip: true,
                            ..Style::column().w_fill().h(PRESET_FORM_H * e)
                        })
                        .children(|ui| {
                            ui.column()
                                .w_fill()
                                .gap(8)
                                .offset(0.0, -(1.0 - e) * 16.0)
                                .children(|ui| {
                                    ui.text("名称").text_sm().muted();
                                    ui.text_input(&mut self.new_preset_name).placeholder("预设名称");
                                    ui.text("提示词").text_sm().muted();
                                    ui.textarea(&mut self.new_preset_prompt)
                                        .multiline(6)
                                        .placeholder("这个预设的人格提示词…");
                                    ui.row().gap(8).children(|ui| {
                                        if ui.button("保存预设").primary().clicked() {
                                            save_preset = true;
                                        }
                                        if ui.button("取消").clicked() {
                                            cancel_add = true;
                                        }
                                    });
                                });
                        });
                    }
                });
                // 人格提示词编辑（切换预设时卡片轻微入场，形成切换过渡）
                self.prompt_anim.to(1.0);
                let (pe, more_prompt) = self.prompt_anim.step();
                if more_prompt {
                    ui.request_repaint();
                }
                ui.card()
                    .w_fill()
                    .p(14)
                    .gap(8)
                    .offset(0.0, (1.0 - pe) * 10.0)
                    .children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::Edit);
                        ui.text("人格提示词").font_bold();
                    });
                    ui.text("将作为系统提示词发送给大模型，决定 AI 的人设与说话方式。").text_sm().muted();
                    // 输入框独立滚动区：行数按视口宽度折算换行行数，
                    // 贴近实际内容高度，滚到底就是文本末尾，随后衔接整页滚动
                    let units_per_line = self
                        .prompt_info
                        .as_ref()
                        .map(|i| ((i.view.2 - 16.0) / 8.2).max(16.0))
                        .unwrap_or(92.0);
                    let rows = self
                        .persona_prompt
                        .split('\n')
                        .map(|l| {
                            let units: f32 = l
                                .chars()
                                .map(|c| if (c as u32) >= 0x2E80 { 2.0 } else { 1.0 })
                                .sum();
                            ((units / units_per_line).ceil() as u32).max(1)
                        })
                        .sum::<u32>()
                        .max(8)
                        + 1;
                    let (_r, info) = self.prompt_scroll.show_with(
                        ui,
                        ScrollOpts {
                            wheel: Some(inner_wheel),
                            keys: false,
                            auto: false,
                            gap: 0.0,
                            pad: 0.0,
                            align_end: false,
                            height: Some(300.0),
                        },
                        |ui| {
                            ui.textarea(&mut self.persona_prompt)
                                .multiline(rows)
                                .placeholder("在这里填写人格提示词…");
                        },
                    );
                    prompt_info_new = Some(info);
                });
                // 大模型 API 接入
                ui.card().w_fill().p(14).gap(8).children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::Cloud);
                        ui.text("大模型 API").font_bold();
                        ui.badge("接入入口");
                    });
                    ui.text("填入 API Key 即可接入大模型，AI 回复会使用上方的人格提示词。").text_sm().muted();
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("接口地址").text_sm().muted();
                        ui.text_input(&mut self.llm_base).placeholder("https://api.openai.com/v1");
                    });
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("API Key").text_sm().muted();
                        if ui
                            .button(if self.show_key { "隐藏 Key" } else { "显示 Key" })
                            .clicked()
                        {
                            self.show_key = !self.show_key;
                        }
                        if self.show_key {
                            ui.text_input(&mut self.llm_key).placeholder("sk-…");
                        } else {
                            ui.text(mask_key(&self.llm_key)).text_sm().muted();
                        }
                    });
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("模型名").text_sm().muted();
                        ui.text_input(&mut self.llm_model).placeholder("gpt-4o-mini");
                    });
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("群聊什么时候回").text_sm().muted();
                        let label = format!(
                            "喊「{}」也算叫我（关掉则只有 @ 机器人才回）",
                            self.persona_name
                        );
                        if ui.switch(&mut self.llm_wake_name, label.as_str()).changed() {
                            wake_changed = true;
                        }
                    });
                    if !self.llm_state.is_empty() {
                        ui.text(format!("最近状态：{}", self.llm_state))
                            .text_sm()
                            .muted();
                    }
                    if ui.button("保存配置").primary().clicked() {
                        save_config = true;
                    }
                });
            },
        );

        // ---- 自绘滚动条指示（悬停时淡入） ----
        self.scroll_thumb(ui, &page_info, 16.0, 0);
        if let Some(info) = &prompt_info_new {
            self.scroll_thumb(ui, info, 0.0, 2);
        }

        // ---- 动作执行 ----
        if add_clicked {
            self.show_add_preset = !self.show_add_preset;
        }
        if del_clicked {
            self.custom_presets.retain(|(n, _)| *n != self.persona_name);
            self.persona_name = "大肥鱼".into();
            self.persona_prompt = PRESET_DAFEIYU.into();
            self.status = match save_settings(self) {
                Ok(()) => "预设已删除".into(),
                Err(e) => format!("保存失败: {e}"),
            };
        }
        if save_preset {
            let name = self.new_preset_name.trim().to_string();
            if !name.is_empty() {
                let prompt = self.new_preset_prompt.clone();
                self.custom_presets.push((name.clone(), prompt.clone()));
                self.persona_name = name;
                self.persona_prompt = prompt;
                self.new_preset_name.clear();
                self.new_preset_prompt.clear();
                self.show_add_preset = false;
                self.status = match save_settings(self) {
                    Ok(()) => "预设已保存并选中".into(),
                    Err(e) => format!("保存失败: {e}"),
                };
            }
        }
        if cancel_add {
            self.show_add_preset = false;
        }
        if save_config {
            self.status = match save_settings(self) {
                Ok(()) => "人格与大模型配置已保存".into(),
                Err(e) => format!("保存失败: {e}"),
            };
        }
        // 唤醒开关改了就立刻存，不用再点保存
        if wake_changed {
            self.status = match save_settings(self) {
                Ok(()) => "群聊唤醒方式已保存".into(),
                Err(e) => format!("保存失败: {e}"),
            };
        }
        if let Some(name) = pick {
            self.persona_name = name.clone();
            if name == "大肥鱼" {
                self.persona_prompt = PRESET_DAFEIYU.into();
            } else if let Some((_, p)) = self.custom_presets.iter().find(|(n, _)| *n == name) {
                self.persona_prompt = p.clone();
            }
            // 提示词整体换掉：卡片重新入场，切换不至于是"啪"地一跳
            self.prompt_anim.replay();
        }
        self.prompt_info = prompt_info_new;
    }

}
