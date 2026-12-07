//! 界面层：按页面拆开的 impl OpenQq 方法。
//! 每个子模块只放一个页面的绘制代码，公共的状态都在 crate 根的 OpenQq 上。

pub(crate) mod about;
pub(crate) mod chat;
pub(crate) mod connect;
pub(crate) mod dialog;
pub(crate) mod events;
pub(crate) mod look;
pub(crate) mod persona;
pub(crate) mod plugins;
pub(crate) mod settings;
pub(crate) mod workbench;
