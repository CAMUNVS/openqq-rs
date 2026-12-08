//! 统一日志：事件 / 服务控制 / 协议端输出共用的内存环形缓冲，给「日志」页看最近发生了什么。
//!
//! 不落盘（设置里的连接信息已经够敏感，日志再写文件容易泄 Key），
//! 只保留最近 2000 条，进程退出就清空。

use std::collections::VecDeque;
use std::sync::Mutex;

/// 统一日志保留条数。
pub(crate) const CAP: usize = 2000;

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// 记一条。多线程都能调，锁很短。
pub(crate) fn log(line: impl Into<String>) {
    let line = line.into();
    if line.trim().is_empty() {
        return;
    }
    if let Ok(mut q) = LOG.lock() {
        if q.len() >= CAP {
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

/// 取走全部并清空，返回被清掉的行（旧的在前面）。
/// 给「清空 + 撤销」用：拿走的行由 [`restore`] 放回去。
pub(crate) fn drain() -> Vec<String> {
    let Ok(mut q) = LOG.lock() else {
        return Vec::new();
    };
    q.drain(..).collect()
}

/// 把 [`drain`] 拿走的行放回去，**接在当前队列前面**，时间顺序不变：
/// 清空之后新来的日志留在后面，不会被旧日志挤到前面去。
///
/// 超出 [`CAP`] 时丢最旧的旧行（队首），新日志一条不丢。
pub(crate) fn restore(lines: Vec<String>) {
    let Ok(mut q) = LOG.lock() else {
        return;
    };
    // 新行全部保留（log() 本身已经保证不超过 CAP），旧行只放得下剩下的位置。
    let room = CAP.saturating_sub(q.len());
    let skip = lines.len().saturating_sub(room);
    let mut merged: VecDeque<String> = lines.into_iter().skip(skip).collect();
    merged.extend(q.drain(..));
    *q = merged;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试共用一个全局环，串行跑才不互相踩。
    fn guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn 清空后能原样撤销() {
        let _g = guard();
        let _ = drain();
        log("第一行");
        log("第二行");
        let taken = drain();
        assert_eq!(taken, vec!["第一行".to_string(), "第二行".to_string()]);
        assert!(tail(CAP).is_empty(), "drain 之后应该空了");
        restore(taken);
        assert_eq!(tail(CAP), vec!["第一行".to_string(), "第二行".to_string()]);
        let _ = drain();
    }

    #[test]
    fn 空行不记() {
        let _g = guard();
        let _ = drain();
        log("   ");
        assert!(tail(CAP).is_empty());
    }

    #[test]
    fn 清空后来了新日志再撤销_旧行仍在前() {
        let _g = guard();
        let _ = drain();
        log("旧一");
        log("旧二");
        let taken = drain();
        log("新一");
        log("新二");
        restore(taken);
        assert_eq!(
            tail(CAP),
            vec![
                "旧一".to_string(),
                "旧二".to_string(),
                "新一".to_string(),
                "新二".to_string()
            ]
        );
        let _ = drain();
    }

    #[test]
    fn 容量满时撤销不丢新日志() {
        let _g = guard();
        let _ = drain();
        for i in 0..CAP {
            log(format!("旧{i}"));
        }
        let taken = drain();
        assert_eq!(taken.len(), CAP);
        log("新一");
        log("新二");
        log("新三");
        restore(taken);
        let all = tail(CAP);
        assert_eq!(all.len(), CAP, "恢复后仍然不超过容量");
        assert_eq!(&all[all.len() - 3..], ["新一", "新二", "新三"]);
        assert_eq!(all[0], "旧3", "被挤掉的是最旧的旧行");
        let _ = drain();
    }
}
