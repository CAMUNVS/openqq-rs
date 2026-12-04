# qqbridge 协议 v1

> 状态：草案（M1 定稿，M2 起按本文实现）
> 最后更新：2026-12-04
> 适用：`openqq-rs.exe` ↔ `qqbridge-hook.dll`（注入 QQ 进程内的 hook）
> 上位文档：`HANDOVER-0.4.md` §4

## 0. 一句话

一行一个 JSON（newline-delimited JSON），命名管道双向；Rust 先发 `action`、hook 回 `action_result`，hook 主动推 `message` / `event`。v1 **沿用现有形状**，只加 `protocol_version` 与 `capabilities` 两个握手字段——Rust 侧的 `convert()` 一行不用改。

## 1. 传输

- 通道：Windows 命名管道。名字由 Rust 侧生成：`\\.\pipe\qqbridge-<32 hex>`，16 字节系统随机数。
  - **改名要在 M2 两侧同时做**：M1 的 Rust 仍是 `openqq-` 前缀，上游 hook 也认这个；只改一边会连不上。
- 方向：`openqq-rs.exe` 是管道**服务端**（先 create，再拉起注入器），QQ 进程内的 hook 是客户端。
- 编码：UTF-8，`\n` 分隔，**不允许**帧内裸换行（JSON 字符串里的换行必须转义）。
- 单帧上限 **1 MiB**。超限的一律断开并记录一条 `stage=framing` 错误，不尝试截断或跳过。
- 无心跳帧：管道断开由读写错误感知；30 秒内没连入视为注入失败。

## 2. 握手

1. Rust 生成 `pipe` 与 `token`（32 字节随机 → 64 hex），随注入入口脚本传给 bootstrap。
2. hook 连上管道后**第一帧必须是** `hello`，token 不匹配或 10 秒内没收到，Rust 直接断开并收尸。
3. Rust 只校验第一条 `hello`；后续帧里再出现 `hello` 视为协议错误。

### hello

```json
{"type":"hello","token":"<64 hex>","pid":12345,
 "protocol_version":1,"app_version":"0.4.0","qq_version":"9.9.38-54985"}
```

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `type` | string | 是 | 固定 `"hello"` |
| `token` | string | 是 | 与 Rust 下发的 token 全等比对 |
| `pid` | int | 是 | QQ 进程 pid，写进状态栏和日志 |
| `protocol_version` | int | v1 起 | 缺省按 1 处理（兼容 M1 前的老 hook） |
| `app_version` | string | v1 起 | 诊断用 |
| `qq_version` | string | v1 起 | 与 Rust 侧 `versions/config.json` 的 `curVersion` 对照，不一致在事件流提示 |

`protocol_version` 大于 Rust 支持的版本 → 断开，状态栏提示「hook 与主程序版本不匹配」，不尝试降级。

## 3. 会话就绪

```json
{"type":"session_ready","self_id":123456789,"services":["message","send_msg","recall"]}
```

- `self_id`：本机 QQ 号。Rust 用它判断「自己发的消息」、`@我`、管理员身份。
- `services`：v1 可省。M4 起用 `capabilities` 替代，见 §6。
- Rust 收到后置 `qq_ready = true`，插件定时心跳才开始跑；收到任何 `断开` 状态清零。

## 4. 上行（hook → Rust）

### message

```json
{"type":"message","self":{"uin":123456789,"uid":"u_xxx"},
 "message":{"chatType":2,"peerUin":20000002,"senderUin":987654321,
   "sendMemberName":"群名片","sendNickName":"昵称","msgTime":1764812345,
   "msgId":"7xxx","elements":[...]}}
```

| 字段 | 说明 |
|---|---|
| `message.chatType` | `1` 私聊 / `2` 群聊 |
| `message.peerUin` | 群聊的群号；私聊时 Rust 退到 `senderUin` |
| `message.senderUin` | 发送者 QQ 号（可能给字符串，Rust 宽松解析） |
| `message.msgId` | 撤回用，原样透传 |
| `message.elements` | QQ NT 元素数组，Rust 侧 `elements_info()` 转文本 + 图片路径 |

