# 来源说明：third_party/openqq-native

本目录**不是**本项目的代码，是上游 [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ)
的 `native/` 目录原样拷贝，用于 QQ NT 注入与命名管道通信。

| 项 | 值 |
|---|---|
| 上游仓库 | https://github.com/feijx3/OpenQQ |
| 上游版本 | 0.4.0（上游 `package.json`） |
| 取码时间 | 2026-11 月下旬（上游清空前的快照） |
| 许可证 | AGPL-3.0-or-later（全文见仓库根 `LICENSE`） |
| 是否修改 | **已修改**：`admin.cjs` 增加了 QQ 空间发说说相关代码，见下方「本地改动登记」 |
| 上游现状 | 上游于 2026-11-30 提交 `9b94a3a`（"chore: keep empty repository shell"）清空了全部源码，仅保留 LICENSE。本目录是清空前的快照 |

## 保留 Linux 分支的原因

整目录无差别拷贝，不做裁剪——这样与上游快照可比对、可整目录升级。
本项目只走 Windows 路径，`launch_linux.cpp` / `bootstrap_linux.cpp` 不参与构建
（是否编译由 `CMakeLists.txt` 决定，本项目默认不重编 native 层）。

## 升级方式

上游若恢复或更新代码：整目录替换 → 重新 `cargo build`（`build.rs` 会把
`bin/` 与 `session.cjs` 拷到产物旁的 `native/`）。任何本地改动都必须登记在本表下方，
按 AGPL-3.0 §5(a) 注明改动内容与日期。

## 本地改动登记

| 日期 | 文件 | 改动 |
|---|---|---|
| 2026-12-03 | `admin.cjs` | 新增 `savedCookie()`：读主程序扫码登录后写在 `data/qzone_cookie.json` 的网页登录态（新版 QQ 注入层拿不到 cookie）。 |
| 2026-12-03 | `admin.cjs` | 新增 `domainCookies()` / `gtkOf()` / `qzonePublish()` / `qzoneResult()`，以及 `qzone_publish` 动作：用保存的 cookie 走空间老 CGI（`emotion_cgi_publish_v6`）发说说。 |
| 2026-12-03 | `admin.cjs` | 曾有 `group_sign` 动作（按方法名候选 + 原型链反射找群签到、退化到网页签到）。因当前 QQ NT 版本 `GroupService` 243 个方法里无签到 API、`qun.qq.com` 签到 CGI 已下线（404），该动作已整体删除。 |
| 2026-12-03 | `actions.cjs` | `admin.run()` 的上下文多传一个 `self`（发说说要取机器人自己的 uin）。 |
| 2026-12-03 | `session.cjs` | 同一账号被多个 QQ 窗口进程各注入一次时，不再因「会话数不为 1」直接失败；按 uin 判重，同账号取先就绪的那个，多账号仍报错。 |
| 2026-12-06 | `session.cjs` | 热附着：固定管道每秒重连、OpenQQ 重启后重放 `session_ready`、按 `config.target_uin` 只 attach 固定账号、写 `agent.json`（loaded/ready）供宿主判断驻留 hook；收到 `shutdown` 只断开 socket、不销毁 hook。 |

## 版权

本目录代码版权归上游作者及贡献者所有。`src/` 下的 Rust 宿主由本项目作者编写，
但整仓仍以 AGPL-3.0-or-later 发布。
