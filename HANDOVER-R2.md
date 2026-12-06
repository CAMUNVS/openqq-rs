# RustQQ R2 交接

> 交接时间：2026-12-06  
> 代码基线：`upstream-parity` @ `77d554b`（含 RustQQ 改名）  
> 当前状态：R2 收尾完成；除“版本合并”和 native 快照物理上没有的接口外，无已知待做项  
> 适用对象：下一位接手维护、发版或继续补 native 的人

## 0. 一分钟版

- OneBot v11 HTTP / 正向 WebSocket 服务端已在 `127.0.0.1:6700` 跑通，HTTP 与 WS 共用端口。
- 已实现 30 个 action：3 个内置（`get_login_info` / `get_status` / `get_version_info`）+ 27 个业务 action；未实现的统一返回 `retcode 1404`，不会静默丢。
- 入站消息、`message_sent`、notice、request、meta 事件都已接到外部 bot；notice 有去重，QQ 号/群号统一转整数。
- 图片支持本地路径、HTTP(S)、`base64://`、`data:image/...;base64,`；引用和 @ 已按桥接协议补齐。
- UI 收尾完成：连接页显示 OneBot 服务状态，日志页支持关键词过滤和条数统计。
- `cargo test`：**174 passed**。
- 当前实例：Windows 计划任务 `OpenQQRSParity` 保活，app PID `42940`（交接时），6700 在线，登录号 `test_user / 10000001`。
- 未做：0.2.4.3 版本合并（按当前决定排除）、native 无接口的 action、语音发送、第二个号入站复验、7×24 挂机/100 条连续收发压测。

## 1. 仓库、分支与运行位置

| 项 | 值 |
|---|---|
| 主仓库 | `C:\Users\TestUser\DoubaoWork\chats\2026-12-02\new-chat\openqq-rs` |
| 主工作树分支 | `native-clean`（不要在这里做 R2 改动） |
| R2 工作树 | `C:\Users\TestUser\DoubaoWork\chats\2026-12-02\new-chat\openqq-rs-parity` |
| R2 分支 | `upstream-parity`（已含 RustQQ 改名；`rustqq-rename` 同指向） |
| 稳定构建 target | `...\openqq-rs-parity\target` |
| 稳定二进制 | `...\openqq-rs-parity\target\debug\rustqq.exe` |
| 测试运行目录 | `...\openqq-rs-parity\run-home`（未跟踪，含 settings / native / data / logs） |
| 保活脚本 | `...\openqq-rs-parity\run-home\keep-alive.cmd` |
| 计划任务 | `OpenQQRSParity`（交接时 State=Running） |
| 已安装版本 | `C:\Users\TestUser\AppData\Local\Programs\OpenQQ-rs`，0.2.4.3，**不含 R2 改动**；新包默认装到 `Programs\RustQQ` |

两个工作树共用同一个 Git 仓库，但构建目录必须分开。不要在 `openqq-rs\target` 里构建 parity 代码，否则会被主工作树的构建覆盖。

`run-home/` 整个目录未跟踪，里面有测试 home、日志、启动脚本和 QQ 本地数据，**不要 `git add -A`**。提交只加 `src/`、`docs/`、`tests/`、`HANDOVER*.md`、`Cargo.toml` / `Cargo.lock`。

## 2. 架构与边界

```text
QQ NT（Electron）
  └─ bootstrap.dll + hook.js          ← 进程内注入层，保留，不改
        ↕ 命名管道 / qqbridge 帧
rustqq.exe（Rust 单进程）
  ├─ transport::qqbridge              ← 帧解析、事件转换、出站下发
  ├─ onebot 服务端                    ← HTTP + 正向 WS，同端口 6700
  ├─ cpui 原生 UI                     ← messages / events / connections / logs / settings
  ├─ 插件、LLM、人格、绘图等           ← 既有能力，不在 R2 范围
  └─ 进程外 launcher                  ← Rust
```

边界固定：

