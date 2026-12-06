# RustQQ 交接文档

> 一个用 Rust 重写的 QQ 机器人桌面客户端。替代上游 [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ) 的 WebUI：
> 上游是 Node + 浏览器页面，这一版是**纯原生单进程**——C++ 注入 QQ NT → 命名管道 → Rust 宿主 → CPU 光栅界面直接画在窗口里。
>
> 最后更新：2026-12-05（补充上游重写入口；正文仍以 2026-12-02 审计版为主）。审计清单见 `OPEN-SOURCE-CHECKLIST.md`（不入库）。
>
> **0.4 native 独立计划见 [HANDOVER-0.4.md](HANDOVER-0.4.md)**（2026-12-04）。
>
> **上游 OpenQQ 原项目 Rust 重写交接见 [HANDOVER-UPSTREAM-RUST.md](HANDOVER-UPSTREAM-RUST.md)**（2026-12-05）。

---

## 1. 一句话架构

```
┌─────────────────────────────────────────────────────────────────┐
│ rustqq.exe  (Rust, 单进程主程序)                              │
│                                                                 │
│  ┌──────────────┐   ┌──────────────┐   ┌──────────────────────┐ │
│  │ 界面 cpui     │   │ 插件流水线    │   │ 大模型 llm.rs        │ │
│  │ CPU 光栅 60Hz │   │ plugins.rs   │   │ ureq 独立线程        │ │
│  └──────┬───────┘   └──────┬───────┘   └──────────┬───────────┘ │
│         │ mpsc + Waker 唤醒重绘                   │             │
│  ┌──────┴───────────────────┴──────────────────────┴──────────┐  │
│  │ 统一事件层 ws::UiEvent（Message / Event / Status）          │  │
│  └──────┬────────────────────────────────────┬────────────────┘  │
│         │ 通道 A：OneBot v11 正向 WS         │ 通道 B：QQ 桥接    │
│         │ tokio-tungstenite                  │ 命名管道           │
└─────────┼────────────────────────────────────┼──────────────────┘
          │                                    │
   ws://127.0.0.1:8080              \\.\pipe\openqq-<随机16字节>
   （NapCat / LLOneBot 等）                     │
                                    ┌──────────┴───────────┐
                                    │ openqq-launch.exe    │ 注入器（C++）
                                    │ openqq-bootstrap.dll │ 载荷（C++）
                                    │ session.cjs          │ QQ 进程内脚本
                                    └──────────┬───────────┘
                                               │ 注入
                                        ┌──────┴──────┐
                                        │ QQ NT 9.9.38│
                                        └─────────────┘
```

两条收发通道**并行存在**，发送时优先走桥接（`bridge_tx`），桥接未连接再退回 WS（`ws cmd_tx`）。界面层不区分数据来源。

---

## 2. 目录与模块

| 路径 | 行数 | 职责 |
|---|---|---|
| `src/main.rs` | 1511 | 应用状态 `OpenQq`、六个页面（消息/事件流/插件/人格/连接/设置）、动效时间轴 `Anim`、LLM 调度与门控、消息/事件入列裁剪 |
| `src/bridge.rs` | 512 | QQ 桥接：环境检查 → 起管道 → 拉起注入器 → 帧转换 `convert()` → 下发 action；注入器子进程收尸 `reap()` |
| `src/ws.rs` | 338 | OneBot v11 正向 WS 客户端，`UiEvent` 定义、`WsCmd` 下发、断线消息缓存补发 |
| `src/plugins.rs` | 479 | 插件 trait + 三个内置插件（关键词回复 / 入群欢迎 / 统计），JSON 持久化 |
| `src/scroll.rs` | 260 | 消息区滚动：时间常数指数逼近（TAU=0.085s）、吸底跟随、回到底部 |
| `src/util.rs` | 120 | **公共工具**：`clip` 字符截断 / `fmt_time` 北京时间 / `app_dir` 运行期目录 / `native_paths` 注入器定位 / `write_file_async` 原子写盘；带单测 |
| `src/llm.rs` | 103 | 大模型调用：阻塞 HTTPS，`spawn` 独立线程，回包经 mpsc + Waker 回 UI |
| `vendor/cpui`、`vendor/cpui-render` | — | **本地补丁 fork**：帧节奏锁定 + 分阶段计时插桩（见 §6），改动清单在 `NOTICE` |
| `third_party/openqq-native` | — | 上游注入层：`launch.cpp` / `bootstrap.cpp` / `session.cjs` / `actions.cjs` 等 |
| `assets/` | — | `icon.svg` / `icon-rq.svg`（README / 安装包图形源）、`app.ico`、`icon-256.rgba`（窗口图标） |
| `tools/` | — | mock 服务与 GUI 测试脚本 |
| `packaging/` | — | 出包：`build-release.ps1` 一把出 zip + 安装包；`installer/` 是安装器源码；`快速开始.txt` 随包分发 |

