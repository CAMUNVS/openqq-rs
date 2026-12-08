//! 关于页：三种连接方式、AstrBot 参数、默认账号与常见地址。
use crate::*;

impl OpenQq {
    pub(crate) fn about_page(&mut self, ui: &mut Ui<'_>) {
        let version = option_env!("RUSTQQ_VERSION_STR").unwrap_or(env!("CARGO_PKG_VERSION"));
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
                gutter: scroll::GUTTER,
                bg: None,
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

            ui.heading("Tips");
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.text("AstrBot / 协议端").font_bold();
                ui.text("• 6199 是 AstrBot 的反向 WS 端口；6700 是 RustQQ 的 OneBot 服务端口，填混会一直连不上。")
                    .text_sm();
                ui.text("• AstrBot 新建 aiocqhttp：host 0.0.0.0，port 6199，Token 两边一致；都留空也可以。直连模式填 ws://127.0.0.1:6199/ws。")
                    .text_sm();
                ui.text("• 外置模式让 NapCat / SnowLuma 去连 AstrBot 的 6199，RustQQ 不要再填 6199；两种模式不要同时开。")
                    .text_sm();
                ui.text("• NapCat 用 WebUI token 登录；SnowLuma 首次密码首次启动生成；AstrBot 初始密码只在第一次启动生效。")
                    .text_sm();
                ui.separator();
                ui.text("官方机器人告警").font_bold();
                ui.text("• group_openid 不是 AppID、也不是群号；官方没有“列出机器人已加入群”的接口，只能在群里 @ 一次机器人，从群事件里拿。")
                    .text_sm();
                ui.text("• 0.2.8 起填好 AppID + ClientSecret 就先连 Gateway；group_openid 为空时收到群事件会自动填入并落盘。多个群取最后触发的群，可手改。")
                    .text_sm();
                ui.text("• 只填 AppID + ClientSecret 时显示“等 group_openid”是正常的；去目标群 @ 一次机器人即可，不用重启。")
                    .text_sm();
                ui.text("• 日志出现 TLS support not compiled in 是构建没带 TLS；0.2.8 已启用 rustls，不需要改配置。")
                    .text_sm();
                ui.separator();
                ui.text("主动消息权限").font_bold();
                ui.text("• 机器人是管理员、接收全部消息，都不等于允许主动发言；allow_proactive_msg 仍是 false。")
                    .text_sm();
                ui.text("• 必须由群主在手机 QQ 的群成员列表点机器人，打开「机器人主动在群聊内发言」；不是开放平台的「机器人权限设置」。")
                    .text_sm();
                ui.text("• 报 40034105「主动消息失败, 无权限」就是这个开关没开；不是机器人离线，也不是 Token 错。")
                    .text_sm();
                ui.text("• 5 分钟内有群消息可走被动回复，不占主动额度；没有被动窗口才走主动消息，每群每月最多 4 条。")
                    .text_sm();
                ui.text("• “发送测试”在被动窗口内也会走被动；想验证主动通道，先重启清空被动窗口，再触发告警。")
                    .text_sm();
                ui.text("• 官方 FAQ：https://bot.qq.com/wiki/bot_FAQ/")
                    .text_sm();
                ui.separator();
                ui.text("QQ 应急通道").font_bold();
                ui.text("• 默认只读；先在插件设置里打开「允许向可回白名单发送」，并把目标会话名写进「可回白名单」，才会发纯文本。")
                    .text_sm();
                ui.text("• 发送会抢前台约 2 秒；先点「预演发送」，再点「确认发送（抢前台）」。全屏程序可能还原不回来。")
                    .text_sm();
                ui.text("• 手动点确认本身算键鼠输入，不再被空闲门槛卡死；从其他程序触发时才检查空闲。")
                    .text_sm();
                ui.text("• 会话不存在、标题不对、输入框没读到字、发送后字还在框里，都会停手，不会盲发。")
                    .text_sm();
                ui.separator();
                ui.text("其他").font_bold();
                ui.text("• ClientSecret 用 Windows DPAPI 加密保存在本机；换机器或换 Windows 用户后要重新填，不能直接复制配置。")
                    .text_sm();
                ui.text("• 官方告警目前只发群消息；没有群事件就拿不到 group_openid，不能凭空填。")
                    .text_sm();
            });
            },
        );
        scroll_thumb(ui, &mut self.about_scroll, &page_info, 16.0, 7, None);
    }
}
