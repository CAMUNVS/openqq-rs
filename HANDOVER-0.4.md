# OpenQQ-rs 0.4 交接文档：native 独立

> 状态：M1 已完成；M2 进行中（靶场通过，注入器未做）  
> 最后更新：2026-12-04  
> 目标版本：0.4  
> 适用范围：`native-clean` 分支；0.3 主线不受影响

## 0. 一句话

保留 QQ 注入，保留 AGPL；把 `third_party/openqq-native` 整套 C++ / JS / 预编译二进制换成自有实现，Rust 宿主、界面和插件层尽量不动。

## 1. 决策记录

- **不脱离 QQ 注入**：QQ NT 注入仍是产品能力的一部分，0.4 不改成 OneBot-only。
- **不改许可证**：继续 AGPL-3.0-or-later；不洗历史、不换仓库、不加非商业限制。
- **不阻塞 0.3**：0.3 继续用现有 bridge 发布；native 替换在 `native-clean` 分支并行推进。
- **不重写 UI / 插件**：替换 native 时保持现有事件与动作语义，避免界面和插件跟着大改。
- **不把空间功能留在 hook**：空间发说说 / 删 / 评 / 转逐步搬到 Rust HTTP，复用 `qzone-login` 的 cookie。
- **不复制上游代码**：虽然 AGPL 允许参考，但目标是代码独立；新目录只放自有实现。
- **不用 LiteLoader / NapCat 做 0.4 的宿主**：避免把依赖从 OpenQQ 换成另一个第三方注入层；0.3 继续用现有 bridge，0.4 直接上自有 native。

## 2. 现状与耦合点

当前 0.2.4.1 的链路：

```text
openqq-rs.exe (Rust)
  ├─ OneBot v11 正向 WS
  └─ QQ 桥接
       ├─ openqq-launch.exe      C++ 注入器
       ├─ openqq-bootstrap.dll   C++ N-API bootstrap
       └─ session.cjs            QQ 进程内 hook
```

主要耦合文件：

| 位置 | 作用 | 0.4 处理 |
|---|---|---|
| `third_party/openqq-native/` | 上游 AGPL 快照：C++、JS、`bin/` 预编译产物 | 整个目录移出构建与安装包，旧 tag 留档 |
| `src/bridge.rs` | 校验 QQ 目录、建命名管道、拉起注入器、帧转换、下发 action | 收口为 `Transport` 实现，重命名为 `qqbridge` |
| `src/util.rs` | `native_paths()` 定位注入器资源 | 改为定位自有 `native/` |
| `src/main.rs` | `bridge_tx` 优先于 OneBot；多处直接判断 | 改为依赖 `Transport` 抽象，不再散落判断 |
| `src/ui/settings.rs` | “挂接 QQ”与 native 路径检查 | 保留入口，改为自有资源提示 |
| `build.rs` | 把 `native/` 拷到产物旁 | 改为拷自有构建产物 |
| `packaging/` | 安装器嵌入 `dist/pkg`，随包带 native | 只嵌自有 native；补 CMake / 源码包 |
| `qzone-login/` | 独立扫码窗口，保存 cookie | 保留，不属于 OpenQQ native |

当前硬约束（0.4 仍然成立）：

- 必须先完全退出 QQ，再由本程序拉起并注入。
- 管道生命周期绑定宿主进程；程序重启后需要重新挂接。
- 依赖 QQ NT 内部结构；当前验证版本 `9.9.38-54985`。
- 单账号；多账号仍报错。

## 3. 目标架构

```text
openqq-rs.exe
  ├─ OneBot WS（保持不变）
  └─ qqbridge transport
       ├─ qqbridge-launch.exe     自有注入器
       ├─ qqbridge-hook.dll       自有 N-API bootstrap
       └─ hook.js                 自有 session hook / 事件 / 动作
```

建议目录：

