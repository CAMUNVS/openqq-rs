# OneBot v11 parity 表

> 用途：R0 产出，R1–R4 的验收底稿  
> 锚点：OneBot v11 规范 > `third_party/openqq-native` 快照 > 上游 `test/*.test.mjs` 文件名  
> 最后更新：2026-12-06

## 0. 口径

上游源码已清空，“与上游同形状”不可验证。本表只按三层锚点判定：

1. **OneBot v11 公开规范**：字段名、`post_type`、`message_type`、`notice_type`、`retcode`。
2. **本地 native 快照**：`third_party/openqq-native/*.cjs` 实际发出的帧，是唯一可读行为。
3. **上游测试文件名**：只当覆盖清单用，不猜内容。

“现状”列说的是 **Rust 侧有没有实现语义**，不是“能不能把 JSON 发出去”：

- ❌ 无实现，也没有调用方
- 🟡 只是拼 JSON 透传给外部 OneBot 或桥接，没有解析、校验、回执语义
- ✅ Rust 自己产生或消费该结构，有测试

## 1. Action

P0 = R2 必须过契约测试；P1 = R2 收尾；P2 = R3 之后。

| action | P | 现状 | 调用方 / 备注 |
|---|---|---|---|
| `send_private_msg` | P0 | 🟢 | 真发已接：outbox → transport → `data.message_id` 映射成整数；待真 QQ 实测 |
| `send_group_msg` | P0 | 🟢 | 同上 |
| `send_msg` | P0 | 🟢 | 同上；`message_type` 必填 |
| `delete_msg` | P0 | 🟢 | 整数 id → 原始 id + `openqq_ref`（桥接）/ `message_id`（WS）；待真 QQ 实测 |
| `get_login_info` | P0 | ✅ | HTTP/WS 都有；账号等桥接登录态接进来（R2） |
| `get_status` | P0 | ✅ | online / app_initialized / uptime_ms |
| `get_version_info` | P0 | ✅ | app_name=openqq-rs / protocol_version=v11 |
| `get_group_list` | P0 | 🟢 | 透传上游；桥接是否支持待真机 |
| `get_friend_list` | P0 | 🟢 | 同上 |
| `get_group_member_info` | P1 | 🟢 | 透传；`no_cache` 一并带过去 |
| `get_group_member_list` | P1 | 🟢 | 透传；`group_id` 必填 |
| `set_group_ban` | P0 | 🟢 | 透传；`duration` 默认 1800，0 = 解禁 |
| `set_group_whole_ban` | P1 | 🟢 | 透传；`enable` 默认 true |
| `set_group_kick` | P0 | 🟢 | 透传；`reject_add_request` 可选 |
| `set_group_leave` | P1 | 🟢 | 透传；`is_dismiss` 默认 false |
| `set_group_name` | P2 | 🟢 | 透传；`group_name` 非空、≤48 字由 native 校验 |
| `set_group_card` | P2 | 🟢 | 透传；`card` 可为空串 |
| `set_group_admin` | P2 | 🟢 | 透传；`enable` 默认 true |
| `set_group_special_title` | P2 | ❌ | 无 |
| `set_group_add_request` | P1 | 🟢 | 透传；`flag` 必须来自入群申请事件 |
| `set_friend_add_request` | P1 | 🟢 | 透传；`flag` 必须来自好友申请事件 |
| `get_msg` | P1 | 🟢 | 整数 id → `openqq_ref` 回查；真机返回完整消息 |
| `get_forward_msg` | P1 | 🟢 | 事件 forward 段带 `openqq_ref`，按 id 缓存；只支持本次运行收到的转发 |
| `send_group_forward_msg` | P1 | ❌ | native 无对应 action |
| `send_private_forward_msg` | P2 | ❌ | 无 |
| `get_friend_msg_history` | P2 | ❌ | 无 |
| `get_group_msg_history` | P2 | ❌ | 无 |
| `can_send_image` | P1 | ✅ | 能力探测直接回 `yes:true` |
| `can_send_record` | P1 | ✅ | 如实回 `yes:false`（语音段还没接媒体描述符） |
| `get_image` | P1 | 🟢 | 按 `file` / `file_id` 查 native 媒体缓存；真机按本地路径成功 |
| `get_record` | P2 | ❌ | 无 |
| `upload_group_file` | P1 | ❌ | native 无群文件接口 |
| `upload_private_file` | P2 | ❌ | 无 |
| `send_like` | P1 | 🟢 | 已进 OneBot dispatch：`user_id` + `times`（1..20），透传 native |
| `send_poke` | P1 | ❌ | 待实测上游是否支持 |
| `set_msg_emoji_like` | P2 | 🟢 | 整数 `message_id` → `openqq_ref`；仅群消息 |
| `get_stranger_info` | P2 | 🟢 | 透传；真机返回昵称/性别/年龄 |
| `get_group_info` | P2 | 🟢 | 透传；真机返回群名/人数 |
| `get_group_notice` | P2 | ❌ | 无 |
| `send_group_notice` | P2 | ❌ | 无 |
| `get_cookies` | P2 | ❌ | 空间能力走 `qzone-login`，不走 OneBot |
| `get_csrf_token` | P2 | ❌ | 同上 |
| `set_restart` | P2 | ❌ | 无 |
| `clean_cache` | P2 | ❌ | 无 |
| `.handle_quick_operation` | P2 | ❌ | 无 |