`main.rs` 体量偏大，是刻意的：cpui 是即时模式 UI，页面函数直接读写 `&mut self`，拆模块反而要到处传状态。若要重构，优先抽「插件页 / 人格页 / 设置页」到 `src/ui/`（纯界面，不碰跨模块状态）。

**单测**：`cargo test` 跑 9 个纯函数测试（util 3 + bridge 5 + plugins 1），覆盖历史 bug 记录里的四个坑：字符串 uin、@判定、self.uin 位置、中文截断。

---

## 3. 构建与运行

### 3.1 依赖

- Rust（edition 2024，需 1.85+）
- VS 2022 BuildTools（提供 MSVC 链接器与 `rc.exe`）或 LLVM（`clang-cl` + `llvm-rc`）
- CMake（只在需要重新编译 `third_party/openqq-native` 时用）

`cargo` 未加入 PATH，推荐经 VsDevCmd 启动；没有 VS 时 `build.rs` 会退回 LLVM 的 `llvm-rc.exe` 嵌入图标：

```powershell
cmd /c "`"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\Common7\Tools\VsDevCmd.bat`" -arch=amd64 -host_arch=amd64 >nul 2>&1 && cd /d <项目根> && `"%USERPROFILE%\.cargo\bin\cargo.exe`" build"
```

产物：`target\debug\rustqq.exe`。**整个 `target\debug` 目录拷到任意位置都能跑**——build.rs 会把注入器资源拷到产物旁 `native\`，运行期按「exe 旁」解析，不烧编译期路径。

### 3.2 debug 配置（重要）

`Cargo.toml` 里给 debug 开了优化：

```toml
[profile.dev]
opt-level = 2
[profile.dev.package."*"]
opt-level = 3
```

**不要删。** cpui 是 CPU 光栅逐像素绘制，debug 不优化时每帧 30ms+，60Hz 帧节奏直接崩，观感是"动效掉帧"——这是本项目最容易踩的坑之一（见 §6）。release 另有 `strip = true`（剥调试信息，避免源码路径泄露）。

### 3.3 运行与配置

直接双击 exe。配置写 **exe 旁**的 `settings.json` / `plugins.json`（可用 `OPENQQ_HOME` 改目录），首次使用复制 `settings.example.json` 并填自己的 Key。

### 3.4 打包与分发

```powershell
powershell -File packaging\build-release.ps1 -Version 0.1.0
```

产出在 `dist/`：`RustQQ-<v>-win64-portable.zip`（≈3.3MB）、`RustQQ-Setup-<v>.exe`（≈12.4MB）、`SHA256SUMS.txt`。

**安装器为什么自己写**（`packaging/installer/`）：机器上没有 Inno Setup / NSIS；更关键的是
本程序把配置写在 exe 旁，装到 `Program Files` 会被 UAC 虚拟化，用户改设置永远存不上。

界面**复用主程序的 cpui**（`[patch.crates-io]` 指向 `vendor/`，和本体同一份渲染器与主题），
所以安装器的观感、字体、圆角、动效与本体一致，不是系统 MessageBox 那种弹窗。

结构（两个 bin + 共享 lib）：

| 文件 | 作用 |
|---|---|
| `src/lib.rs` / `ops.rs` | 安装/卸载步骤、目录校验（盘根/系统目录/用户目录拒绝，Program Files 警告） |
| `src/shell.rs` | 已知文件夹（`SHGetKnownFolderPath`）、快捷方式、卸载注册表项、PS 调用 |
| `src/ui_kit.rs` | 与本体一致的视觉组件（顶栏、卡片、0.26s easeOutCubic 上浮） |
| `src/bin/setup.rs` | 安装向导：位置 + 浏览文件夹 + 三个勾选 + 进度 + 完成 |
| `src/bin/uninstaller.rs` | 卸载器：独立小程序 2.2MB（不再是复制整个安装包） |

要点：

- 载荷用 `build.rs` 生成 `include_bytes!` 表嵌进 exe，单文件、无需解压器
- **构建顺序不能反**：先 `--bin rustqq-uninstaller`，再 `--bin rustqq-setup` ——
  安装器在构建期把卸载器 exe 嵌进去；没编出来就退化成「复制安装器自身」
- `build.rs` 自己去找 Windows SDK 的 `rc.exe`（v0.1.0 直接依赖 PATH，没开 VS DevShell 时
  静默失败，发布出去的包没有图标也没有版本信息）
- **卸载只删已知文件**（`ops::BUNDLED`）再删空目录，绝不 `Remove-Item -Recurse` 整个目录 ——
  安装位置是用户选的，万一选到桌面或盘根，递归删就是灾难
- 覆盖安装**不覆盖**已有 `settings.json` / `plugins.json`
- 自删用 PowerShell 轮询进程是否退出（**别改回 `cmd /c ping` 或 `Start-Sleep` 猜时长**：
  前者被安全策略拦，后者窗口开久一点就删不掉）
- 界面布局：按钮放在内容末尾而不是固定底栏 —— 固定底栏那次因为窗口高度写死、
  内容一高就把按钮挤出可视区

参数：`--silent` 静默、`--dir <路径>` 指定目录、`--desktop` 加桌面图标、`--no-launch` 装完不启动、
`--uninstall` 卸载、`--keep-config` 卸载时保留配置。

**注意**：`packaging/*.txt` 被 `.gitignore` 的 `*.txt` 误伤，已用 `!packaging/*.txt` 开例外；
`build-release.ps1` 带 UTF-8 BOM（PS 5.1 无 BOM 会把中文注释读成乱码并报语法错）。

---

## 4. QQ 桥接（核心，最需要理解的部分）

### 4.1 启动流程

1. `inspect_qq()` 校验目录：`QQ.exe` 存在、`versions\config.json` 能读到 `curVersion`、`versions\<cur>\resources\app\wrapper.node` 存在。
2. 生成随机管道名 `\\.\pipe\openqq-<hex>` 与 token（`RandomState` 熵），`first_pipe_instance(true)` 建服务端。
3. 以 `CREATE_NO_WINDOW` 拉起 `openqq-launch.exe`，**stdin 必须保持打开**——关掉会触发它的取消逻辑。
4. launch.exe 注入 `openqq-bootstrap.dll` 到 QQ 进程，bootstrap 用 `require` 加载 `session.cjs`，把 `{pipe, token}` 传进去。
5. `session.cjs` 连接命名管道，发 `hello` 握手，之后双向 newline-delimited JSON。
6. 宿主侧每轮 `connect()` 接受连接，读行 → `convert()` 转 `UiEvent` → 送界面。

注入器资源定位顺序（`util::native_paths()`）：`OPENQQ_NATIVE_DIR` → exe 旁 `native\` → exe 旁 `third_party\openqq-native\`（开发态兜底）。

### 4.2 协议

- **事件帧**（QQ → 宿主）：`{type:'message'|'event'|'hello', ...}`
  - message：`{self:{uin,uid}, message:{chatType, peerUin, senderUin, sendNickName, sendMemberName, msgTime, elements[]}}`
  - element：`{type:'text', textElement:{content, atType, atUid}}`、图片/语音/表情等
  - event：`{type, time, group_id?, user_id?, peerUin?, ...}`
- **动作**（宿主 → QQ）：`{action:'send_msg', params:{message_type, group_id|user_id, message}}`，回 `{status:'ok'|'failed', retcode, data}`。

### 4.3 五个已经踩过的坑（都已修，别再踩回去）

| # | 坑 | 现象 | 修法 |
|---|---|---|---|
| 1 | QQ 内部接口的 uin/群号/时间戳是**字符串** | 群号解析成 `0`，发送目标变「群 0」，`actions.cjs` 的 `Number.isSafeInteger` 校验直接拒，消息**静默发不出去** | `loose_i64()` 宽松解析 Number/String/浮点 |
| 2 | 自己的 uin 在顶层 `self:{uin}`，不在 `message.selfUin` | 无法过滤自己发的消息，会自问自答 | 取 `self.uin` 兜底 |
| 3 | `action_result` 没有等待方时被丢弃 | 发送失败毫无提示 | `status != ok` 且无等待方时上抛「QQ 发送失败: …」 |
| 4 | QQ 自身往 stdout 打 `[AudioFoundation][INFO][AudioRender]…` | 事件流被原生日志刷屏，真实事件看不见 | 过滤含 `[INFO]/[WARN]/[ERROR]/[DEBUG]` 的行 |
| 5 | `@` 判定 | 群里 @机器人 不触发回复（只认 CQ 码和人格名） | `elements_text` 用 `atUid == self_uin` 标 `[@我]`，`atType==1` 标 `[@全体]` |

另有一条早期坑：**`String::truncate` 按字节截断，中文必 panic**（2/3 概率切在字符边界外）。全项目截断统一用 `util::clip`，禁止回退。

### 4.4 挂接的硬约束

- **必须先完全退出 QQ**（含后台进程），由本程序拉起再注入。QQ 已在跑时挂接会一直停在「注入器已启动，等待 QQ 挂接…」。
- 管道生命周期绑定宿主进程：**程序重启后必须重新挂接**，旧 QQ 进程里的 shim 已经连不上死管道了。QQ 内 shim 断线即销毁（`session.cjs:212`），**不做自动重连**——重试无意义。
- 依赖 QQ NT 版本内部结构（验证版本 9.9.38-54985）。QQ 升级后可能整体失效。

---

## 5. 大模型与插件

### 5.1 大模型（`llm.rs`）

- 协议：OpenAI 兼容 `POST {base}/chat/completions`，`Authorization: Bearer {key}`。
- `system` = 当前人格提示词全文；`user` = 对方这条消息；**单轮，无历史上下文**（这是当前最大限制）。
- `ureq` + rustls，阻塞式，跑在独立线程；回包经 `mpsc` + `Waker.wake()` 回 UI 线程，**绝不阻塞渲染**。注意 `ureq` 不读系统代理，连境外接口需自备中转。
- 回复经 `enqueue_text` 排队发回原会话（**返回值只是"排上队没有"，不是"对方收到没有"**），同时入消息流（署名人格名）与事件流（`llm.request` / `llm.reply` / `llm.error` 带目标）。

接话门控（`maybe_llm_reply`）：

| 条件 | 行为 |
|---|---|
| 私聊 | 全回 |
| 群聊 | 仅当消息含人格名 / `[CQ:at` / `[@我]`（人格名为空**绝不触发**——`contains("")` 恒真是个历史坑） |
| 同会话 2s 冷却 | 丢请求，防回显连环 |
| `llm_key` 为空 | 直接跳过，零开销 |

### 5.2 插件（`plugins.rs`）

`Plugin` trait：`on_message(&MsgCtx, text) -> Vec<String>`，返回即待发回复。

内置三个：
- `keyword-reply`：规则表命中即回，`reply_once` 控制是否只回一次
- `welcome`：入群欢迎语，精确匹配 `notice.group_increase` + `{user}` 占位替换（**仅 WS 通道触发**，桥接未映射入群事件）
- `stats`：收发计数，持久化到 `plugins.json`

新增插件：实现 trait → 在 `PluginHost::default()` 注册 → 在 `plugins.json` 加同名段。

---

## 6. 渲染与帧节奏（"总是有一丝小卡顿"的根因）

### 6.1 现象与结论

用户反馈滚动/切页"总有一下顿"。实测：不锁帧时绘制帧率 72~84fps、帧步距 12~14ms，而屏幕是 60Hz——**持续错拍**，视觉上就是细微抖动。不是某处代码慢，是节奏问题。

### 6.2 修法

`vendor/cpui-render/src/present/soft.rs` 的 `wait_vblank()`：

- 用 16.667ms 时间格对齐；`timeBeginPeriod(1)` 把 sleep 精度提到 1ms，睡到格点前再 present。
- 超时的帧**不补帧**，直接重新起格（避免积压后连甩）。
- ❌ 试过 `DwmFlush()` 等垂直同步：变成 27/40ms 交替抖动，**更差，已弃用**。别再改回去。

实测结果：帧步距从 `.27.40.27.39` 乱跳 → `.17.18.17.18.18…` 稳定一条直线（`sw-after.txt`）。

### 6.3 动效原则

- 所有动效**按真实时间推进**，不是按帧数：`Anim` 固定 0.32s easeOutCubic；切页上浮 `APPEAR_SEC=0.26`；滚动缓动 TAU=0.085s 指数逼近。
- 用户明确要求"帧数多、级数连续"，宁可时长稍长，也不要跳变。
- 表单展开高度 330（300 会裁掉保存按钮）。

---

## 7. 配置与数据

### 7.1 `settings.json`（exe 旁；`OPENQQ_HOME` 可改）

| 字段 | 说明 |
|---|---|
| `persona_name` | 当前人格名（也是群聊点名判定的关键词） |
| `persona_prompt` | 人格提示词全文，直接作 system |
| `llm_base` / `llm_key` / `llm_model` | OpenAI 兼容端点、Key、模型名（Key 在界面默认掩码，点「显示 Key」才明文） |
| `custom_presets` | `[{name, prompt}, …]` 自定义人格（JSON 对象数组，不是二元组） |

写盘走 `util::write_file_async`：后台线程 + 写 `xxx.tmp` 再 rename，**原子**；`load` 失败上状态栏「settings.json 解析失败」，不再静默。

### 7.2 `plugins.json`（同目录）

`{plugins: {<name>: {enabled, ...插件自有字段}}}`。同样原子写。

### 7.3 内存上限

消息与事件流各留最近 **2000** 条（`MESSAGE_CAP` / `EVENT_CAP`，入列裁剪），长跑内存不无限涨。

---

## 8. 调试开关与验证方法

| 开关 | 作用 |
|---|---|
| `OPENQQ_FPS=1` | 每秒汇总 fps / 最慢帧 / 慢帧数，>40ms 单独打 GAP 行（`frames.log`） |
| `OPENQQ_FPS=2` | 追加逐帧间隔 |
| `OPENQQ_TRACE=1` | cpui 分阶段计时（frame/pass/present）写 `cpui-trace.log`，平时零开销 |
| `OPENQQ_WS_URL` / `OPENQQ_WS_TOKEN` | 启动即自动连接 |
| `OPENQQ_PAGE` | 启动页：`messages`/`events`/`plugins`/`persona`/`connections`/`settings` |
| `OPENQQ_HOME` / `OPENQQ_NATIVE_DIR` | 覆盖配置目录 / 注入器资源目录 |

mock 服务（`tools/`，需 Node 22）：

```powershell
npm i ws                     # mock-onebot 依赖，只需一次
node tools\mock-onebot.cjs   # WS 18080，群 20002/20003，好友 10001/10002，send_msg 后 1s 回「收到：…」
node tools\mock-llm.cjs      # HTTP 18081，OpenAI 兼容，用来验证大模型链路不花真钱
```

`tools/test-*.ps1` 是 GUI 自动化模板（取窗口矩形 → 点击 → 截图 + 读探针数据；路径按脚本自身位置推导，仓库拷到哪都能跑）。注意两个 pwsh 7 的坑：`GetWindowRect` 走 C# 静态方法返回 `int[]`；脚本内 `function` 里用 `$script:` 取不到顶层变量，变量必须内联。

---

## 9. 已知问题 / 技术债（审计后现状）

已修（2026-12-02 审计修复轮）：路径烧死、中文截断 panic、消息/事件无上限、配置非原子写、静默失败、管道 token 熵不足、群聊空人格名刷屏、WS 断线丢消息、注入器子进程泄漏、纯数字昵称误学、Key 明文显示、零测试。逐条明细见 `OPEN-SOURCE-CHECKLIST.md`（内部文档，不入库）。

仍存在，按优先级：

1. **大模型单轮无上下文**——每轮只发人格提示词 + 当前这句，机器人不记事。要改就在 `OpenQq` 里维护每会话短期历史窗口。
2. **发送只支持纯文本**——图片/语音收到只显示 `[图片]` 占位，不能发富媒体。`elements.cjs` 已有图片解析基础，差的是一条上传链路。
3. **插件页是四宫格空壳**（用户指定设计，SLOTS:8 预留）——三个内置插件后台照跑但界面关不掉。待按用户拍板的样式重做（审计清单 A2 有参考骨架，用户明确本轮不做）。
4. **`@` 判定靠文本标记**（`[@我]`）而非结构化字段，昵称里带 `[` 之类的脏数据可能误判。
5. **两条通道并存**，WS 那条在没用 NapCat 时永远连不上（`os error 10061` 就是它）。可考虑做成"二选一"的选择器，减少误解。
6. **无自动重连桥接**——QQ 崩了/重登后需手动再点「挂接 QQ」（shim 断线即销毁，自动重试无意义，刻意不修）。
7. **`welcome` 插件仅 WS 通道触发**——桥接侧入群事件未映射。
8. **群名依赖学习**——只会显示收到过消息的群名，否则是「群 <号>」。
9. **`main.rs` 1511 行**——可拆 `src/ui/`（插件页/人格页/设置页），与插件页重做一起做最省事。
10. **`vendor/cpui` 是 fork**——上游发版要手动合并补丁；理想是把帧节奏锁定提上游 PR。

---

## 10. 开源状态（2026-12-02）

已就绪：`LICENSE`（AGPL-3.0 官方全文）、`NOTICE`（上游署名 + 非官方声明 + Apache-2.0 修改声明）、`README.md`（首屏声明非官方重写与上游已清空的事实）、`.gitignore`、`.gitattributes`、`settings.example.json`、
`third_party/openqq-native/UPSTREAM.md`（来源快照与改动登记表）。
整仓 AGPL-3.0-or-later（因 `third_party/openqq-native` 同协议，理由在清单 G 节）。

**已发布**：https://github.com/CAMUNVS/rustqq （10 个模块化 commit，默认分支 `main`）。
旧 DeepSeek Key 已吊销，本地 `settings.json` 里也已清空。

发布后仍剩 1 件：**真机发消息验收**——QQ 登录 → 群里 @机器人 → 消息真的进群（收消息已验通）。

---

## 11. 验证清单（改完代码怎么算通）

1. `cargo build` 无 error 无 warning；`cargo test` 9 个全过。
2. 双击启动，六个页面都能进，动效不跳变。
3. `OPENQQ_FPS=1` 跑起来，滚动时 `frames.log` 里帧步距稳定 16~18ms。
4. mock 链路：起 `mock-onebot.cjs`，设置页填 `ws://127.0.0.1:18080` 连接 → 发消息 → 1s 后收到「收到：…」。
5. 大模型链路：起 `mock-llm.cjs`，Base 填 `http://127.0.0.1:18081/v1`，Key 随意 → 私聊发一句 → 事件流出现 `llm.request` → `llm.reply`。
6. 可移植性：`target\debug` 整目录拷到别处双击，不报任何开发者本机的源码路径错（如 `C:\Users\<你>\...`）。
7. 真机：完全退出 QQ → 设置页「挂接 QQ」 → QQ 登录 → 群里 @机器人 → 消息真的发进群。失败时看状态栏是否给出「QQ 发送失败: …」。

---

## 12. 接手建议

先看 `bridge.rs` 的 `convert()` 和 `main.rs` 的 `maybe_llm_reply()` + `enqueue_text()`——这三处串起了"收 → 判 → 发"的主干，其余都是界面。公共易错点都收在 `util.rs`（截断/时间/路径/写盘），新代码用它别自己造。动效与帧节奏是独立话题，没坏就别碰 `vendor/`。

当前进度：全链路已跑通（桥接收发、LLM 端到端、60Hz 帧节奏）；开源材料齐备，差 Key 吊销、真机发消息验收、推仓库三步。
