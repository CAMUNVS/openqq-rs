//! 应用日志：内存环形缓冲，给监控台的「日志」页看最近发生了什么。
//!
//! 不落盘（设置里的连接信息已经够敏感，日志再写文件容易泄 Key），
//! 只保留最近 400 条，进程退出就清空。

use std::collections::VecDeque;
use std::sync::Mutex;

const MAX: usize = 400;

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// 记一条。多线程都能调，锁很短。
pub(crate) fn log(line: impl Into<String>) {
    let line = line.into();
    if line.trim().is_empty() {
        return;
    }
    if let Ok(mut q) = LOG.lock() {
        if q.len() >= MAX {
            q.pop_front();
        }
        q.push_back(line);
    }
}

/// 最近 n 条，旧的在前。
pub(crate) fn tail(n: usize) -> Vec<String> {
    let Ok(q) = LOG.lock() else {
        return Vec::new();
    };
    let skip = q.len().saturating_sub(n);
    q.iter().skip(skip).cloned().collect()
}

pub(crate) fn clear() {
    if let Ok(mut q) = LOG.lock() {
        q.clear();
    }
}
