# 上游 OpenQQ 原项目 Rust 重写交接

> 状态：R2 已完成，当前运行与交接细节见 [HANDOVER-R2.md](HANDOVER-R2.md)  
> 最后更新：2026-12-06  
> 适用仓库：`CAMUNVS/openqq-rs`  
> 上游：`feijx3/OpenQQ`（AGPL-3.0-or-later）  
> 当前分支：`upstream-parity`（不要直接在 `native-clean` 或 0.3 主线上做）  
> 相关文档：[HANDOVER-R2.md](HANDOVER-R2.md)、[HANDOVER.md](HANDOVER.md)、[HANDOVER-0.4.md](HANDOVER-0.4.md)、[docs/qqbridge-protocol.md](docs/qqbridge-protocol.md)、[docs/onebot-parity.md](docs/onebot-parity.md)

## 0. 一句话

把上游 OpenQQ 的 **Node 后端 + React WebUI + C++/JS QQ 注入层**，按产品行为迁移成 Rust 单进程桌面端；不是逐文件翻译，OneBot v11 兼容和 QQ 注入能力必须保留，native 注入层允许保留最小 C++/JS shim。

---

## 1. 先看结论

1. **上游源码已经没了。** 上游在 2026-11-30 提交 `9b94a3a`（"chore: keep empty repository shell"）清空源码；GitHub 上还能看到目录和文件名，但抽查 `package.json`、`src/main.mjs`、`docs/bot.md` 都是 0 字节，只有 README 留了 74 字节公告。不要假装还能读到上游实现。
2. **本地唯一的上游源码是 `third_party/openqq-native/`。** 这是清空前的 `native/` 快照，包含 C++、`.cjs` 和预编译 `bin/`；有本地改动，逐条登记在 `third_party/openqq-native/UPSTREAM.md`。它只覆盖注入层，不是完整上游。
3. **当前 openqq-rs 不是“上游完整重写”。** 已经完成的是 Rust 宿主、cpui 原生 UI、QQ 命名管道桥接、OneBot **客户端**、插件框架、LLM、打包；上游的 OneBot **服务端**、action catalog、bot block 引擎、MCP/quick/SDK 等还没有 parity。
4. **最大的缺口不是 UI，是协议层和 bot 引擎。** `src/ws.rs` 现在是“连别人的 OneBot 实现”，上游 `src/onebot.mjs` 按仓库描述和命名是“自己提供 OneBot 服务”。两者方向相反，不能混为一谈。
5. **0.4 native 独立是其中一条线，不是全部。** 0.4 解决“不再依赖上游 native”；上游完整重写还要解决 OneBot 服务端、动作层、bot 引擎、页面 parity。建议把完整重写单独叫 0.5 轨道，避免和 0.4 的发布节奏打架。
6. **不要复制上游代码。** AGPL 允许参考，但本项目目标是独立实现；需要对照时只读旧 tag / 快照，新增代码放自有目录，改动按 AGPL 登记。
7. **边界已定（2026-12-06）：独立项目，不依赖上游仓库和上游二进制。** 除 QQ 进程内注入层（`bootstrap.cpp` + `hook.js`）保留外，其余全部自有 Rust 实现；进程外 launcher 用 Rust；AGPL 与署名不动。见 §2。

---

## 2. 重写边界

目标平台固定：Windows 10/11，x64，单账号，QQ NT。

### 2.1 一句话边界

独立项目的意思是：**不依赖上游仓库、不依赖上游二进制、不依赖上游 Node 后端**；不是“每个文件都用 Rust”。

全都用 Rust 做不到，唯一的例外是 QQ 进程内的注入层——它跑在 QQ 自己的 Electron 里，只能用 C++/JS shim。这部分保留，其余全部自有 Rust 实现。

| 层 | 处理 | 语言 | 理由 |
|---|---|---|---|
| QQ 进程内：`bootstrap.cpp`、`hook.js`、`hook.def` | 保留 | C++ / JS | 必须在 Electron 的 V8 / N-API 环境里执行；换 Rust 只是换个写法，风险更大 |
| QQ 进程外：launcher | 改写 | Rust | 只是定位、spawn、注入、收尸，`windows-rs` 够用；见 §2.3 |
| 宿主 / 协议 / bot / 媒体 / UI | 改写 | Rust | 见 §2.2 与 §3 |
| `LICENSE`、`NOTICE`、`third_party/openqq-native/UPSTREAM.md` | 保留 | — | AGPL 合规，不删不改 |
| `third_party/openqq-native/` | 保留 | C++ / JS | 唯一可读的上游行为参考；只读，不复制进 `src/` |
| `vendor/cpui` | 保留 | Rust | 视觉体系已完成，重写没有收益 |

### 2.2 改写范围（按层）

