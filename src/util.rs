//! 公共小工具：字符安全截断、时间格式化、运行期路径定位、原子写盘。

use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::OnceLock;

/// 按字符截断，超长补省略号。
/// 绝不能用 `String::truncate`——那是字节级截断，切在半个汉字上会直接 panic。
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

/// Unix 秒 → "HH:MM:SS"。固定 UTC+8，界面时间按北京时间显示。
pub fn fmt_time(secs: i64) -> String {
    let s = (secs + 8 * 3600).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// 程序所在目录：发布版取 exe 所在目录，可用 `OPENQQ_HOME` 覆盖。
/// 不要退回 `env!("CARGO_MANIFEST_DIR")`：那是编译期源码路径，烧进 exe
/// 换台机器就失效（还把开发者目录泄露出去）。
pub fn app_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("OPENQQ_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 注入器资源定位（openqq-launch.exe / openqq-bootstrap.dll / session.cjs）：
/// 优先 `OPENQQ_NATIVE_DIR`，其次 exe 旁 `native/`，最后 exe 旁
/// `third_party/openqq-native/`（源码树里直接跑时用）。
pub fn native_paths() -> Result<(String, String, String), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("OPENQQ_NATIVE_DIR") {
        if !dir.trim().is_empty() {
            candidates.push(PathBuf::from(dir));
        }
    }
    let base = app_dir();
    candidates.push(base.join("native"));
    candidates.push(base.join("third_party").join("openqq-native"));
    let mut tried = Vec::new();
    for dir in &candidates {
        let launch = dir.join("bin").join("openqq-launch.exe");
        let bootstrap = dir.join("bin").join("openqq-bootstrap.dll");
        let payload = dir.join("session.cjs");
        if launch.is_file() && bootstrap.is_file() && payload.is_file() {
            return Ok((
                launch.display().to_string(),
                bootstrap.display().to_string(),
                payload.display().to_string(),
            ));
        }
        tried.push(dir.display().to_string());
    }
    Err(format!(
        "找不到注入器资源（openqq-launch.exe / openqq-bootstrap.dll / session.cjs）。找过：{}。把 native 目录放到程序旁边，或设置 OPENQQ_NATIVE_DIR",
        tried.join("、")
    ))
}

/// 后台串行写盘：先写 `xxx.tmp` 再 rename 原子替换。
/// 两个目的：快速连续保存的线程互踩不会写出半截 JSON；写到一半崩溃不丢旧配置。
pub fn write_file_async(path: PathBuf, content: String) {
    static WRITER: OnceLock<Sender<(PathBuf, String)>> = OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = channel::<(PathBuf, String)>();
        std::thread::spawn(move || {
            while let Ok((path, content)) = rx.recv() {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let tmp = path.with_extension("tmp");
                match std::fs::write(&tmp, &content) {
                    Ok(()) => {
                        if std::fs::rename(&tmp, &path).is_err() {
                            eprintln!("写入 {} 失败（rename）", path.display());
                        }
                    }
                    Err(e) => eprintln!("写入 {} 失败: {e}", path.display()),
                }
            }
        });
        tx
    });
    let _ = tx.send((path, content));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_不切半个汉字() {
        let s = "新增成员张三进入群聊".repeat(20);
        for n in 0..40 {
            let _ = clip(&s, n); // 不 panic 即通过
        }
    }

    #[test]
    fn clip_短串原样返回() {
        assert_eq!(clip("abc", 5), "abc");
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("中文测试", 2), "中文…");
    }

    #[test]
    fn fmt_time_北京时间() {
        assert_eq!(fmt_time(0), "08:00:00");
        assert_eq!(fmt_time(3661), "09:01:01");
    }
}
