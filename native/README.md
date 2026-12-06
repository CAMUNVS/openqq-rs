# native/ —— 自有注入层

0.4 的长期目标是自有实现；当前 `launcher/` 还没落地，运行期会回退到
`third_party/openqq-native` 的上游注入链（`openqq-launch.exe` +
`openqq-bootstrap.dll` + `session.cjs`），由 `build.rs` 一起拷进产物的
`native/`，所以安装包不依赖源码树。自有部分完成后再切回下面的布局。

目标布局（见 `HANDOVER-0.4.md` §3）：

```
native/
  CMakeLists.txt
  build.ps1        # cmake configure + build，产物进 bin/
  bin/             # 构建产物（不入库）
  bootstrap/       # qqbridge-hook.dll：N-API env 捕获 + 拉起 hook.js
  hook/            # hook.js：管道协议、事件与动作（JS）
  range/           # Electron 靶场（只在开发机上跑，不入包）
  launcher/        # qqbridge-launch.exe 注入器 —— 尚未实现（M2 后半段）
```

## 构建

需要：MSVC（VS 2022 Build Tools 带 C++ 工作负载）、CMake ≥ 3.20。

```powershell
powershell -File native\build.ps1
# 产物：native\bin\qqbridge-hook.dll
```

不依赖 `node_api.h` 和 `node.lib`：`napi_*` 全部按符号名从宿主模块动态解析，
所以构建机不需要 Node 头文件，同一份 DLL 也能进任意宿主（靶场是 electron.exe，
将来是 QQ.exe）。

## 靶场（当前能验的）

```powershell
cd native\range
npm install          # 只装 electron
node_modules\.bin\electron.cmd .
```

退出码 0 = 通过。它验的是 M2 的核心风险点：

1. 注册函数能不能拿到 `napi_env`（`stage=env`，日志里有指针）
2. `napi_*` 符号在宿主里解析得到（`stage=api`）
3. 引导脚本能不能把 `hook/hook.js` 拉起来（`stage=hook_started`）
4. JS 能不能回调 C++（`stage=action` 那几行来自 `native.stage()`）
5. 管道上 `hello → session_ready → action → action_result` 完整回环

DLL 用 `process.dlopen` 加载，**不是注入**——真注入要等 `launcher/`。
这样拆开是为了让「env 捕获」和「注入」两个问题能分别定位：M2 前半段只证明
「进了宿主进程就有 env」，注入失败时才不会跟 env 失败混在一起。

## 还没做

- `launcher/`：找 QQ、校验版本、`CreateRemoteThread` 注入、收尸，以及把
  pipe/token 交给 hook。没有它，Rust 侧「挂接 QQ」仍然只会报缺 native。
- hook.js 里还没有真实 QQ 会话：`session_ready` 是空壳，`send_msg` 只回 ok。
- 代码签名与 AV 误报：自有 DLL 被拦截时要能给出可读错误（见 HANDOVER §6）。