| 层 | 范围 | Rust 落点 | 阶段 |
|---|---|---|---|
| 协议 | OneBot v11 服务端、action、catalog、消息段 / CQ 码 | `src/onebot/`、`src/message/` | R1 / R2 |
| 宿主 | 装配、配置、id 映射、日志、输入、首次配置、SDK、快捷操作 | `src/app/`、`src/config/`、`src/store.rs`、`src/ui/` | R1–R4，逐步从 `main.rs` 拆出 |
| bot | `trigger → template → blocks → interpreter → limits`，加 persona / memory / ai / image / api | `src/bot/` | R3 |
| 媒体 / 网络 | media、image-action、network、mcp | `src/media/`、`src/net/`、`src/mcp/` | R2 / R3 |
| UI | 上游 14 个页面 | `src/ui/` | R4，补 `actions`、`bot`、`blocks/editor` |
| 注入（进程外） | launcher | `native/launcher/` | 0.4 M2 |

逐文件的“已有 / 部分 / 未做”仍以 §3 的盘点表为准，本节只定归属。

### 2.3 launcher 用 Rust（2026-12-06 决定）

`native/launcher/` 还没开始写，正好一次到位，不必再写 `launch.cpp`。

- 只做四件事：定位 QQ 安装路径与进程、`CreateProcess` 拉起、注入 bootstrap DLL、等退出并收尸。
- 失败按 stage 返回：`locate` / `spawn` / `inject` / `handshake`，直接进 Rust 日志和 UI 提示，和 `qqbridge` 的 stage 对齐。
- 不承载业务：不读配置、不发消息、不碰事件。
- 收益：`native/` 只剩一个 DLL 和一份 js，构建链去掉 CMake 那一套（DLL 本身仍要 MSVC 编），安装包不用带 VC 运行库。

### 2.4 AGPL 表述（固定口径）

- 许可证不动：AGPL-3.0-or-later，`LICENSE` / `NOTICE` 原样保留。
- `third_party/openqq-native/` 不删、不改、不挪；本地改动继续登记在 `UPSTREAM.md`。
- 新增代码独立实现；需要对照时只读快照，不复制进 `src/`。
- 对外统一说法：**“独立实现；`third_party` 部分为上游 native 快照的衍生，按 AGPL 发布。”** 不承诺“与上游代码完全无关”。
- 发版必须带完整源码包和上述三个文件。

### 2.5 完成判定（看行为，不看语言）

1. 外部 OneBot v11 客户端连上来，事件与 action 符合规范（对照 §6.1）。
2. 进程里除 QQ 自身运行时 + `bootstrap` / `hook` 外，**没有第二套 Node 后端**。
3. 上游 WebUI 的主要页面都有对应原生页面，不是空壳（逐页见 R4）。
4. 上游 `test/*.test.mjs` 的文件名清单能逐项对上（清单见 §3.4），未知项标“待实测”，不混进验收。
5. 未实现的 action / 能力返回明确错误码或 stage，不静默丢。
6. 安装包不含 `third_party/openqq-native` 和上游二进制；AGPL 源码包完整。
7. 干净 Windows 机器按文档可重建；7 天挂机 / 100 条连续收发通过。

### 2.6 不做

- 不做跨平台；注入层和帧节奏都绑 Win32。
- 不做多账号（至少第一版不做，仍按现有逻辑明确报错）。
- 不做纯 Rust 的**进程内**注入，也不引入 `napi-rs` 重写 hook。
- 不复制上游 Web 技术栈（React 等），UI 用 cpui 重画。
- 不把绕过平台风控 / 云控当作功能目标；只做稳定性、错误提示、测试白名单。
- 不保证 QQ 大版本永久兼容；用能力探测和版本矩阵，失败给可读错误。

---

## 3. 上游目录地图

> 说明：以下“职责”来自文件名、现有文档和本地 native 快照；上游源码内容已清空，标“待实测”的地方不要当成已确认行为。

### 3.1 后端与协议