### 1.1 冻结的 10 个高频 action（R2 契约测试范围）

`send_private_msg`、`send_group_msg`、`send_msg`、`delete_msg`、`get_login_info`、`get_status`、`get_group_list`、`get_friend_list`、`get_group_member_list`、`set_group_ban`

其余 P0/P1 在 R2 收尾补齐；未实现的一律返回明确错误码，不静默丢。

## 2. 事件

| 事件 | 现状 | 备注 |
|---|---|---|
| `message.private` | ✅ | `onebot/event.rs` 生成；WS 通道保留原始段，桥接退化为单个 text 段 |
| `message.group` | ✅ | 同上 |
| `message_sent.private` / `.group` | ✅ | `self_id == user_id` 时发 `message_sent`，防外部 bot 自触发 |
| `notice.group_upload` | ✅ | native 产出后由桥接摊平透传 |
| `notice.group_admin` | ✅ | 同上 |
| `notice.group_decrease`（退群 / 被踢） | ✅ | 同上；被踢时 `sub_type=kick_me` |
| `notice.group_increase`（入群 / 邀请） | ✅ | 同上 |
| `notice.group_ban` | ✅ | 同上；`ban` / `lift_ban` |
| `notice.group_recall` | ✅ | 真机已验证：撤回后 WS 收到 1 条，群号/操作者为整数 |
| `notice.friend_recall` | ✅ | 同上 |
| `notice.friend_add` | ✅ | 同上 |
| `notice.notify.poke` | ✅ | 灰条 message 里的 `poke` 转成 `notify/poke`；待真机戳一下 |
| `notice.notify.honor` | 🟡 | native 以灰条 / 系统消息透传，未单独归类 |
| `notice.notify.lucky_king` | 🟡 | 同上 |
| `request.friend` | ✅ | native 产出后透传，`flag` 可直接回 `set_friend_add_request` |
| `request.group`（加群 / 邀请） | ✅ | 同上，`flag` 可直接回 `set_group_add_request` |
| `meta_event.lifecycle` | ✅ | WS 连上即发 `sub_type=connect`，带 `self_id` |
| `meta_event.heartbeat` | ✅ | 30 秒一次，带 `status` |

结论：消息、meta 已通，登录账号能从 `session_ready` / lifecycle 接上；WS 与桥接的 notice / request 都已摊平透传，群号 / QQ 号统一转整数。桥接侧还补了戳一戳（`notify/poke`），其余灰条 / 系统消息按 native 的 `notice_type` 原样透传。

## 3. 页面

| 上游页面 | Rust 落点 | 现状 | 缺口 |
|---|---|---|---|
| `messages` | `src/ui/chat.rs` | ✅ | 无 |
| `events` | `src/ui/events.rs` | ✅ | 事件分类展示可再细化 |
| `connections` | `src/ui/connect.rs` | ✅ | 无 |
| `settings` | `src/ui/settings.rs` | 🟡 | 字段未逐项对齐 |
| `account` | `src/ui/connect.rs` / `settings.rs` | 🟡 | 账号信息不完整 |
| `overview` | `src/ui/workbench.rs` | 🟡 | 信息台可替代，未对齐指标 |
| `logs` | `src/ui/workbench.rs` | ✅ | 支持关键词过滤与条数统计 |
| `ai` | `src/ui/persona.rs` | 🟡 | 只有人格提示词 |
| `image` | `src/ui/plugins.rs` + `plugins/draw.rs` | 🟡 | 未统一成页面 |
| `login` / `setup` | `qzone-login` + `packaging/installer` | 🟡 | 首次配置向导未对齐 |
| `actions` | — | ❌ | 动作目录页不存在 |
| `bot` | — | ❌ | bot 配置页不存在 |
| `blocks/editor` | — | ❌ | Blockly 编辑器，后置 |

## 4. 验收怎么打勾

- action：mock 客户端发请求 → 断言 `retcode`、`data` 字段、错误码；P0 全过才算 R2 完成。
- 事件：真实帧录成 `tests/fixtures/*.jsonl` 回放 → 断言事件 JSON 语义一致（字段顺序不敏感）。
- 页面：按上表逐项打勾，不要求像素一致。
- 未知项：标“待实测”，不进验收，等真机录帧后回填。

已跑通一次 mock 端到端（2026-12-06）：app 连 `tools/mock-onebot.cjs`，外部客户端打 OneBot 端口（测试用 6701）——`get_login_info` 拿到 self_id、`get_group_list` 两项、`send_group_msg` 返回上游 `message_id`、`delete_msg` 带 `openqq_ref`、`set_group_ban` 透传、`notice.group_increase` 推到 WS 客户端。未覆盖的仍是注入通道。

## 5. 待实测清单

以下只能靠真机或快照确认，先记着，不要当成已实现：

1. `send_poke` / `set_msg_emoji_like` 是否在上游 action 集里。
2. `notice.notify.*` 三个子类型的具体字段。
3. 合并转发的帧大小上限与超限错误形状。
4. 图片上传链路：本地路径 → 服务器 → `file` 字段，走哪一步。
5. `message_sent` 是否上游也会发（决定要不要做自发回显）。