- **只保留 QQ 进程内注入层**（`bootstrap.cpp` + `hook.js`）为 C++/JS；它在 `third_party/openqq-native/` 快照里，当前冻结。
- 进程外 launcher、宿主、协议、UI、插件全部自有 Rust 实现。
- `third_party/openqq-native` 是上游 native 快照的衍生，按 AGPL-3.0-or-later 发布；保留 `LICENSE`、`NOTICE`、`third_party/openqq-native/UPSTREAM.md`。
- 不把 `third_party` 代码复制进 `src/`；新代码独立实现。
- 不引入 `napi-rs`，不做纯 Rust 外部注入。

## 3. 已实现范围

### 3.1 连接与协议

- `RUSTQQ_ONEBOT_ADDR` 默认 `127.0.0.1:6700`，HTTP 和正向 WebSocket 共用同一监听端口。
- Token 只从 `RUSTQQ_ONEBOT_TOKEN` 读取；校验支持 `Authorization: Bearer/Token`、`token` 头、`access_token` query。没配 token 时只允许回环地址，非回环直接拒绝监听。
- WS 连上即发 `meta_event.lifecycle`（`sub_type=connect`），之后 30 秒一次 `meta_event.heartbeat`。
- HTTP POST 支持标准 `{"action","params","echo"}`，也兼容把参数直接放 JSON 顶层（`/send_group_msg` 常见写法）。
- 未接 QQ 桥时，查询类 action 返回 `retcode 100`；未知 action 返回 `retcode 1404` + 人话原因。

### 3.2 OneBot action（30 个）

基础/查询（9）：

`get_login_info`、`get_status`、`get_version_info`、`get_group_list`、`get_friend_list`、`get_group_info`、`get_group_member_info`、`get_group_member_list`、`get_stranger_info`

消息/媒体/互动（12）：

`send_private_msg`、`send_group_msg`、`send_msg`、`delete_msg`、`get_msg`、`get_forward_msg`、`get_image`、`can_send_image`、`can_send_record`、`send_like`、`set_msg_emoji_like`、`set_input_status`

群管/请求（9）：

`set_group_ban`、`set_group_whole_ban`、`set_group_kick`、`set_group_leave`、`set_group_name`、`set_group_card`、`set_group_admin`、`set_group_add_request`、`set_friend_add_request`

行为约定：

- `send_*` 成功回 `data.message_id`（整数映射 id）和 `data.message.msgId`（QQ 原始 id）。
- `delete_msg` 同时接受整数 `message_id` 和 `openqq_ref`；优先走整数映射。
- `get_msg` 把整数 id 还原成 `openqq_ref`，再调 native `get_msg`；未知 id 返回 1404。
- `get_forward_msg` 只支持本次运行期间收到的合并转发；`forward_refs` 是内存缓存，重启即失效。
- `can_send_image` 回 `{"yes":true}`；`can_send_record` **如实回 `{"yes":false}`**，因为语音段媒体描述符还没实现，先别骗客户端。
- `set_msg_emoji_like` 只支持群消息；`emoji_id` 可数字或字符串。

### 3.3 消息段与桥接

入站 `elements_to_segments()` 已覆盖：

- `text`、`at`（`atType:1` → `qq:all`，`atType:2` → `atUid`）、`image`（`picElement.sourcePath` 本地路径）
- `reply`（`replyElement.openqq.msgId`，回退 `replayMsgId`）
- `face`、`file`、`record`、`video`、`card`、`forward`、未知元素占位文本

出站约束（`docs/qqbridge-protocol.md`）：

- `image` 段必须带 `openqq_media`，字段 `kind/path/name/size/width/height/format`；`kind=image` 只允许 png/jpeg/gif/webp/bmp。
- `reply` 段必须带 `openqq_ref`，字段 `chatType/peerUid/msgId`；整数 `message_id` 会先还原成 QQ 原始 msgId。
- `image` / `record` / `video` / `file` 不能和其它段混发。
- 图片源统一入口支持本地路径、HTTP(S)、`base64://`、`data:image/...;base64,`，上限 32 MiB；HTTP 下载 20 秒超时。
- `message_id` 双向映射是 4096 条 FIFO；回复过期会返回 1404，不会乱指。

