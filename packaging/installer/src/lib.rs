//! 安装器 / 卸载器共用的核心逻辑。
//!
//! 拆成三块：
//! - [`shell`]：系统集成（已知文件夹、快捷方式、卸载注册表项、PowerShell 调用）
//! - [`ops`]：安装与卸载的具体步骤，进度以回调形式上报，UI 层不关心实现
//! - [`ui_kit`]：和本体一致的视觉组件（顶栏、卡片、动画曲线）

pub mod ops;
pub mod shell;
pub mod ui_kit;

pub const APP: &str = "OpenQQ-rs";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 控制面板「卸载或更改程序」里的注册表项
pub const UNINSTALL_KEY: &str =
    r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\OpenQQ-rs";