| 上游路径 | 职责（按命名 / 文档推断） | Rust 落点 | 现状 |
|---|---|---|---|
| `src/main.mjs` | 进程入口、生命周期、模块装配 | `src/main.rs` / `src/app/` | 🟡 部分 |
| `src/onebot.mjs` | OneBot v11 协议层（按仓库描述/命名推断为服务端：HTTP / WS、事件、action） | `src/onebot/`（新建） | ❌ 未开始；当前 `src/ws.rs` 是客户端 |
| `src/actions.mjs` | OneBot action 实现 | `src/onebot/actions.rs` | ❌ |
| `src/action-catalog.mjs` | action 元数据 / 能力目录 | `src/onebot/catalog.rs` | ❌ |
| `src/segments.mjs` | 消息段与 CQ 码互转 | `src/message/segment.rs`、`src/message/cq.rs` | 🟡 现有插件有段结构，未收口 |
| `src/qq.mjs` | QQ 侧连接 / 会话 / 发送 | `src/transport/qqbridge.rs` | 🟡 桥接可用，自有 native 未闭环 |
| `src/ipc.mjs` | 宿主与注入层 IPC | `src/transport/qqbridge.rs` | 🟡 命名管道已有，协议 v1 草案 |
| `src/media.mjs` | 图片 / 语音 / 文件等媒体处理 | `src/media/`（新建） | 🟡 `imgtool.rs`、插件 draw 只覆盖一部分 |
| `src/image-action.mjs` | 图片动作（生成 / 发送） | `src/media/image_action.rs` | 🟡 插件里有生图，未统一 |
| `src/network.mjs` | 代理、HTTP、下载 | `src/net/`（新建）或 `plugins/net.rs` | 🟡 零散 |
| `src/config.mjs` | 配置读写、校验 | `src/config/` + `util.rs` | 🟡 `settings.json` / `plugins.json` 已有 |
| `src/env.mjs` | 运行目录、环境变量 | `src/util.rs::app_dir` | ✅ 已有 |
| `src/idstore.mjs` | QQ 号 / uid / 群号映射 | `src/store.rs` | 🟡 有 SQLite，未做完整映射 |
| `src/mcp.mjs` | MCP 工具 / 外部能力接入 | `src/mcp/`（新建） | ❌ |
| `src/quick.mjs` | 快捷操作 / 命令面板 | `src/ui/workbench.rs` | 🟡 启动器已有，未对齐 |
| `src/console.mjs` | 控制台 / 日志 | `src/logs.rs`、`src/ui/workbench.rs` | 🟡 |
| `src/input.mjs` | 输入处理 | `src/ui/chat.rs` | 🟡 |
| `src/setup.mjs` | 首次配置 / 安装向导 | `packaging/installer` + `src/ui/settings.rs` | 🟡 安装器有，配置向导未对齐 |
| `src/sdk.mjs` / `sdk.d.ts` | 插件 SDK / 类型声明 | `src/plugins/` + 文档 | 🟡 自有插件 trait，未做兼容层 |
| `src/webui.mjs` | WebUI 服务 / 静态资源 | `src/ui/` | ✅ 已改为原生 UI |

### 3.2 bot 引擎

| 上游路径 | 职责（按命名 / 文档推断） | Rust 落点 | 现状 |
|---|---|---|---|
| `src/bot/engine.mjs` | bot 运行时 / 调度 | `src/bot/engine.rs` | ❌ |
| `src/bot/compile.mjs` | block / 脚本编译 | `src/bot/compile.rs` | ❌ |
| `src/bot/interpreter.mjs` | 解释执行 | `src/bot/interpreter.rs` | ❌ |
| `src/bot/blocks.mjs` | block 定义 / 编解码 | `src/bot/blocks.rs` | ❌ |
| `src/bot/templates.mjs` | 回复模板 | `src/bot/templates.rs` | ❌ |
| `src/bot/trigger.mjs` | 触发条件 | `src/bot/trigger.rs` | 🟡 插件命令/唤醒有类似逻辑 |
| `src/bot/persona.mjs` | 人格 | `src/ui/persona.rs` + `src/llm.rs` | 🟡 只有人格提示词，不是 bot 人格引擎 |
| `src/bot/memory.mjs` | 记忆 | `src/plugins/memory.rs` | 🟡 插件级，未进引擎 |
| `src/bot/ai.mjs` | AI 调用 / 提示词 | `src/llm.rs` | 🟡 单轮/有限历史，未对齐上游 |
| `src/bot/image.mjs` | bot 生图 | `src/plugins/draw.rs` | 🟡 |
| `src/bot/api.mjs` | bot 对外 API | 待定 | ❌ |
| `src/bot/store.mjs` | bot 配置 / 状态存储 | `src/store.rs` | 🟡 |
| `src/bot/limits.mjs` | 频率 / 资源限制 | 待定 | ❌ |
| `src/bot/ads.mjs` | 广告 / 推广 block | 不建议进核心 | ❌ |

**建议**：不要一上来复刻 Blockly 编辑器。先把 `trigger → template → action` 这条最小执行链做成 Rust 原生 DSL，能导入上游导出的配置；Blockly 可视化后做。

### 3.3 UI

| 上游路径 | 页面 / 组件 | Rust 落点 | 现状 |
|---|---|---|---|
| `ui/pages/messages.tsx` | 消息 | `src/ui/chat.rs` | ✅ |
| `ui/pages/events.tsx` | 事件流 | `src/ui/events.rs` | ✅ |
| `ui/pages/connections.tsx` | 连接 | `src/ui/connect.rs` | ✅ |
| `ui/pages/settings.tsx` | 设置 | `src/ui/settings.rs` | 🟡 |
| `ui/pages/account.tsx` | 账号 | `src/ui/settings.rs` / `connect.rs` | 🟡 |
| `ui/pages/overview.tsx` | 概览 | `src/ui/workbench.rs` | 🟡 信息台可替代 |
| `ui/pages/logs.tsx` | 日志 | `src/ui/workbench.rs` | 🟡 |
| `ui/pages/actions.tsx` | 动作目录 | 待建 | ❌ |
| `ui/pages/bot.tsx` | bot 配置 | 待建 | ❌ |
| `ui/pages/ai.tsx` | AI 配置 | `src/ui/persona.rs` 部分 | 🟡 |
| `ui/pages/image.tsx` | 图片 / 生图 | `src/ui/plugins.rs` 部分 | 🟡 |
| `ui/pages/login.tsx` / `setup.tsx` | 登录 / 首次配置 | `qzone-login` + installer | 🟡 |
| `ui/components/*` | 通用组件 | `vendor/cpui` + `src/ui` | ✅ 视觉体系已重做 |
| `ui/blocks/editor.ts` | block 编辑器 | 待建 | ❌ |
| `web/index.html` / `setup.html` | Web 入口 | 原生 UI / 安装器 | ✅ 已替换 |

