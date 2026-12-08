//! QQ 桥接原始帧录制。
//!
//! 每次挂接 QQ 时，把管道上双向的原始 JSON 帧按行写进
//! `logs/bridge-<epoch>-<pid>.jsonl`，一行一帧：
//! `{"ts": <毫秒>, "dir": "in" | "out" | "native", "frame": {...}}`。
//!
//! 用途：真机上 notice / request 帧长什么样、桥接 action 回包字段是什么，
//! 只能靠录下来的原始帧回答；录制文件同时作为回放测试的 fixture 来源。
//! 写失败只丢录制，不影响桥接本身。

use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

struct Recorder {
    file: Mutex<std::fs::File>,
    path: PathBuf,
}

static RECORDER: OnceLock<Option<Recorder>> = OnceLock::new();

/// 本次运行是否录、录到哪个文件。第一次调用时创建文件。
pub(crate) fn start() {
    let _ = RECORDER.get_or_init(|| {
        let dir = crate::util::app_dir().join("logs");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            crate::logs::log(format!("bridge-record: 建目录失败 {e}"));
            return None;
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let path = dir.join(format!("bridge-{stamp}-{}.jsonl", std::process::id()));
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                crate::logs::log(format!("bridge-record: 录制到 {}", path.display()));
                Some(Recorder {
                    file: Mutex::new(file),
                    path,
                })
            }
            Err(e) => {
                crate::logs::log(format!("bridge-record: 打开 {} 失败 {e}", path.display()));
                None
            }
        }
    });
}

/// 录制文件路径；没录时 None。
pub(crate) fn path() -> Option<String> {
    RECORDER
        .get()
        .and_then(|r| r.as_ref())
        .map(|r| r.path.display().to_string())
}

/// 记一帧。`dir` 取 `in`（QQ → 宿主）/ `out`（宿主 → QQ）。
pub(crate) fn record(dir: &str, frame: &Value) {
    write(json!({ "ts": now_ms(), "dir": dir, "frame": frame }));
}

/// 记一条非 JSON 的原始行（握手前的坏行、注入器 stderr）。
pub(crate) fn line(dir: &str, text: &str) {
    write(json!({ "ts": now_ms(), "dir": dir, "line": text }));
}

fn write(v: Value) {
    let Some(rec) = RECORDER.get().and_then(|r| r.as_ref()) else {
        return;
    };
    let Ok(mut f) = rec.file.lock() else { return };
    let mut buf = v.to_string();
    buf.push('\n');
    let _ = f.write_all(buf.as_bytes());
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
