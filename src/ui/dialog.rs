//! 插件设置弹窗：模态、拖动、群作用域、表单与命令区。
use crate::*;

impl OpenQq {
    /// 插件设置弹窗：应用内模态（带遮罩、淡入上浮），
    /// 拖标题栏可以挪位置，拖右下把手可以调宽，✕ / Esc / 点遮罩都能关。
    pub(crate) fn plugin_settings_dialog(&mut self, ui: &mut Ui<'_>) {
        const KEY: &str = "plugin-settings";
        // 打开状态交给 cpui 的 dialog 状态机：关掉后它自己淡出，不用我们管动画
        if self.pwin_open {
            ui.open_dialog(KEY);
        }
        let (win_w, win_h) = ui.window_size();
        let down = ui.input().down;
        let pressed = ui.input().pressed;
        let ptr = ui.input().pointer;
        // 松手就结束拖动 / 拉伸
        if !down {
            self.pwin_drag = None;
            self.pwin_resize = None;
        }
        // 尺寸和位置收在窗口内，别拖到看不见
        let max_w = (win_w - 36.0).max(560.0);
        self.pwin_w = self.pwin_w.clamp(560.0, max_w);
        let mx = ((win_w - self.pwin_w) * 0.5 - 8.0).max(0.0);
        let my = (win_h * 0.5 - 120.0).max(0.0);
        self.pwin_pan.0 = self.pwin_pan.0.clamp(-mx, mx);
        self.pwin_pan.1 = self.pwin_pan.1.clamp(-my, my);

        let sel = self.plugin_sel.filter(|i| *i < self.host.plugins.len());
        let theme = ui.theme();
        let (w, pan) = (self.pwin_w, self.pwin_pan);
        let mut close = false;
        let mut pick: Option<usize> = None;
        let mut toggle: Option<usize> = None;
        let mut scope_save = false;
        let mut cfg_dirty = false;
        let mut cmd_dirty = false;
        let mut clear_group = false;
        let mut export = false;
        let mut import = false;
        let mut reset = false;
        // text_input 要 &mut，先在局部改，闭包出来再写回，避免和 host 抢 self
        let mut search = self.pwin_search.clone();
        // 当前插件的命令编辑态（换插件时重建）
        if let Some(i) = self.plugin_sel.filter(|i| *i < self.host.plugins.len()) {
            // 先切到当前群视角，表单和命令才有正确的生效值
            self.host.plugins[i].cfg_mut().set_group(self.pwin_group);
            self.load_cmds(i);
        }

        let shown = ui
            .dialog(KEY)
            .w(w)
            .pan(pan.0, pan.1)
            .children(|ui| {
                // ---- 标题行：兼作拖动区 ----
                let (_, hdr) = ui.row().w_fill().gap(8).children_with_response(|ui| {
                    ui.text("插件设置").text_sm().muted();
                    ui.text("·").text_sm().muted();
                    match sel {
                        Some(i) => {
                            ui.badge(self.host.plugins[i].mark());
                            ui.text(self.host.plugins[i].name())
                                .font_bold()
                                .text_size(theme.font_size_heading);
                            ui.text(format!("v{}", self.host.plugins[i].version()))
                                .text_sm()
                                .muted();
                            ui.spacer();
                            let on = self.host.plugins[i].enabled();
                            ui.badge(if on { "已启用" } else { "已停用" });
                        }
                        None => {
                            ui.text("选一个插件").font_bold();
                            ui.spacer();
                        }
                    }
                    if ui.button("✕").ghost().clicked() {
                        close = true;
                    }
                });
                if hdr.hovered() {
                    ui.set_cursor(cpui::CursorIcon::Grab);
                }
                if pressed && hdr.hovered() {
                    if let Some(p) = ptr {
                        self.pwin_drag = Some((p, self.pwin_pan));
                    }
                }
                if let (Some((p0, pan0)), Some(p)) = (self.pwin_drag, ptr) {
                    self.pwin_pan = (pan0.0 + p.0 - p0.0, pan0.1 + p.1 - p0.1);
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                    ui.request_repaint();
                }

                ui.separator();
                // ---- 两栏：左插件目录 / 右具体设置 ----
                // 给两栏一个确定高度：右栏参数多时要能滚，靠内容撑高会把弹窗顶出屏幕
                let body_h = (win_h - 280.0).clamp(240.0, 540.0);
                ui.row().w_fill().gap(16).children(|ui| {
                    ui.column().w(178).h(body_h).gap(6).children(|ui| {
                        ui.text_input(&mut search).placeholder("搜索插件").w_fill();
                        ui.scroll().fill().gap(1).children(|ui| {
                            let q = search.trim().to_lowercase();
                            let mut hit = 0;
                            for (k, p) in self.host.plugins.iter().enumerate() {
                                if !q.is_empty() {
                                    let hay = format!("{} {} {}", p.id(), p.name(), p.desc())
                                        .to_lowercase();
                                    if !hay.contains(&q) {
                                        continue;
                                    }
                                }
                                hit += 1;
                                let cur = sel == Some(k);
                                let (_, r) = ui
                                    .row()
                                    .w_fill()
                                    .h(30)
                                    .px(8)
                                    .rounded_md()
                                    .when(cur, |c| c.bg(theme.accent.alpha(0.14)))
                                    .hover(|c| c.bg(theme.accent.alpha(0.07)))
                                    .children_with_response(|ui| {
                                        ui.text(p.name()).text_sm();
                                        ui.spacer();
                                        let on = p.enabled();
                                        ui.text(if on { "●" } else { "○" })
                                            .text_sm()
                                            .text_color(if on {
                                                theme.success
                                            } else {
                                                theme.muted_foreground
                                            });
                                    });
                                if r.clicked() {
                                    pick = Some(k);
                                }
                            }
                            if hit == 0 {
                                ui.row().w_fill().px(8).children(|ui| {
                                    ui.text("没有匹配的插件").text_sm().muted();
                                });
                            }
                        });
                    });
                    ui.column().w_fill().h(body_h).gap(10).children(|ui| {
                        let Some(i) = sel else {
                            ui.text("从左边挑一个插件，右边就是它的设置。")
                                .text_sm()
                                .muted();
                            return;
                        };
                        // 右栏内容会很长（一个插件好几组参数），整栏可滚动
                        ui.scroll().fill().gap(10).children(|ui| {
                            ui.text(self.host.plugins[i].desc()).text_sm().muted();
                            // 按群配置：切到某个群，下面的参数就只改这个群
                            ui.row().w_fill().gap(8).children(|ui| {
                                ui.text("配置作用于").text_sm().muted();
                                let mut opts: Vec<(String, String)> =
                                    vec![("0".into(), "全局（所有群）".into())];
                                for (mt, id) in &self.sessions {
                                    if *mt != "group" {
                                        continue;
                                    }
                                    let v = id.to_string();
                                    if opts.iter().any(|(x, _)| *x == v) {
                                        continue;
                                    }
                                    let label = self
                                        .names
                                        .get(&("group", *id))
                                        .cloned()
                                        .unwrap_or_else(|| format!("群 {id}"));
                                    opts.push((v, label));
                                }
                                for g in self.host.plugins[i].cfg().overridden_groups() {
                                    let v = g.to_string();
                                    if opts.iter().any(|(x, _)| *x == v) {
                                        continue;
                                    }
                                    opts.push((v, format!("群 {g}")));
                                }
                                let mut cur = self.pwin_group.to_string();
                                if ui.select(&mut cur, &opts).w(190).changed() {
                                    self.pwin_group = cur.parse().unwrap_or(0);
                                    // 换视角要重读这个群的命令覆盖
                                    self.pwin_cmds_for = None;
                                    self.status = if self.pwin_group == 0 {
                                        "现在改的是全局配置".to_string()
                                    } else {
                                        format!("现在改的是群 {} 的配置", self.pwin_group)
                                    };
                                }
                                if self.pwin_group != 0 {
                                    if ui.button("清除本群覆盖").ghost().clicked() {
                                        clear_group = true;
                                    }
                                }
                            });
                            ui.separator();
                            let mut on = self.host.plugins[i].enabled();
                            if ui.switch(&mut on, "启用这个插件").changed() {
                                toggle = Some(i);
                            }
                            ui.separator();
                            // 作用域默认收成一行：插件参数才是常调的东西
                            ui.row().w_fill().gap(8).children(|ui| {
                                ui.text("作用域").font_bold().text_sm();
                                ui.spacer();
                                let n = self
                                    .scope_text
                                    .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
                                    .filter(|t| !t.trim().is_empty())
                                    .count();
                                ui.text(if n == 0 {
                                    "全部群启用".to_string()
                                } else {
                                    format!("{n} 个群停用")
                                })
                                .text_sm()
                                .muted();
                                if ui
                                    .button(if self.pwin_scope_open { "收起" } else { "设置" })
                                    .ghost()
                                    .clicked()
                                {
                                    self.pwin_scope_open = !self.pwin_scope_open;
                                }
                            });
                            if self.pwin_scope_open {
                                ui.text("停用的群号，逗号分隔；留空表示所有群都启用。")
                                    .text_sm()
                                    .muted();
                                ui.row().w_fill().gap(8).children(|ui| {
                                    ui.text_input(&mut self.scope_text).placeholder("例如 20002,20003");
                                    if ui.button("保存").primary().clicked() {
                                        scope_save = true;
                                    }
                                });
                            }
                            ui.separator();
                            let ptitle = if self.pwin_group == 0 {
                                "插件参数".to_string()
                            } else {
                                format!("插件参数 · 群 {}", self.pwin_group)
                            };
                            ui.text(ptitle).font_bold().text_sm();
                            // schema 驱动的通用表单：字段声明在插件里，这里只管画
                            let p = &mut self.host.plugins[i];
                            let fields = p.fields();
                            if fields.is_empty() {
                                ui.text("这个插件没有可调参数。").text_sm().muted();
                            }
                            {
                                let cfg: &mut Cfg = p.cfg_mut();
                                if form(ui, cfg, fields) {
                                    cfg_dirty = true;
                                }
                            }
                            p.extra_ui(ui);
                            // 命令级设置：逐条开关 / 冷却覆盖 / 自定义别名
                            if cmd_section(ui, &mut self.pwin_cmds) {
                                cmd_dirty = true;
                            }
                        });
                    });
                });

                ui.separator();
                // ---- 底栏：统计 + 关窗 + 右下拉伸把手 ----
                ui.row().w_fill().gap(8).children(|ui| {
                    let total = self.host.plugins.len();
                    let live = self.host.plugins.iter().filter(|p| p.enabled()).count();
                    ui.text(format!("{total} 个插件 · {live} 个启用中"))
                        .text_sm()
                        .muted();
                    ui.spacer();
                    if sel.is_some() {
                        if ui.button("导出").ghost().clicked() {
                            export = true;
                        }
                        if ui.button("导入").ghost().clicked() {
                            import = true;
                        }
                        if self.pwin_confirm_reset {
                            if ui.button("确认重置").primary().clicked() {
                                reset = true;
                                self.pwin_confirm_reset = false;
                            }
                        } else if ui.button("重置").ghost().clicked() {
                            self.pwin_confirm_reset = true;
                            self.status = "再点一次「确认重置」清空这个插件的配置".into();
                        }
                    }
                    // 右下角把手：三道斜线，鼠标悬停时底下浮一层淡蓝，22×22 都能抓
                    let (_, grip) = ui
                        .row()
                        .p(1)
                        .rounded_sm()
                        .hover(|c| c.bg(theme.accent.alpha(0.12)))
                        .children_with_response(|ui| {
                            ui.canvas(22.0, 22.0).paint(|p| {
                                let (gw, gh) = p.size();
                                let c = p.theme().muted_foreground.alpha(0.55);
                                for k in 0..3 {
                                    let o = 4.0 + k as f32 * 4.0;
                                    p.line((gw - o, gh - 3.0), (gw - 3.0, gh - o), 1.4, c);
                                }
                            });
                        });
                    if grip.hovered() {
                        ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                    }
                    if pressed && grip.hovered() {
                        if let Some(p) = ptr {
                            self.pwin_resize = Some((p, self.pwin_w));
                        }
                    }
                    if let (Some((p0, w0)), Some(p)) = (self.pwin_resize, ptr) {
                        self.pwin_w = (w0 + (p.0 - p0.0)).clamp(560.0, max_w);
                        ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                        ui.request_repaint();
                    }
                    if ui.button("关闭").clicked() {
                        close = true;
                    }
                });
            });

        // ---- 动作执行（出了闭包再动 self，避开借用冲突）----
        if shown.is_none() {
            // Esc / 点遮罩 / ✕ 都会让 dialog 关掉，这里同步我们自己的开关
            self.pwin_open = false;
            self.pwin_search.clear();
            self.pwin_confirm_reset = false;
        }
        if let Some(k) = pick {
            self.plugin_sel = Some(k);
            self.pwin_scope_open = false;
            self.pwin_confirm_reset = false;
            self.load_scope(k);
            self.pwin_open = true;
        }
        if let Some(i) = toggle {
            let on = self.host.plugins[i].enabled();
            self.host.plugins[i].set_enabled(!on);
            // 启用状态要落盘，否则重启又全开
            self.host.mark_dirty();
            self.host.save_if_dirty();
            self.status = format!(
                "{}已{}",
                self.host.plugins[i].name(),
                if on { "停用" } else { "启用" }
            );
        }
        if scope_save {
            if let Some(i) = self.plugin_sel.filter(|i| *i < self.host.plugins.len()) {
                let groups: Vec<i64> = self
                    .scope_text
                    .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
                    .filter_map(|t| t.trim().parse().ok())
                    .collect();
                let id = self.host.plugins[i].id().to_string();
                self.host.off_groups.insert(id, groups);
                self.host.mark_dirty();
                self.status = "插件作用域已保存".into();
            }
        }
        if cfg_dirty {
            self.host.mark_cfg_dirty();
            self.status = "插件参数已保存".into();
        }
        if cmd_dirty {
            if let Some(i) = sel {
                self.push_cmds(i);
                self.host.mark_cfg_dirty();
                self.status = "命令设置已保存".into();
            }
        }
        if clear_group {
            if let Some(i) = sel {
                let g = self.pwin_group;
                self.host.plugins[i].cfg_mut().clear_group(g);
                self.host.mark_cfg_dirty();
                self.pwin_cmds_for = None;
                self.status = format!("群 {g} 的覆盖已清除，改回用全局配置");
            }
        }
        if export {
            if let Some(i) = sel {
                let v = self.host.plugins[i].save();
                let text = serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                let n = text.chars().count();
                let name = self.host.plugins[i].name().to_string();
                ui.copy_text(&text);
                self.status = format!("{name}的配置已复制到剪贴板（{n} 字符）");
            }
        }
        if import {
            if let Some(i) = sel {
                let name = self.host.plugins[i].name().to_string();
                let parsed = ui
                    .paste_text()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
                match parsed {
                    Some(v) if v.is_object() => {
                        self.host.plugins[i].load(&v);
                        let fields = self.host.plugins[i].fields();
                        self.host.plugins[i].cfg_mut().ensure(fields);
                        self.host.mark_cfg_dirty();
                        self.pwin_cmds_for = None;
                        self.status = format!("已导入{name}的配置");
                    }
                    _ => self.status = "剪贴板里没有配置 JSON".into(),
                }
            }
        }
        if reset {
            if let Some(i) = sel {
                let name = self.host.plugins[i].name().to_string();
                self.host.plugins[i].reset();
                self.host.mark_cfg_dirty();
                self.pwin_cmds_for = None;
                self.status = format!("{name}已恢复默认");
            }
        }
        if close {
            self.pwin_open = false;
            self.pwin_search.clear();
            self.pwin_confirm_reset = false;
            ui.close_dialog(KEY);
        }
        // 搜索词写回
        self.pwin_search = search;
    }

}