### 3.4 事件

- `message.private` / `message.group`
- `message_sent.private` / `message_sent.group`（发送成功后补发，同一整数 id 去重）
- `notice.group_upload`、`group_admin`、`group_decrease`、`group_increase`、`group_ban`、`group_recall`、`friend_recall`、`friend_add`
- `notice.notify.poke`（QQ 灰条 message 里的 `poke` 转成 `notify/poke`）
- `request.friend`、`request.group`
- `meta_event.lifecycle`、`meta_event.heartbeat`

细节：

- 桥接帧到达时直接 `publish_direct()` 推给 OneBot 服务端，不再等 UI `drain()`。
- `notice` / `request` 的 `self_id`、`group_id`、`user_id`、`operator_id`、`target_id`、`message_id`、`duration` 统一转整数。
- `notice` 去重：桥接层 256 窗口 + State 层 2048 窗口；同一撤回不会重复推 4 条。
- `notice.notify.honor` / `lucky_king` 仍按 native 灰条/系统消息透传，没有单独归类。

### 3.5 UI

- 连接页第三张卡改为“OneBot v11 HTTP / 正向 WebSocket 服务端”，显示监听状态、地址和“HTTP 与 WS 共用一个端口”。
- 工作台日志页增加 `log_filter` 文本过滤，显示 `shown / total 条`，空态区分“暂无日志”和“没有匹配的日志”。
- messages / events / connections / logs 已可用；settings、account、overview、ai、image 等页面仍是 🟡（能用但未逐项对齐上游），见 `docs/onebot-parity.md` §3。

## 4. 构建、测试、启动

### 4.1 构建与测试

```powershell
$repo = 'C:\Users\TestUser\DoubaoWork\chats\2026-12-02\new-chat\openqq-rs-parity'
$env:CARGO_TARGET_DIR = "$repo\target"

cargo test --manifest-path "$repo\Cargo.toml"
cargo build --manifest-path "$repo\Cargo.toml"
```

预期：`174 passed; 0 failed`。如果数字变了，先看是不是新增测试，不要直接改文档。

### 4.2 启动

测试环境变量：

```powershell
$env:RUSTQQ_HOME = "$repo\run-home"
$env:RUSTQQ_NATIVE_DIR = "$repo\run-home\native"
$env:RUSTQQ_ONEBOT_ADDR = '127.0.0.1:6700'
$env:RUSTQQ_PAGE = 'settings'
& "$repo\target\debug\rustqq.exe"
```

前台直接启动只适合短测；**关闭启动它的 shell/工具会话会把 app 一起带走**。常驻请用计划任务：

```powershell
Start-ScheduledTask -TaskName 'OpenQQRSParity'
```

停止：

```powershell
Stop-ScheduledTask -TaskName 'OpenQQRSParity'
Get-Process rustqq -ErrorAction SilentlyContinue | Stop-Process
```

`keep-alive.cmd` 只负责“拉起一次 + 挂住父进程”，**不会在 app 崩溃后自动重启**。如果任务还在 Running 但 6700 没了，说明 app 已退出，需要停任务、清进程、再启动任务。

### 4.3 挂接 QQ

1. 确认 QQ NT 已安装，测试号能正常登录。
2. 启动 app，打开连接页，点“挂接 QQ”。
3. QQ 登录窗选 `test_user`，点登录。
4. 等 `get_login_info` 返回 `10000001`，再发测试消息。

UI 自动化可用 `omni_device_use`，但窗口句柄跨轮会失效；每次输入前重新 `getState()`，不要复用旧 index。

### 4.4 最小验收

```powershell
Invoke-RestMethod -Method Post -Uri 'http://127.0.0.1:6700/get_login_info' -ContentType 'application/json' -Body '{}'
Get-NetTCPConnection -LocalPort 6700 -State Listen
Get-Process rustqq | Select-Object Id, StartTime
Get-ScheduledTask -TaskName 'OpenQQRSParity' | Select-Object State
```