`elements` 里 Rust 认的 `elementType`：`1` 文本、`2` 图片（读 `sourcePath`）、`3` 文件、`4` 语音、`5` 视频、`6`/`11` 表情、`7` 引用（读 `replyElement.openqq.text/images`）、`10` 卡片（`arkElement.bytesData` 含 `com.tencent.multimsg` 时透传为合并转发）、`16` 转发。其它类型降级成 `[消息]`。

### event

```json
{"type":"<kind>","time":1764812345,"group_id":20000002}
```

- `kind` 由 hook 定，Rust 只做透传 + 事件流展示（`session_ready` 例外，见 §3）。
- 定位字段按优先级取：`group_id` → `user_id` → `peerUin`；都没有就只进事件流、不绑会话。
- `detail` 是整帧 JSON 截断 220 字符（按字符，不按字节）。

### action_result

```json
{"type":"action_result","id":"<32 hex>",
 "response":{"status":"ok","retcode":0,"data":{...},"message":""}}
```

- `id` 必须与下发的 `action.id` 相同。
- `status`：`ok` / `failed`。只有 `ok` 算成功。
- `message`：失败原因，给用户看的原文，不做二次翻译。

## 5. 下行（Rust → hook）

```json
{"type":"action","id":"<32 hex>","request":{"action":"send_msg","params":{...}}}
```

- `id`：32 位十六进制，Rust 生成；未回执的条目最多留 128 条，超了清空最旧一批。
- `request` 形状就是 OneBot v11 的 `{action, params}`，插件层不用为桥接改格式。
- 并发上限 **32**：Rust 侧在途动作超过 32 时排队，不并发下发无上限。
- 未实现的 `action` 必须回 `{"status":"failed","retcode":1404,"message":"unsupported action: xxx"}`，**不允许静默丢弃**。

v1 必须支持的 `action`（M4 的 parity 清单）：`send_msg`、`delete_msg`、`set_group_ban`、`set_group_kick`、`get_group_list`、`get_friend_list`、`send_group_forward_msg`，以及空间类的 `qzone_publish` / `qzone_delete` / `qzone_comment` / `qzone_forward`（M4 优先搬去 Rust HTTP，搬完从本协议删掉）。

## 6. 能力握手（v1.1，M2 起）

`session_ready` 增加：

```json
{"capabilities":["send_msg","image","at","recall","ban","kick","group_list","forward"]}
```

- Rust 按能力表决定动作用不用发；不在表里的直接给插件一个明确降级提示，而不是发出去等超时。
- 能力名与 `action` 名对齐（`send_msg` → `send_msg`，其余见上表）。

## 7. 错误模型

所有失败都要带 `stage`，日志里一眼能看出断在哪一层：

| stage | 含义 | 典型原因 |
|---|---|---|
| `spawn` | 注入器没起来 | 路径不对、被杀软拦、权限不足 |
| `inject` | 注入器失败 | QQ 版本不匹配、`wrapper.node` 找不到、目标进程已退出 |
| `handshake` | 管道连上但握手不过 | token 不匹配、10 秒超时、hook 抛异常 |
| `framing` | 帧不合法 | 超 1 MiB、非法 JSON、缺 `type` |
| `session` | hook 在但会话没就绪 | 未登录、QQ 正在更新 |
| `action` | 动作层失败 | 权限不足、目标不存在、风控 |

管道/进程类错误同时发一条 `UiEvent::Status`（状态栏一行），并进事件流留全量（状态栏会截断）。

## 8. 生命周期

- 注入器 `stdin` 必须保持打开，关闭即触发它的取消逻辑；Rust 主动停桥接时往里写 `x` 再收尸。
- 管道生命周期绑定宿主进程：QQ 退出 → hook 断开 → Rust 断线并**不自动重连**，用户手动重挂。
- 程序重启后管道失效，必须重新挂接；这是既有语义，0.4 不改。
- 单账号：同一时刻只允许一个 `self_id`；第二个会话直接拒绝并提示。

## 9. 待定

- `event` 的 `kind` 是自由字符串，M3 只固定 `session_ready` / `group_recall` / `friend_recall`，其余先透传。
- `image` 段目前靠 `openqq_media` 描述符（hook 侧上传），M4 视 QQ 版本换成 `file://` 或 base64 兜底。
- 1 MiB 上限对合并转发卡片够不够：卡片 `bytesData` 上限 64 KiB，转 10 张图的群聊消息可能贴近上限，M3 实测后定。