### 3.4 native 与测试

| 上游路径 | 职责 | Rust / 自有落点 | 现状 |
|---|---|---|---|
| `native/launch.cpp` | 找 QQ、注入 DLL、收尸 | `native/launcher/` | ❌ 0.4 M2 剩余 |
| `native/bootstrap.cpp` | N-API env、加载 hook | `native/bootstrap/` | ✅ 靶场通过 |
| `native/*.cjs` | QQ 进程内 hook、事件、动作 | `native/hook/hook.js` | 🟡 只有最小 hello/ready |
| `native/CMakeLists.txt` | native 构建 | `native/CMakeLists.txt` | ✅ |
| `test/*.test.mjs` | 上游行为测试 | `tests/` + mock | ❌ 内容已丢失，只能按文件名重建 |
| `docs/*.md` | 上游文档 | 本仓库 `docs/` | ❌ 内容已丢失 |
| `config/openqq.example.json` | 配置样例 | `settings.example.json` | 🟡 字段不同 |

上游 `test/` 目录里的文件名可以作为 parity checklist：`actions`、`admin`、`bot-ai`、`bot-api`、`bot-blockly`、`bot-compile`、`bot-engine`、`bot-image`、`bot-interpreter`、`bot-memory`、`config`、`console`、`events`、`extended-actions`、`forward-reply`、`generate-image`、`http`、`ipc`、`media`、`more-actions`、`native-bootstrap`、`network`、`poke`、`protocol`、`sdk-mcp`、`security-portability`、`send-segments`、`session`、`ui`、`webui`。

---

## 4. 当前 Rust 实现盘点

| 路径 | 职责 | 与上游的关系 | 状态 |
|---|---|---|---|
| `src/main.rs` | `OpenQq` 状态、页面路由、事件循环、LLM 调度 | 对应上游 `main` + 部分 UI | ✅ 可运行，体量大 |
| `src/transport/qqbridge.rs` | 命名管道、注入器拉起、帧转换、action 回执 | 对应 `qq.mjs` / `ipc.mjs` | 🟡 旧 native 可用，自有 native 未闭环 |
| `src/ws.rs` | OneBot v11 **正向 WS 客户端** | 与上游 `onebot.mjs` 方向相反 | 🟡 连外部 OneBot 实现（NapCat / LLOneBot 等） |
| `src/plugins/` | 插件 host、配置 schema、内置插件 | 对应部分 bot 引擎 / SDK | 🟡 只注册三个内置插件 |
| `src/ui/` | 消息、事件、人格、插件、设置、工作台 | 对应上游 `ui/pages` | 🟡 主要页面有，未逐页 parity |
| `src/llm.rs` | OpenAI 兼容调用 | 对应 `bot/ai.mjs` | 🟡 多轮上下文有限 |
| `src/store.rs` | SQLite / 事件 / 记忆 | 对应 `idstore` / `bot/store` | 🟡 |
| `src/util.rs` | 路径、截断、时间、原子写 | 对应 `env` / `config` 基础 | ✅ |
| `native/` | 自有 bootstrap + hook + 靶场 | 对应上游 `native/` | 🟡 M2 半程，缺 launcher |
| `qzone-login/` | WebView2 扫码登录 / cookie | 上游空间能力 | ✅ 独立小工具 |
| `packaging/` | 安装器、便携包、校验和 | 上游 scripts / docker | ✅ |
| `vendor/cpui` | CPU 光栅 UI fork | 上游 WebUI 的替代 | ✅ 不要重写 |

**当前最重要的认知**：这个仓库已经是一个可用的“QQ 桌面客户端 + 桥接器”，但不是“上游 OpenQQ 的完整服务端替代”。如果只做桌面客户端，`onebot.mjs` 和 `bot/*` 可以不重写；如果目标是替代上游，它们是主线。

---

## 5. 目标架构

```text
openqq-rs/
  src/
    main.rs                 # 只做装配和生命周期
    app/
      state.rs              # OpenQq 状态
      event_loop.rs         # 事件分发
    config/
      mod.rs                # settings / plugins / 迁移
    onebot/
      mod.rs
      server.rs             # HTTP + WS 服务端
      http.rs               # /get_status、/send_msg 等
      ws.rs                 # 正向 / 反向 WS
      event.rs              # 事件 JSON
      actions.rs            # action 实现
      catalog.rs            # 能力目录
    message/
      segment.rs            # 消息段
      cq.rs                 # CQ 码
    transport/
      mod.rs                # Transport trait / 两槽位
      qqbridge.rs           # QQ 命名管道
      onebot_client.rs      # 可选：连外部 OneBot
    bot/
      engine.rs
      trigger.rs
      persona.rs
      memory.rs
      blocks.rs
      templates.rs
      interpreter.rs
      limits.rs
    media/
    store/
    net/
    mcp/
    ui/
  native/
    launcher/               # Rust（windows-rs），进程外注入
    bootstrap/              # C++ / N-API，保留
    hook/                   # JS，保留
  docs/
```

