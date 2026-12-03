//! 设置页：OneBot 地址、桥接目录、插件权限、其他开关。
use crate::*;

impl OpenQq {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().p(16).gap(14).children(|ui| {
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
                ui.text_input(&mut self.qq_root).placeholder(r"C:\Program Files\Tencent\QQNT");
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
            ui.heading("其他");
            ui.checkbox(&mut self.auto_scroll, "消息自动滚动到底部（吸底跟随）");
            ui.checkbox(&mut self.verbose, "记录原始收发报文（调试用）");
            ui.text("滚动操作：滚轮 / PageUp / PageDown / Home / End，或点右下角按钮回到最新。")
                .text_sm()
                .muted();
        });
    }
}
