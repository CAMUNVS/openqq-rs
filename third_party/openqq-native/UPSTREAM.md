# 来源说明：third_party/openqq-native

本目录**不是**本项目的代码，是上游 [feijx3/OpenQQ](https://github.com/feijx3/OpenQQ)
的 `native/` 目录原样拷贝，用于 QQ NT 注入与命名管道通信。

| 项 | 值 |
|---|---|
| 上游仓库 | https://github.com/feijx3/OpenQQ |
| 上游版本 | 0.4.0（上游 `package.json`） |
| 取码时间 | 2026-11 月下旬（上游清空前的快照） |
| 许可证 | AGPL-3.0-or-later（全文见仓库根 `LICENSE`） |
| 是否修改 | **未修改**。14 个文件与上游快照逐字节一致 |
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

（暂无。若修改，请在此追加：日期 / 文件 / 改动）

## 版权

本目录代码版权归上游作者及贡献者所有。`src/` 下的 Rust 宿主由本项目作者编写，
但整仓仍以 AGPL-3.0-or-later 发布。