```text
native/
  CMakeLists.txt
  launcher/        # 找 QQ、校验版本、注入 DLL、收尸
  bootstrap/       # N-API 环境捕获、加载 hook.js
  hook/            # session hook、事件转换、动作处理
  bin/             # 构建产物，不入库
src/transport/
  mod.rs           # Transport trait / 选择逻辑
  qqbridge.rs      # 命名管道、协议、帧转换
docs/
  qqbridge-protocol.md
```

命名统一换成自有命名，避免和上游混淆：

- `openqq-launch.exe` → `qqbridge-launch.exe`
- `openqq-bootstrap.dll` → `qqbridge-hook.dll`
- `OpenQQBootstrap` → `QqBridgeBootstrap`
- `__openqq_hook` → `__qqbridge_hook`
- `\\.\pipe\openqq-*` → `\\.\pipe\qqbridge-*`

## 4. 协议与接口

第一版建议**沿用现有 newline-delimited JSON 语义**，降低 Rust 侧改动；只加版本和能力握手。

基本帧：

- `hello`：`token`、`protocol_version`、`app_version`、`qq_version`、`pid`
- `session_ready`：`self_id`、`services`
- `message`：保持现有 `self` / `message` / `elements` 结构
- `event`：保持现有 `type` / `time` / `group_id` / `user_id` 等字段
- `action`：`{id, request:{action, params}}`
- `action_result`：`{id, response:{status, retcode, data, message}}`

约束：

- 单帧上限 1 MiB；超限断开并记录。
- 管道名随机 16 字节；token 随机；首帧校验，不通过直接断开。
- 动作 ID 32 位十六进制；并发上限 32。
- 所有错误带 `stage`，方便定位是注入、握手、会话 hook 还是动作层。
- 能力握手返回 `capabilities`；不支持的动作用显式失败回执，不静默丢。

Rust 侧只暴露一个 `Transport`：

```rust
trait Transport {
    fn send_action(&self, request: Value, reply: Option<ReplyTarget>);
    fn shutdown(&self);
}
```

UI 和插件不再直接判断 `bridge_tx` / `cmd_tx`，由 transport 层决定走 QQ 桥接还是 OneBot。

## 5. 里程碑

| 里程碑 | 目标时间 | 交付 | 验收 |
|---|---|---|---|
| M1 摘依赖 ✅ | 2026-12 | `native-clean` 分支；`Transport` 抽象；构建/打包移除 `third_party` | `cargo build` / `cargo test` 通过；安装包不含 OpenQQ 源码或二进制；无 native 时能启动并提示 |
| M2 注入靶场 🟡 | 2027-01 上 | 自有 launcher + bootstrap + CMake；Electron/N-API 测试靶 | 能加载 DLL、拿到 N-API env、完成 hello/ready 往返；失败有 stage 日志 |
| M3 QQ 文本闭环 | 2027-01 下 | 自有 `hook.js`；QQ 测试号 | `session_ready`、收消息、发文本；连续 100 条无崩溃；断线可恢复 |
| M4 动作 parity | 2027-02–03 | 图片、@、撤回、禁言、踢人、群/好友列表、合并转发；空间动作搬 Rust | 功能对照表全过；未支持动作有明确降级提示 |
| M5 发布 | 2027-04 | 源码构建进 CI；AGPL 源码包；安装包；0.4 Release | 干净机器可重建 native；安装/卸载通过；7 天 soak 通过 |

对外只报三个门：

- **0.4-alpha**：M1 完成，能脱钩构建。
- **0.4-beta**：M2 + M3 完成，自有注入跑通文本收发。
- **0.4**：M4 + M5 完成，功能和发布都齐。

时间是目标，不是承诺；QQ 大版本更新可能让 M3 / M4 顺延。

### 5.1 M1 落地记录（2026-12-04）

改了什么：

