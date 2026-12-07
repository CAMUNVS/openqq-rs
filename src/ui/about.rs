//! 关于页：三种连接方式、AstrBot 参数、默认账号与常见地址。
use crate::*;

impl OpenQq {
    pub(crate) fn about_page(&mut self, ui: &mut Ui<'_>) {
        let version = env!("CARGO_PKG_VERSION");
        let mode = self.svc.cfg.mode.name();
        let astrbot_url = if self.svc.cfg.astrbot_url.trim().is_empty() {
            "ws://127.0.0.1:6199/ws".to_string()
        } else {
            self.svc.cfg.astrbot_url.clone()
        };
        let token_state = if self.svc.cfg.astrbot_token.trim().is_empty() {
            "留空"
        } else {
            "已设置"
        };
        let astrbot_pwd = crate::services::ASTRBOT_INITIAL_PASSWORD;
        let snowluma_pwd = crate::runtime::SNOWLUMA_PASSWORD;

        let (_, page_info) = self.about_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: None,
                keys: false,
                auto: false,
                gap: 12.0,
                pad: 16.0,
                align_end: false,
                height: None,
            },
            |ui| {
            ui.card().w_fill().p(16).gap(6).children(|ui| {
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.icon(IconName::Info);
                    ui.heading("RustQQ");
                    ui.spacer();
                    ui.badge(format!("v{version}"));
                });
                ui.text("QQ NT 自动化客户端 · OneBot v11 · AstrBot / SnowLuma")
                    .text_sm()
                    .muted();
                ui.text("RustQQ 负责连接 QQ、收发消息和运行插件；AstrBot 负责对话与大模型能力，两边通过 OneBot v11 对接。")
                    .text_sm();
            });

            ui.heading("三种连接方式");
            ui.grid_cols(3).w_fill().gap(10).items_stretch().children(|ui| {
                for (name, tag, desc) in [
                    (
                        "原生模式",
                        "单机推荐",
                        "RustQQ 直接挂接本机 QQ NT，不启动外部协议端。在「设置」里填 QQ 目录并开启自动接管。",
                    ),
                    (
                        "外置模式",
                        "NapCat / SnowLuma",
                        "RustQQ 托管协议端进程；协议端连接 AstrBot。AstrBot 里新建 aiocqhttp 平台，参数见下方。",
                    ),
                    (
                        "直连模式",
                        "RustQQ → AstrBot",
                        "RustQQ 作为 OneBot 客户端主动连 AstrBot；不经过 NapCat / SnowLuma，适合只要 AstrBot 的场景。",
                    ),
                ] {
                    ui.card().w_fill().p(12).gap(4).children(|ui| {
                        ui.row().w_fill().gap(6).children(|ui| {
                            ui.text(name).font_bold();
                            ui.spacer();
                            ui.badge(tag);
                        });
                        ui.text(desc).text_sm().muted();
                    });
                }
            });

            ui.heading("AstrBot 连接参数");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.row().w_fill().children(|ui| {
                    ui.text("消息平台").font_bold();
                    ui.spacer();
                    ui.badge("aiocqhttp");
                });
                ui.text("平台类型：aiocqhttp（OneBot v11）").text_sm();
                ui.text("平台 ID：napcat（可自定义）").text_sm();
                ui.text("反向 WebSocket 主机（ws_reverse_host）：0.0.0.0").text_sm();
                ui.text("反向 WebSocket 端口（ws_reverse_port）：6199").text_sm();
                ui.text("反向 WebSocket Token（ws_reverse_token）：留空").text_sm();
                ui.text(format!("RustQQ 直连地址：{astrbot_url}")).text_sm();
                ui.text(format!("当前模式：{mode}；当前 Token：{token_state}"))
                    .text_sm()
                    .muted();
            });

            ui.heading("首次登录");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("AstrBot WebUI").font_bold();
                ui.text("地址：http://127.0.0.1:6185").text_sm();
                ui.text(format!("账号：astrbot / 密码：{astrbot_pwd}")).text_sm();
                ui.text("仅从 RustQQ 首次启动生效；登录后请改密。")
                    .text_sm()
                    .muted();
                ui.separator();
                ui.text("SnowLuma WebUI").font_bold();
                ui.text("地址：http://127.0.0.1:5099").text_sm();
                ui.text(format!("账号：admin / 密码：{snowluma_pwd}")).text_sm();
                ui.text("首次启动自动生成；登录后请改密。")
                    .text_sm()
                    .muted();
                ui.separator();
                ui.text("NapCat WebUI").font_bold();
                ui.text(format!(
                    "地址：http://127.0.0.1:{}/webui?token={}",
                    crate::runtime::NAPCAT_WEBUI_PORT,
                    crate::runtime::NAPCAT_WEBUI_TOKEN
                ))
                .text_sm();
                ui.text("NapCat 使用 WebUI token 登录，没有独立账号密码；token 已写在上方地址里。")
                    .text_sm()
                    .muted();
            });

            ui.heading("常见地址");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("AstrBot 面板：http://127.0.0.1:6185").text_sm();
                ui.text("RustQQ OneBot 服务端：http://127.0.0.1:6700（HTTP / WS 同端口）")
                    .text_sm();
                ui.text("NapCat WebUI：http://127.0.0.1:6099/webui").text_sm();
                ui.text("SnowLuma WebUI：http://127.0.0.1:5099").text_sm();
            });

            ui.heading("连接步骤");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("1. 在 AstrBot 新建 aiocqhttp 消息平台，按上面的主机、端口、Token 填写。")
                    .text_sm();
                ui.text("2. 在 RustQQ「设置」选直连模式，填 ws://127.0.0.1:6199/ws，Token 留空。")
                    .text_sm();
                ui.text("3. 保存并重连，日志出现「直连：已连接」后，在 AstrBot 面板确认平台在线。")
                    .text_sm();
                ui.text("4. 外置模式则把第 2 步换成 NapCat / SnowLuma，AstrBot 参数不变。")
                    .text_sm();
            });

            ui.heading("注意");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("• 6199 是 AstrBot 的反向 WS 端口；6700 是 RustQQ 的 OneBot 服务端口，不要填混。")
                    .text_sm();
                ui.text("• 两边 Token 必须一致；任意一边留空时，另一边也留空。")
                    .text_sm();
                ui.text("• AstrBot 在 Docker / 另一台机器：host 填 0.0.0.0，放行 6199；RustQQ 地址改成 AstrBot 的 IP，并做端口映射。")
                    .text_sm();
                ui.text("• 首次登录密码只在首次启动时生效，登录后请立即修改。")
                    .text_sm();
            });
            },
        );
        self.scroll_thumb(ui, &page_info, 16.0, 6);
    }
}
