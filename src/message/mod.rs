//! 消息段与 CQ 码：OneBot v11 的对外消息格式。
//!
//! 这一段是协议层的地基：`message` 数组、`raw_message` CQ 串、后续 action 的
//! 入参出参都走这里。R1 还没接服务端，先单独做透，测试覆盖转义和未知段。

#![allow(dead_code)] // R2 才接进 onebot 服务端

pub mod cq;
pub mod segment;