- `src/bridge.rs` → `src/transport/qqbridge.rs`（`git mv`，历史保留），新增 `src/transport/mod.rs`。
- `OpenQq` 的 `bridge_tx` / `cmd_tx` 两个字段合并成 `tx: Transport`，原来 10 处「谁有值发谁」的判断收成 4 处调用。
- `build.rs` 只拷 `native/bin`（exe/dll）与 `native/hook`（js/json），且每次构建先清空 `target/<profile>/native`——0.3 时代残留的上游二进制不清掉会被当成新产物打进包。
- `packaging/build-release.ps1`：`native` 缺失不再导致出包失败；新增硬门，载荷里出现 `openqq-launch.exe` / `session.cjs` 这类上游文件名或 `third_party/` 直接抛错。
- `util::native_paths()` 去掉 `third_party` 回退，改找 `native/bin/qqbridge-launch.exe`、`native/bin/qqbridge-hook.dll`、`native/hook/hook.js`，缺了返回可读错误。
- 新增 `docs/qqbridge-protocol.md`：帧、握手、错误 `stage`、能力表、待定项。

与原方案的偏差（都要在 M2 之前记住）：

- **`Transport` 是两槽位结构体，不是 §4 的单个 `trait`**：先连 WS 再挂 QQ 时，原行为是两条通道同时活着（桥接优先、WS 事件照收）。三态枚举会丢掉「WS 还在连」这个事实，插件心跳的 `link_up` 判断也会跟着变。两个 `Option` 槽位 + 内部优先级，既收掉了散落判断，也保住了原语义；`send_action` / `shutdown` 的对外形状与 §4 一致。
- **发消息用 `send_message(mtype, id, 桥接载荷闭包, WS 载荷闭包)`**：两条通道载荷形状不同（段数组要生成图片描述符、WS 要 CQ 码且桥接侧有文件 IO），闭包保证只构造真正走的那份。
- **管道前缀 `openqq-` → `qqbridge-`、`__openqq_exports` → `__qqbridge_exports` 推迟到 M2**：这两处必须 Rust 和 hook 同改，M1 单改直接连不上。§3 的命名统一在 M2 与 native 一起落。
- **`third_party/openqq-native` 目录暂留但已脱钩**：不参与构建、不进安装包，按 §2「移出构建与安装包」处理；物理删除放到 0.4 发布前（旧 tag 已留档）。

验收：

- `cargo build --release` 通过；`cargo test --release` 93 passed（新增 `transport` 3 个单测）。
- 无 native 时 release exe 正常启动（settings 页启动后存活，窗口句柄有效）；点「挂接 QQ」走 `native_paths()` 错误分支，状态栏说明缺 native。
- `0.4.0-alpha` 包跑通 `packaging/build-release.ps1`，上游文件硬门未命中。

### 5.2 M2 靶场记录（2026-12-04）

结论：**env 捕获这一关过了**——宿主是 Electron，DLL 用 `process.dlopen` 加载。**真注入（launcher）还没做**，所以 M2 只能算半程。

- 新增 `native/`：`CMakeLists.txt` + `build.ps1` + `bootstrap/bootstrap.cpp` + `hook/hook.js` + `range/`（Electron 靶场）。
- `qqbridge-hook.dll` 145 KB，`/MT` 静态运行库；**不链 `node.lib`、不用 `node_api.h`**，`napi_*` 按符号名从宿主模块动态解析（先主模块，再扫已加载模块）。好处是构建机不需要 Node 头文件，同一份 DLL 能进任意宿主。
- 靶场实测（`native/range`，退出码 0）：`stage=env`（打印 env 指针）→ `stage=api` → `stage=hook` → `stage=hook_started` → `stage=hook_connected` → `hello ok` → `session_ready ok` → `stage=action`（这行是 JS 调 `native.stage()` 打出来的，证明回调通）→ `action_result ok`。
- 工具链：CMake 4.4.4、MSVC 14.44 + Windows SDK 10.0.26100、Electron 33.4.11（只装在 `native/range/node_modules`，不进包）。CMake 被 winget 装进 `Packages` 目录、PATH 没生效，`build.ps1` 按候选路径找。
- 两个坑：源码 UTF-8 无 BOM 时 MSVC 按 GBK 读中文字符串会 C2001，必须加 `/utf-8`；`DllMain` 里不能开文件（loader lock），加载日志只走 `OutputDebugString`。

