//! 连接页：三个通道的状态卡片。
use crate::*;

impl OpenQq {
    pub(crate) fn connections_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().p(16).gap(12).children(|ui| {
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.icon(IconName::Link);
                    ui.text("OneBot v11 正向 WebSocket").font_bold();
                    ui.spacer();
                    if self.tx.ws_up() {
                        ui.badge("已连接").icon(IconName::Circle);
                    } else {
                        ui.badge("未连接");
                    }
                });
                ui.text(&self.ws_url).text_sm().muted();
                ui.text(format!("状态：{}", self.status)).text_sm().muted();
                ui.text(format!("回复目标：{}", self.target_label()))
                    .text_sm()
                    .muted();
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("QQ 桥接（直接挂接 QQ NT）").font_bold();
                if self.tx.bridge_up() {
                    ui.badge("运行中").icon(IconName::Circle);
                    ui.text(&self.qq_root).text_sm().muted();
                } else {
                    ui.badge("未启动");
                    ui.text("在「设置」里填入 QQ 安装目录并挂接")
                        .text_sm()
                        .muted();
                }
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("OneBot v11 HTTP / 正向 WebSocket 服务端")
                    .font_bold();
                if crate::onebot::state().is_some() {
                    ui.badge("监听中").icon(IconName::Circle);
                } else {
                    ui.badge("未启动");
                }
                let addr =
                    crate::util::env_str("ONEBOT_ADDR").unwrap_or_else(|| "127.0.0.1:6700".into());
                ui.text(format!("地址：{addr}；HTTP 与 WS 共用一个端口"))
                    .text_sm()
                    .muted();
                ui.text("外部 bot 可直接 POST /send_group_msg 或连 ws:// 收事件")
                    .text_sm()
                    .muted();
            });
        });
    }
}