期望：

```json
{"data":{"nickname":"test_user","user_id":10000001},"retcode":0,"status":"ok"}
```

## 5. 真机验收结果（2026-12-06）

| 项 | 结果 |
|---|---|
| 登录 | `get_login_info` → `test_user / 10000001` |
| 群信息 | `get_group_info(20000002)` → `测试群A`，13/200 |
| 陌生人 | `get_stranger_info(30000003)` → `测试用户`，age 19，female |
| 表情回应 | `set_msg_emoji_like(message_id=1, emoji_id=128512)` → retcode 0 |
| 图片能力 | `can_send_image` → `yes:true`；`can_send_record` → `yes:false` |
| base64 图片 | `base64://` 与 `data:image/jpeg;base64,` 均发送成功，`retcode 0`，已撤回 |
| get_msg | 整数 id 还原 `openqq_ref`，返回完整消息（含 `msgId`、`sourcePath`、`sendNickName`） |
| get_image | 本地 `sourcePath` 返回 `file_size 5842`，retcode 0 |
| 撤回事件 | WS 收到 `message_sent` + `notice.group_recall`，群号/操作者为整数 |
| 最小化 | 窗口最小化后群发 retcode 0，撤回 retcode 0 |
| 端口重启 | 停旧进程后新进程立即监听 6700 |
| 测试 | `cargo test` 174 passed |

测试群：`20000002 测试群A`（13 人，机器人非管理员）、`20000003 测试群B`（230 人）。主号/群主：`30000003 测试用户`。

## 6. 已知缺口与风险

### 6.1 native 快照没有接口（不是 Rust 漏写）

以下 action 当前统一返回 1404：

`send_group_forward_msg`、`send_private_forward_msg`、`upload_group_file`、`upload_private_file`、`get_group_msg_history`、`get_friend_msg_history`、`send_poke`（出站）、`set_group_special_title`、`get_record`、`get_cookies`、`get_csrf_token`、`set_restart`、`clean_cache`、`.handle_quick_operation`

要继续补，必须改 `third_party/openqq-native` 或注入层，和“third_party 快照不动”的既定边界冲突。接之前先确认边界是否解锁。

### 6.2 功能边界

- `can_send_record` 故意回 `false`；语音段还没有 `kind=record` + duration 的媒体描述符。不要为了“看起来支持”改成 true。
- `get_forward_msg` 只支持本次运行收到的合并转发，重启后旧引用失效；真机还没造出合并转发，目前只有单测和 forward 段转换测试。
- `get_image` / `get_record` 的媒体缓存只在本次运行有效，旧 `file_id` 会过期。
- 入站图片 / @ / 引用没有第二个号实时复验；用户明确不用第二个号，目前靠 `tests/fixtures/bridge-inbound.jsonl` 的真实帧回归。
- 群管写操作大多只有单测/请求形状验证：`set_group_card`、`set_group_name`、`set_group_add_request` 明确只测了请求形状；真机主要覆盖查询、表情、图片、发送和撤回。踢人/禁言等写操作按测试号实际权限再验。
- `notice.notify.poke` 只有单测，没有真机戳一下。
- 没有做 7 天挂机、100 条连续收发压测。

### 6.3 发版状态

- R2 改动只在 `upstream-parity` 分支，**没有合回 0.2.4.3 发布线**；已安装的 0.2.4.3 不含这些改动。
- 按当前决定“除了合并新版本”，版本合并未做。下一版如果要发，先做合并、重打包、干净机 smoke test，再更新 CHANGELOG。
- `run-home/` 和日志含 QQ 号、消息内容、本地路径；不要提交、不要外发。

### 6.4 常见坑