M2 剩余（注入器，估计半天到一天）：

- `launcher/`：找 QQ、校验 `versions/config.json`、`CreateRemoteThread` 注入、把 `pipe`/`token` 交给 hook、收尸并等 30 秒握手。
- 失败要能分 `spawn` / `inject` / `handshake` 三个 stage——否则 M3 的失败原因会全糊在一起。
- 做完这条，Rust 侧「挂接 QQ」才真正能连上；在那之前仍只会报缺 native。

## 6. 技术约束与实现要点

- **注入时机是最大难点**：不是 `LoadLibrary` 本身，而是在 `wrapper.node` 初始化前后拿到 N-API env，并 hook 到会话工厂。M2 先在测试靶场验证，不要直接拿 QQ 试。
- **不要硬编码偏移**：按导出符号、对象形状和能力探测；QQ 小版本更新不应直接失效。
- **单账号、x64、Windows 10/11**：0.4 不扩多账号；多账号仍按现有逻辑明确报错。
- **手动重连**：保持现有“断线即销毁、不自动重连”的语义，避免半死连接。
- **测试账号 / VM**：注入有崩溃和封号风险；用独立测试号，测试前打快照。
- **AV 误报**：自有 DLL 可能被拦截；预留代码签名和误报申诉流程，不把“被 AV 杀”当代码 bug。
- **空间功能**：`qzone-login` 保留；`admin.cjs` 里的 `qzone_publish` 等动作优先搬到 Rust HTTP，减少 hook 面积。

## 7. 测试矩阵

构建：

- 干净 checkout：CMake 构建 native → `cargo build --release` → 安装包。
- `cargo test --release` 全过；新增协议帧单测。
- `rg` 检查构建/打包链路不再引用 `third_party/openqq-native`。

测试靶场：

- 正常加载、重复加载、错误 DLL、错误 token。
- 1 MiB 边界帧、超长帧、非法 JSON、并发 32 个动作。
- 管道断开、宿主退出、DLL 卸载。

QQ 实机：

- 文本收发、图片、@、撤回、禁言、踢人、群/好友列表、合并转发。
- 群聊 / 私聊；自己发的消息不过滤错；空人格名不刷屏。
- QQ 未安装、版本不匹配、QQ 已在运行、注入被拒绝。
- 连续 100 条收发；7 天挂机；QQ 重启后手动重挂。

发布：

- 安装 / 卸载 / 覆盖安装；配置保留。
- 便携包解压即用；不含 `third_party` 和上游二进制。
- 按 tag 从源码重建 native，校验产物可替换。

## 8. AGPL 合规

许可证不变，继续 AGPL-3.0-or-later。新 native 代码也按 AGPL 发布。

发布时必须做到：

- 二进制对应完整源码，包含 `native/CMakeLists.txt` 和构建说明。
- 源码对应发布 tag，不是只给 `main` 最新。
- 保留 `LICENSE`、`NOTICE` 和第三方依赖声明。
- 修改过的 AGPL 文件标明改动；0.4 之后不应再有上游文件。

当前已知缺口：`third_party/openqq-native` 有 C++ 源码，但仓库没有 `CMakeLists.txt` 或构建说明，严格说“对应源码”不完整。0.4 换 native 时一并补齐，M5 作为发布门槛。

旧 tag / 0.2.4.1 仍然是 AGPL，不能撤回；0.4 不需要洗历史，只需要新版本不再包含上游代码。

## 9. 风险与应对