### 5.1 两种连接模式

**模式 A：现状（OneBot 客户端）**

```text
外部 OneBot 服务端（NapCat / LLOneBot 等）
        ▲  OneBot v11 正向 WS
        │
  src/ws.rs  ──►  统一事件总线  ──►  UI / 插件 / LLM
```

**模式 B：上游 parity（OneBot 服务端）**

```text
外部机器人 / WebUI 客户端
        ▲  OneBot v11 HTTP / WS
        │
  src/onebot/  ──►  统一事件总线  ──►  UI / 插件 / LLM
        │  action
        ▼
  transport::qqbridge  ──命名管道──  QQ 进程内 hook
        │
        ▼
      QQ NT
```

两种模式可以共存，但**不能把 `src/ws.rs` 当服务端**：它只是连别人的 OneBot 实现。重写上游要补的是模式 B。UI 和插件只依赖统一事件总线，不直接判断“走 WS 还是走桥接”。

当前 `src/ws.rs` 是模式 A 的客户端；`src/onebot/` 还不存在。`transport::qqbridge` 是模式 B 的下半段，模式 A 不经过它。

### 5.2 关键设计约束

- **OneBot v11 是外部契约**：字段名、`post_type`、`message_type`、`notice_type`、`retcode` 不要随手改；要加扩展就加字段，不改旧字段语义。
- **内部事件与 OneBot 事件分离**：QQ hook 的原始帧先转内部 `Event`，再由 `onebot` 层序列化；不要让 UI 直接吃 QQ 原始 JSON。
- **动作走 catalog**：每个 action 声明参数、权限、能力、降级行为；未实现的动作返回明确错误，不静默丢。
- **bot 引擎与插件分层**：插件是 Rust trait；bot 引擎是配置驱动的执行器。两者都调 action，不直接碰管道。
- **native 只做传输**：注入层不承载业务逻辑；空间发说说等优先搬 Rust HTTP。

---

## 6. 兼容契约

### 6.1 OneBot v11 最小 action 集

第一版至少覆盖：

- 发送：`send_private_msg`、`send_group_msg`、`send_msg`
- 消息：`delete_msg`、`get_msg`、`get_forward_msg`、`send_group_forward_msg`
- 信息：`get_login_info`、`get_status`、`get_version_info`、`get_group_list`、`get_friend_list`、`get_group_member_info`、`get_group_member_list`
- 管理：`set_group_ban`、`set_group_kick`、`set_group_leave`、`set_group_name`、`set_group_add_request`、`set_friend_add_request`
- 媒体：`can_send_image`、`can_send_record`、`get_image`、`get_record`、`upload_group_file`
- 互动：`set_msg_emoji_like`、`send_poke`（按上游 test 文件名推测，待实测）

> 不要一次全做。先冻结 10 个最高频 action，写契约测试，再扩。

### 6.2 消息段

必须支持：`text`、`image`、`at`、`reply`、`face`、`record`、`video`、`file`、`forward`、`json`/`xml` 卡片（至少透传）。

约束：

- CQ 码转义/反转义要有单测。
- `at` 要区分 `@我`、`@全体`、`@某人`。
- 图片发送要定义上传链路；不能只发本地路径。
- 合并转发要限制帧大小，超 1 MiB 要明确失败。

### 6.3 native 管道

以 `docs/qqbridge-protocol.md` 为准：

- newline-delimited JSON，UTF-8，单帧 1 MiB。
- `hello` / `session_ready` / `message` / `event` / `action` / `action_result`。
- token 校验，30 秒未连入判失败。
- 错误带 `stage`：`spawn` / `inject` / `handshake` / `framing` / `session` / `action`。
- 单账号；断线不自动重连，手动重挂。

### 6.4 配置

- 当前 `settings.json` / `plugins.json` 可以继续用。
- 上游 `config/openqq.example.json` 的字段不要直接照搬；写一个 **导入器**，识别不了就报错，不静默忽略。
- API Key 不明文回显；测试白名单不能丢。

---

## 7. 迁移阶段

| 阶段 | 目标 | 交付 | 验收 | 依赖 |
|---|---|---|---|---|
| R0 盘点 | 冻结范围 | 本文件 + action/页面 parity 表 | 每个上游模块有“做/不做/替代”结论 | 无 |
| R1 OneBot 服务端骨架 | 能连、能收事件、能回 status | `src/onebot/` HTTP + WS + event bus | 用 `websocat` / 测试客户端完成 `get_status`、`get_version_info` | 无 |
| R2 动作与消息段 | 能发文本、图片、@、撤回 | actions + segment + media | 10 个高频 action 契约测试全过；CQ 码 roundtrip | R1 |
| R3 bot 引擎 | 配置驱动的最小执行链 | `trigger → template → action` | 3 个典型 bot 配置迁移成功；错误可读 | R2 |
| R4 UI parity | 页面功能对齐 | 缺失页面 / 组件 | 页面清单逐项打勾；不要求像素一致 | R1–R3 |
| R5 native 闭环 | 自有注入跑通 | launcher + hook + 动作 parity | 0.4 M3/M4 验收表 | 0.4 M2 |
| R6 发布 | 可重建、可升级 | 安装包 + 源码包 + 文档 | 干净机器构建；AGPL 完整；7 天 soak | R1–R5 |

