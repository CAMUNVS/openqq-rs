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
                    if self.cmd_tx.is_some() {
                        ui.badge("已连接").icon(IconName::Circle);
                    } else {
                        ui.badge("未连接");
                    }
                });
                ui.text(&self.ws_url).text_sm().muted();
                ui.text(format!("状态：{}", self.status)).text_sm().muted();
                ui.text(format!("回复目标：{}", self.target_label())).text_sm().muted();
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("QQ 桥接（直接挂接 QQ NT）").font_bold();
                if self.bridge_tx.is_some() {
                    ui.badge("运行中").icon(IconName::Circle);
                    ui.text(&self.qq_root).text_sm().muted();
                } else {
                    ui.badge("未启动");
                    ui.text("在「设置」里填入 QQ 安装目录并挂接").text_sm().muted();
                }
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("反向 WebSocket / HTTP API").font_bold();
                ui.text("尚未实现（规划中）").text_sm().muted();
            });
        });
    }

}