| 风险 | 影响 | 应对 |
|---|---|---|
| N-API 环境捕获失败 | M2 卡住，整个 0.4 延期 | 先在 Electron/N-API 靶场验证；旧分支 / 旧 tag 只做行为对照，不把上游代码复制进新目录 |
| QQ 更新破坏 hook | 用户升级后连不上 | 能力握手 + 版本矩阵；失败给明确提示；必要时临时锁 QQ 版本 |
| 动作范围失控 | M4 无限拖 | 先冻结功能对照表；未支持动作明确降级，不追求一次 parity |
| AV 误报 / 注入被拦 | 安装即失败 | 代码签名、白名单说明、安装前检测；测试覆盖失败路径 |
| 测试号被封 | 测试中断 | 独立测试号 + VM 快照；不在主号上试 |
| AGPL 源码不完整 | 合规风险 | M1 起就把 CMake/构建脚本纳入仓库；M5 干净机器重建验证 |
| 0.3 被拖慢 | 发布节奏乱 | `native-clean` 单独分支；0.3 主线不合并 native 改动 |

## 10. 完成定义

0.4 可以发布，需要同时满足：

- [x] 构建、安装包、安装器不再包含 `third_party/openqq-native` 和上游 `bin` 二进制。
- [x] `cargo build --release`、`cargo test --release` 通过。
- [ ] 干净 Windows 机器按文档能从源码构建 native。
- [ ] 自有 `qqbridge-launch.exe` / `qqbridge-hook.dll` / `hook.js` 跑通文本、图片、@、撤回、禁言、踢人、群列表、合并转发。
- [ ] 空间发说说 / 删 / 评 / 转走 Rust HTTP，不依赖 hook。
- [ ] QQ 未安装、版本不匹配、注入失败都有可读错误，不崩。
- [ ] 7 天挂机 / 100 条连续收发通过。
- [ ] 安装 / 卸载 / 覆盖安装通过；配置不被覆盖。
- [ ] AGPL 源码包可按 tag 重建；README、HANDOVER、CHANGELOG、NOTICE 更新。
- [ ] 0.4 tag + GitHub Release 完成。

## 11. 接手顺序

1. 建 `native-clean` 分支；不要动 0.3 的 `main`。
2. 读 `HANDOVER.md` §4（桥接启动流程与五个坑），再读 `src/bridge.rs` 的 `convert()`、`src/util.rs::native_paths()`。
3. 写 `docs/qqbridge-protocol.md`，先把帧、握手、错误码定死。
4. 做 M1：抽 `Transport`，把 native 从构建/打包摘掉，确认无 native 时 UI 能正常提示。
5. 做 M2：先搭 Electron/N-API 靶场，不碰 QQ；通过后再进 M3。
6. 每完成一个里程碑，更新本文件和任务状态，不把问题留到 M5。

## 12. 开放问题

- 协议是保持现有 schema，还是顺手重命名字段？建议先保持 v1，只加 `protocol_version` / `capabilities`，降低 Rust 侧风险。
- 0.4 支持几个 QQ 版本？建议当前验证版 + 前一个稳定版，其他版本明确提示。
- 多账号是否进 0.4？建议不进，保持单账号。
- 代码签名是否在 0.4 做？至少先准备证书和误报申诉材料。
- 空间动作放 Rust 后，cookie 失效 / 风控如何提示？需要单独的错误码。

## 附录：当前与目标文件对照

| 当前 | 0.4 |
|---|---|
| `third_party/openqq-native/launch.cpp` | `native/launcher/` |
| `third_party/openqq-native/bootstrap.cpp` | `native/bootstrap/` |
| `third_party/openqq-native/*.cjs` | `native/hook/` |
| `third_party/openqq-native/bin/*` | `native/bin/`（构建产物，不入库） |
| `src/bridge.rs` | `src/transport/qqbridge.rs` |
| `src/util.rs::native_paths()` | 指向 `native/` |
| `build.rs` 拷 `third_party` | 拷 `native/bin` |
| `packaging/build-release.ps1` 带 `native/` | 带自有 native + 源码包 |
