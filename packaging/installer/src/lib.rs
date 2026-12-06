//! 安装器 / 卸载器共用的核心逻辑。
//!
//! 拆成三块：
//! - [`shell`]：系统集成（已知文件夹、快捷方式、卸载注册表项、PowerShell 调用）
//! - [`ops`]：安装与卸载的具体步骤，进度以回调形式上报，UI 层不关心实现
//! - [`ui_kit`]：和本体一致的视觉组件（顶栏、卡片、动画曲线）

pub mod ops;
pub mod shell;
pub mod ui_kit;

pub const APP: &str = "RustQQ";
/// 发布版本：打包脚本用 `RUSTQQ_VERSION` 传进来（兼容旧 `OPENQQ_VERSION`）；
/// 单独 `cargo build` 时退回安装器自身的 crate 版本（那个号只跟着安装器逻辑走，不代表产品版本）。
pub const VERSION: &str = match option_env!("RUSTQQ_VERSION") {
    Some(v) => v,
    None => match option_env!("OPENQQ_VERSION") {
        Some(v) => v,
        None => env!("CARGO_PKG_VERSION"),
    },
};

/// 控制面板「卸载或更改程序」里的注册表项
pub const UNINSTALL_KEY: &str =
    r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\RustQQ";