### 7.1 版本建议

- **0.4**：继续 native 独立，不等待完整重写。
- **0.5**：上游 parity 轨道。R1/R2 可以先做，不依赖 0.4 完成。
- 不建议把完整重写塞进 0.4；否则 native 和协议层会互相拖。

### 7.2 第一批任务（按顺序）

1. 建 `upstream-parity` 分支，不改 `main` / `native-clean` 的未提交改动。
2. 写 `docs/onebot-parity.md`：action、事件、页面三张表，每项标“已有 / 部分 / 未做”。
3. 在 `src/onebot/` 起最小 HTTP 服务，只实现 `get_status`、`get_version_info`、`get_login_info`。
4. 把 `src/ws.rs` 的帧解析抽成 `message::Event`，让服务端和客户端共用。
5. ~~实现 `send_private_msg` / `send_group_msg` 的 dry-run~~ **已完成**：参数校验 + 消息段 + 回执，无通道时自动 dry-run。
6. ~~接 `transport` 真发~~ **已接且已脱离 UI 帧**：OneBot → outbox → `onebot-outbox` 独立泵 → 桥接 / WS，`data.message_id` 回传并映射成整数 id；窗口最小化也照常收发。下一步在真 QQ 上录 20 条真实帧做 replay fixture。
7. ~~再扩 action~~ **已补 P0**：`delete_msg`、群 / 好友列表、群成员、禁言 / 全员禁言 / 踢人（后几项透传上游，桥接 v1 协议已列）。
8. 下一步：补 notice / request 事件（入群、撤回、戳一戳），再做真机录帧回填「待实测」；不要先做 Blockly 编辑器。
9. **2026-12-06 真机复验结论**：`挂接 QQ` → `test_user` 登录后 app 本身不退出；此前多次「登录后消失」是启动壳（前台 PowerShell / explorer `start`）回收子进程，不是 panic（stderr 为空、Application 日志无崩溃、exit log 无记录）。真机测试脚本必须用**后台父进程保活**启动 app。已在保活下完成最小化收发、notice 去重、端口重启复验。

---

## 8. 测试矩阵

### 8.1 单元 / 契约

- CQ 码转义、消息段 roundtrip。
- `loose_i64`：数字、字符串、浮点、越界。
- 事件 JSON：私聊、群聊、戳一戳、撤回、入群、好友请求。
- action 参数校验：缺字段、类型错、目标不存在。
- 配置迁移：旧 `settings.json`、上游配置导入、坏 JSON。

### 8.2 回放

- 用真实 QQ 帧录制 `tests/fixtures/*.jsonl`，回放驱动 `onebot` 层。
- 黄金输出：同一输入帧 → 同一事件 JSON；字段顺序不敏感，语义敏感。
- 不把真实 QQ 号、群号、Cookie、Key 写进 fixture。

### 8.3 集成

- mock OneBot 客户端连服务端：收事件、发 action、收回执。
- mock QQ hook：命名管道 hello / ready / message / action_result。
- 断线、超时、超长帧、非法 JSON、并发 32 动作。
- 安装 / 卸载 / 覆盖安装；配置保留。

### 8.4 真机

- 独立测试号 + VM 快照；不在主号上试注入。
- 文本、图片、@、撤回、禁言、踢人、群/好友列表、合并转发。
- 连续 100 条；7 天挂机；QQ 重启后手动重挂。
- QQ 未安装、版本不匹配、QQ 已运行、注入被拒。

