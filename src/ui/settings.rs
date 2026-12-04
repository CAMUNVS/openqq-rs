//! 设置页：OneBot 地址、桥接目录、插件权限、其他开关。
use crate::*;

impl OpenQq {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui<'_>) {
        // 自动检测在后台线程跑（要起 reg.exe，别卡 UI），结果到这一帧收
        if let Some(rx) = self.qq_detect.take() {
            match rx.try_recv() {
                Ok(Some(dir)) => {
                    self.qq_root = dir.display().to_string();
                    self.status = format!("已找到 QQ：{}", self.qq_root);
                }
                Ok(None) => {
                    self.status =
                        "没找到 QQ 安装目录，请手动填写（一般是 …\\Tencent\\QQNT）".into();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.qq_detect = Some(rx),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let mut save_whitelist = false;
        let mut login_qzone = false;
        // 与人格 / 外观页同一套缓动滚动
        let (_, page_info) = self.settings_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: false,
                auto: false,
                gap: 14.0,
                pad: 16.0,
                align_end: false,
                height: None,
            },
            |ui| {
            ui.heading("OneBot 连接");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("正向 WebSocket 地址").text_sm().muted();
                ui.text_input(&mut self.ws_url).placeholder("ws://127.0.0.1:8080");
            });
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("access_token（留空则不鉴权）").text_sm().muted();
                ui.text_input(&mut self.ws_token).placeholder("可选");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("连接").primary().clicked() {
                    let (rx, tx) = ws::start(self.ws_url.clone(), self.ws_token.clone(), ui.waker());
                    self.rx = Some(rx);
                    self.cmd_tx = Some(tx);
                }
                if ui.button("断开").clicked() {
                    if let Some(tx) = self.cmd_tx.take() {
                        let _ = tx.send(WsCmd::Disconnect);
                    }
                    self.rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("QQ 桥接（直接挂接 QQ NT）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("QQ 安装目录").text_sm().muted();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut self.qq_root)
                        .w_fill()
                        .placeholder(r"C:\Program Files\Tencent\QQNT");
                    let detecting = self.qq_detect.is_some();
                    if ui
                        .button(if detecting { "查找中…" } else { "自动检测" })
                        .clicked()
                        && !detecting
                    {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let waker = ui.waker();
                        std::thread::spawn(move || {
                            let found = util::detect_qq_root();
                            let _ = tx.send(found);
                            waker.wake();
                        });
                        self.qq_detect = Some(rx);
                        self.status = "正在查找 QQ 安装目录…".into();
                    }
                });
            });
            ui.text("启动前请先完全退出 QQ，由本程序拉起并挂接。").text_sm().muted();
            ui.row().gap(8).children(|ui| {
                if ui.button("挂接 QQ").primary().clicked() {
                    // 旧桥接先停掉：否则反复点会不断起注入器子进程
                    if let Some(old) = self.bridge_tx.take() {
                        let _ = old.send(BridgeCmd::Shutdown);
                    }
                    // 注入器资源按运行期路径找（exe 旁 native/ 等），不烧编译期源码路径
                    match util::native_paths() {
                        Ok((launch, bootstrap, payload)) => {
                            let (rx, tx) = bridge::start(
                                self.qq_root.clone(),
                                launch,
                                bootstrap,
                                payload,
                                ui.waker(),
                            );
                            self.bridge_rx = Some(rx);
                            self.bridge_tx = Some(tx);
                        }
                        Err(e) => self.status = e,
                    }
                }
                if ui.button("停止桥接").clicked() {
                    if let Some(tx) = self.bridge_tx.take() {
                        let _ = tx.send(BridgeCmd::Shutdown);
                    }
                    self.bridge_rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("插件权限");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("管理员 QQ 号（逗号分隔；本机账号始终是管理员）").text_sm().muted();
                ui.text_input(&mut self.admins_text).placeholder("例如 123456789");
            });
            ui.text("只有管理员能用群管等管理命令；每群开关在「插件」页的插件设置里。")
                .text_sm()
                .muted();
            ui.separator();
            ui.heading("测试发送白名单");
            ui.checkbox(&mut self.test_only, "只往白名单里的 QQ / 群发消息（测试模式）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("允许的 QQ 号（逗号分隔）").text_sm().muted();
                ui.text_input(&mut self.test_uids_text)
                    .w_fill()
                    .placeholder("例如 3340916597");
                ui.text("允许的群号（逗号分隔）").text_sm().muted();
                ui.text_input(&mut self.test_groups_text)
                    .w_fill()
                    .placeholder("例如 775332630");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("保存白名单").clicked() {
                    save_whitelist = true;
                }
            });
            ui.text(
                "开启后：其他会话的回复、禁言 / 撤回等动作、定时说说都不会发出，只在事件流记一条拦截。",
            )
            .text_sm()
            .muted();
            ui.separator();
            ui.heading("QQ 空间登录态");
            let state = match std::fs::metadata(util::qzone_cookie_path()) {
                Ok(m) => {
                    let mins = m
                        .modified()
                        .ok()
                        .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                        .map(|d| d.as_secs() / 60)
                        .unwrap_or(0);
                    if mins < 2 {
                        "已登录（刚刚保存）".to_string()
                    } else if mins < 120 {
                        format!("已登录（{mins} 分钟前保存）")
                    } else {
                        format!("已登录（{} 小时前保存）", mins / 60)
                    }
                }
                Err(_) => "未登录".to_string(),
            };
            ui.text(state.as_str()).text_sm();
            ui.row().gap(8).children(|ui| {
                if ui.button("扫码登录空间").primary().clicked() {
                    login_qzone = true;
                }
                if ui.button("清除登录态").clicked() {
                    let _ = std::fs::remove_file(util::qzone_cookie_path());
                    self.status = "已清除 QQ 空间登录态".into();
                }
            });
            ui.text(
                "扫码窗口用手机 QQ 登录 qzone.qq.com，成功后自动保存 cookie（含 HttpOnly 的 p_skey）。空间说说要靠这份登录态才发得出去。",
            )
            .text_sm()
            .muted();
            ui.separator();
            ui.heading("其他");
            ui.checkbox(&mut self.auto_scroll, "消息自动滚动到底部（吸底跟随）");
            ui.checkbox(&mut self.verbose, "记录原始收发报文（调试用）");
            ui.text("滚轮或触控板上下滚动；内容超出时右侧会出现一条指示。")
                .text_sm()
                .muted();
            },
        );
        self.scroll_thumb(ui, &page_info, 16.0, 4);
        if login_qzone {
            self.start_qzone_login();
        }
        if save_whitelist {
            self.status = match save_settings(self) {
                Ok(()) => "白名单已保存".into(),
                Err(e) => e,
            };
        }
    }
}