| 现象 | 原因 / 处理 |
|---|---|
| 启动 shell 一关 app 就没了 | 用计划任务保活；前台启动会被父进程回收 |
| 6700 拒绝连接 | 先看 `Get-NetTCPConnection -LocalPort 6700`；再查计划任务是否 Running、app 是否还在 |
| 发图返回 1400 | 检查 `openqq_media` 是否存在、格式是否 png/jpeg/gif/webp/bmp、是否和别的段混发 |
| 引用返回 1404 | `message_id` 未知或会话上下文已过期；只能引用本次运行收到的消息 |
| 图片 1400 且提示下载失败 | 检查 HTTP 是否可达、base64 是否合法、文件是否超过 32 MiB |
| 收不到撤回 notice | 先看 `run-home\logs\bridge-*.jsonl` 有没有原始帧，再查去重窗口 |
| 昵称一直空 | `probe_nickname` 登录后异步查群成员；等几秒再调 `get_login_info`，仍空就看日志 |
| app 消失但 stderr 为空 | 看 `run-home\openqq-exit.log`；多数是父进程被回收，不一定是 panic |
| UI 自动化点击报 STALE | 窗口 index 跨轮失效；重新 `getState()` 再点，不要复用旧 index |

## 7. 接手后的建议顺序

1. **先确认要不要发版**：要发就做 0.2.4.3 → 下一版的合并、重打包、干净机验证；不发就继续留在 `upstream-parity`。
2. **确认 native 边界是否解锁**：不解锁就别碰 `third_party`，缺的 action 保持 1404。
3. **补语音发送**：给 record 段加 `openqq_media`（`kind=record` + duration），再把 `can_send_record` 改成 true。
4. **补合并转发真机验证**：用测试号造一条合并转发，确认 `get_forward_msg` 的 `openqq_ref` 能回查。
5. **考虑持久化 forward/媒体缓存**：如果外部 bot 需要跨重启引用，落盘或明确告知只支持本次运行。
6. **把保活改成崩溃自愈**：现在 `keep-alive.cmd` 只拉起一次；可以改成轮询进程并重启，或注册 Windows 服务。
7. **补 7 天挂机 / 100 条连续收发**：这是完成定义里的硬指标，目前没跑。
8. **UI parity**：优先 actions / bot 页面，再考虑 Blockly；不要先做编辑器。

## 8. 关键文件索引

| 文件 | 用途 |
|---|---|
| `src/onebot/mod.rs` | HTTP/WS 服务端、State、消息映射、事件泵、昵称回填 |
| `src/onebot/actions.rs` | 全部 action 的 dispatch、发送、图片/引用描述符、错误码 |
| `src/transport/qqbridge.rs` | 桥接帧转换、`elements_to_segments`、notice/request、去重 |
| `src/imgtool.rs` | 图片探针、本地/HTTP/base64/data URI 统一入口 |
| `docs/qqbridge-protocol.md` | 桥接帧、握手、媒体描述符、错误 stage |
| `docs/onebot-parity.md` | action / 事件 / 页面 parity 表 |
| `HANDOVER-UPSTREAM-RUST.md` | 上游迁移的总交接，含边界、阶段、风险 |
| `tests/fixtures/bridge-inbound.jsonl` | 真实入站帧回归夹具 |
| `run-home/keep-alive.cmd` | 计划任务保活脚本 |
| `run-home/logs/bridge-*.jsonl` | 桥接原始帧录制 |
| `run-home/logs/ws-final2.jsonl` | 本轮 WS 事件验收记录 |
| `run-home/openqq-exit.log` | 退出原因 / panic 记录 |

## 9. 交接勾选

- [x] `upstream-parity` 可构建，`cargo test` 174 passed
- [x] OneBot HTTP / WS 6700 在线，`get_login_info` 正常
- [x] 30 个 action 已接，未知 action 返回 1404
- [x] 图片 / 引用 / @ / `message_sent` / `notice.group_recall` 真机通过
- [x] UI 连接页、日志过滤完成
- [x] parity 表与总交接文档已更新
- [ ] 0.2.4.3 版本合并（按当前决定未做）
- [ ] native 缺口的 14 个 action（需先解锁 third_party 边界）
- [ ] 语音发送（record 媒体描述符）
- [ ] 第二个号入站复验（用户明确不用第二个号）
- [ ] 7 天挂机 / 100 条连续收发