**2026-12-06 实测记录**：
- 已通：挂接拉起 QQ → `test_user` 登录 → `get_login_info` 10000001；`get_group_list` / `get_friend_list` / `get_group_member_list`；文本群发 / 私聊；`delete_msg`；`notice.group_recall`；群管被 QQ 拒绝时错误码正确透传。
- 已修：图片 / @ / 引用消息段；notice 4 帧重复；入站事件桥接线程直推；6700 TIME_WAIT 重绑；出站 action 独立泵；HTTP `POST /send_group_msg` 顶层参数。
- 最小化实测：窗口最小化后 `send_group_msg` 返回 `retcode 0`、`message_id 1`；`delete_msg` 返回 0；bridge 原始帧录到 3 条同 key recall，OneBot WS 只收到 **1 条** `notice.group_recall`。
- 图片实测：`image` 段补 `openqq_media`（kind/path/name/size/width/height/format）后，`send_group_msg` 返回 `retcode 0`、`msgId 7790240024758115276`；`reply` 段补 `openqq_ref` 后发送成功，`at` 段发送成功，三条测试消息均已撤回。
- 入站段实测：用历史真实桥接帧（`tests/fixtures/bridge-inbound.jsonl`）跑 `convert`，图片路径、@ uid、引用 msgId 都正确产出；`cargo test` 174 passed。
- `message_sent`：桥接 API 主动发送成功后由 OneBot 服务端补发 `post_type=message_sent`，用同一整数 `message_id` 去重；真机已用 WS 记录器确认收到。
- 图片源：本地路径、`http(s)` URL、`base64://` 与 `data:image/...;base64,` 都支持（URL 先下到临时文件再探针，上限 32 MiB）；本地 HTTP 与两种 base64 都已真机发图成功并撤回。
- 新增动作真机：`get_group_info` 返回 `测试群A` 13/200；`get_stranger_info` 返回 `测试用户`；`set_msg_emoji_like` 给测试消息加表情回应返回 0；`can_send_image` 回 `yes`；`get_msg` 把整数 id 还原成 `openqq_ref` 并返回完整消息；`get_image` 按本地路径返回 5842 字节。`get_forward_msg` 用单元测试覆盖，真机还没造出合并转发；`set_group_card` / `set_group_name` / `set_group_add_request` 只做请求形状单测。
- 通知：真机发图后撤回，WS 记录到 `message_sent` 与 `notice.group_recall`（群号/操作者均为整数）；桥接的 notice / request 已摊平透传，戳一戳转 `notify/poke` 由单测覆盖。
- 昵称：`session_ready` 不带昵称，登录后自动查一次 `get_group_member_info` 回填；真机 `get_login_info` 已返回 `test_user`。
- 重启实测：停旧进程后新进程立即监听 6700（`Get-NetTCPConnection` OwnedProcess = 新 PID）。测试实例现在由 Windows 计划任务 `OpenQQRSParity` 运行 `run-home/keep-alive.cmd` 保活，避免工具会话回收父进程时把 app 一起带走。
- UI 收尾：连接页显示 OneBot HTTP/WS 服务端地址与监听状态；工作台日志页支持关键词过滤和条数统计。
- 待复验：入站图片 / @ / 引用还没有第二个账号发真消息；`notice.notify.poke` 还没真机戳一下。
- 备注：app 需由常驻父进程保活；前台启动壳退出会带走子进程。

---

## 9. 风险与坑

| 风险 | 影响 | 应对 |
|---|---|---|
| 上游源码已清空 | 无法确认行为，容易凭文件名瞎猜 | 只按本地 native 快照、现有文档、实测和 OneBot 标准写；未知项标“待实测” |
| 把 OneBot 客户端当服务端 | 以为“已经兼容”，实际外部机器人连不上 | 明确 `src/ws.rs` 是客户端；服务端另起 `src/onebot/` |
| bot DSL 兼容不可能一步到位 | 老配置迁移失败，用户流失 | 先做导入器 + 最小执行链；不承诺 100% block 兼容 |
| QQ 注入脆弱 | 版本更新即失效 | 能力探测、版本矩阵、失败 stage、测试号 |
| UI 范围失控 | 重写变成重做设计 | 页面 parity 表；先用现有 cpui 组件，不追求像素一致 |
| AGPL 合规 | 源码不完整 / 复制争议 | 保留 LICENSE、NOTICE、UPSTREAM.md；新代码独立实现；发布带源码 |
| 配置写盘竞态 | 设置丢失 | 继续用原子写；关键保存要有可验证回执 |
| 测试数据泄露 | QQ 号 / Key / Cookie 外泄 | fixture 脱敏；日志默认掩码 |
| 0.4 与 0.5 互相拖 | 两个版本都发不出 | 分分支、分里程碑；0.4 不被 0.5 阻塞 |

---

## 10. 接手第一天

### 10.1 读什么

1. `README.md`：产品定位、构建、两种连接方式。
2. `HANDOVER.md` §4：QQ 桥接启动流程和五个历史坑。
3. `HANDOVER-0.4.md`：native 独立的 M1/M2 现状。
4. `docs/qqbridge-protocol.md`：帧、握手、错误 stage。
5. `src/transport/qqbridge.rs` 的 `convert()`、`src/main.rs` 的 `maybe_llm_reply()` / `enqueue_text()`。
6. `src/plugins/` 的 trait 和配置 schema，别先读 UI。

### 10.2 跑什么

```powershell
# 基线（不要先改代码）
cargo test --release

# 出包
powershell -File packaging\build-release.ps1 -Version 0.5.0

# mock 链路
node tools\mock-onebot.cjs
node tools\mock-llm.cjs
```

当前 `native-clean` 有未提交的插件/管理员改动；先确认这些改动归属，不要直接 `git add -A`。

### 10.3 不要做什么

- 不要复制 `third_party/openqq-native` 的代码到 `src/`。
- 不要重写 `vendor/cpui`；帧节奏和动效是独立话题。
- 不要先做 Blockly 编辑器；先做执行链。
- 不要把 OneBot 服务端和 QQ 桥接混成一个模块。
- 不要在真实主号上试注入；用测试号和 VM 快照。
- 不要为了“防云控”加规避逻辑；只做稳定性、错误提示、白名单。

---

## 11. 开放决策（需要拍板）

1. ~~**产品目标**~~ **已定（2026-12-06）：替代上游完整服务端，同时保留桌面端形态。** 脱离上游仓库独立开发，`onebot.mjs`、`bot/*` 是主线，按 R1–R6 做；0.4 仍先交付 native 独立，不被 0.5 阻塞。
2. **bot 引擎**：兼容上游 block 配置，还是用 Rust 原生 DSL 替代？
   - 建议：先导入器 + 最小执行链，Blockly 后置；不承诺 100% 兼容。
3. **WebUI**：只保留原生 cpui，还是同时提供浏览器访问？
   - 建议：原生优先；浏览器 WebUI 不作为 0.5 门槛。
4. **配置格式**：直接兼容上游 `openqq.example.json`，还是只做导入？
   - 建议：导入，不直接双写；避免两套配置互相踩。
5. ~~**native 实现**~~ **已定（2026-12-06）：进程内保留 C++/JS shim；进程外 launcher 用 Rust（windows-rs）重写；不采用 `napi-rs`，不做纯 Rust 注入。** 见 §2.3。
6. **版本号**：0.5 还是 1.0？
   - 建议：0.5 作为 parity 轨道，1.0 等 OneBot 服务端 + bot 引擎 + native 全部验收后再打。

---

## 12. 完成定义

- [ ] `upstream-parity` 分支有 action / 事件 / 页面三张 parity 表。
- [ ] OneBot v11 服务端可被外部客户端连接，`get_status` / `send_msg` 可用。
- [ ] 10 个高频 action 契约测试通过；未实现 action 有明确错误。
- [ ] 消息段 / CQ 码 roundtrip 测试通过。
- [ ] 最小 bot 执行链可迁移 3 个典型配置。
- [ ] 上游主要页面有对应原生页面，不是空壳。
- [ ] 自有 native launcher 跑通文本、图片、@、撤回、禁言、踢人、群/好友列表、合并转发。
- [ ] 安装包不含 `third_party/openqq-native` 和上游二进制。
- [ ] 干净 Windows 机器按文档可重建；AGPL 源码包完整。
- [ ] 7 天挂机 / 100 条连续收发通过。

---

## 附录 A：上游文件清单（按目录）

```text
src/
  main.mjs  onebot.mjs  actions.mjs  action-catalog.mjs  segments.mjs
  qq.mjs  ipc.mjs  media.mjs  image-action.mjs  network.mjs
  config.mjs  env.mjs  idstore.mjs  mcp.mjs  quick.mjs  console.mjs
  input.mjs  setup.mjs  sdk.mjs  sdk.d.ts  webui.mjs
  bot/
    engine.mjs  compile.mjs  interpreter.mjs  blocks.mjs  templates.mjs
    trigger.mjs  persona.mjs  memory.mjs  ai.mjs  image.mjs  api.mjs
    store.mjs  limits.mjs  ads.mjs

ui/
  main.tsx  build.mjs  format.mjs  styles.css  theme.css
  pages/    account  actions  ai  bot  connections  events  image
            login  logs  messages  overview  settings  setup
  components/  bot/  shell/  ui/  activity-chart  brand  entry
               json-view  metric-card  nav  page  save-bar  segments
               status  stream-toolbar
  blocks/editor.ts

web/
  index.html  setup.html  logo.svg

native/
  CMakeLists.txt  launch.cpp  bootstrap.cpp  bootstrap.hpp
  session.cjs  actions.cjs  admin.cjs  common.cjs  cq.cjs
  elements.cjs  events.cjs  extended.cjs  system.cjs
  launch_linux.cpp  bootstrap_linux.cpp

config/openqq.example.json
docs/actions.md  bot.md  connect.md  docker.md  events.md  local-client.md
test/*.test.mjs（文件名见 §3.4）
```

## 附录 B：本地参考资料

- `README.md`：项目定位、构建、两种连接方式。
- `HANDOVER.md`：现有 Rust 宿主、UI、桥接、插件、LLM 的详细交接。
- `HANDOVER-0.4.md`：native 独立 M1/M2、协议、里程碑、风险。
- `docs/qqbridge-protocol.md`：帧、握手、错误 stage、能力表。
- `docs/onebot-parity.md`：action / 事件 / 页面三张表，R0 验收底稿。
- `third_party/openqq-native/UPSTREAM.md`：上游快照来源、AGPL、本地改动登记。
- `third_party/openqq-native/*.cjs`：唯一可直接读的上游 native 行为参考。
- `src/transport/qqbridge.rs`：现有 Rust 侧帧转换和 action 回执。
- `src/plugins/`：现有插件 trait、配置 schema、内置插件。
- `src/ui/`：现有页面实现和 cpui 用法。

## 附录 C：上游链接

- 上游仓库：<https://github.com/feijx3/OpenQQ>
- 上游清空提交：`9b94a3a`（"chore: keep empty repository shell"，2026-11-30）
- 本仓库：<https://github.com/CAMUNVS/openqq-rs>
- 0.4 native 文档：`HANDOVER-0.4.md`
- qqbridge 协议：`docs/qqbridge-protocol.md`
