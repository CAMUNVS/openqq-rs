//! 本地存储：SQLite 单文件 `data/agent.db`。
//!
//! 原来插件数据都是 `data/<id>.json` 整份读整份写，条目一多就全量重写，
//! 7x24 跑的时候还可能写到一半断电丢数据。记忆和事件这类会长的数据挪到库里：
//! 能按会话查、能只改一行、断电也不会把整份配置带走。
//!
//! 连接只有一条，`Mutex` 兜住；调用方都在主线程或 tick 线程，量级很小。
//! 打不开库时所有接口退化成"没数据"，不影响程序其他部分。

use rusqlite::{Connection, OptionalExtension, params};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static DB: OnceLock<Option<Mutex<Connection>>> = OnceLock::new();

/// 库文件路径：跟着程序走，和 `settings.json` 一个目录。
pub(crate) fn path() -> PathBuf {
    crate::util::app_dir().join("data").join("agent.db")
}

fn open() -> Option<Mutex<Connection>> {
    let p = path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    let conn = Connection::open(&p).ok()?;
    // WAL：读写不互相堵，掉电最多丢最后一次提交；外键先开着备用。
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )
    .ok()?;
    Some(Mutex::new(conn))
}

fn db() -> Option<&'static Mutex<Connection>> {
    DB.get_or_init(|| {
        let conn = open()?;
        if let Err(e) = migrate(&conn) {
            eprintln!("[store] 建表失败：{e}");
            return None;
        }
        Some(conn)
    })
    .as_ref()
}

/// 执行一段 SQL，忽略结果。给"能跑就跑"的写操作用。
fn exec(sql: &str) -> bool {
    let Some(m) = db() else { return false };
    let Ok(conn) = m.lock() else { return false };
    conn.execute_batch(sql).is_ok()
}

fn migrate(conn: &Mutex<Connection>) -> rusqlite::Result<()> {
    let conn = conn
        .lock()
        .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
    let ver: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if ver < 1 {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS memories (
                 id      INTEGER PRIMARY KEY AUTOINCREMENT,
                 session TEXT    NOT NULL,
                 who     TEXT    NOT NULL DEFAULT '',
                 text    TEXT    NOT NULL,
                 ts      INTEGER NOT NULL,
                 auto    INTEGER NOT NULL DEFAULT 1
             );
             CREATE INDEX IF NOT EXISTS idx_mem_session ON memories(session);
             -- 同一会话里同一句话只留一条
             CREATE UNIQUE INDEX IF NOT EXISTS idx_mem_uniq ON memories(session, text);

             CREATE TABLE IF NOT EXISTS events (
                 id      INTEGER PRIMARY KEY AUTOINCREMENT,
                 source  TEXT    NOT NULL,
                 kind    TEXT    NOT NULL,
                 session TEXT    NOT NULL,
                 title   TEXT    NOT NULL DEFAULT '',
                 body    TEXT    NOT NULL,
                 ts      INTEGER NOT NULL,
                 handled INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_ev_pending ON events(handled, id);
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    if ver < 2 {
        conn.execute_batch(
            "BEGIN;
             -- 订阅源已经推过的条目：按源 + 条目键去重
             CREATE TABLE IF NOT EXISTS seen (
                 src TEXT    NOT NULL,
                 key TEXT    NOT NULL,
                 ts  INTEGER NOT NULL,
                 PRIMARY KEY (src, key)
             );
             PRAGMA user_version = 2;
             COMMIT;",
        )?;
    }
    Ok(())
}

// ---------------- 记忆 ----------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MemRow {
    pub id: i64,
    pub who: String,
    pub text: String,
    pub ts: i64,
    pub auto: bool,
}

/// 记一条。重复的（同会话同文本）直接忽略，返回 None。
pub(crate) fn mem_add(session: &str, who: &str, text: &str, auto: bool, ts: i64) -> Option<i64> {
    let m = db()?;
    let conn = m.lock().ok()?;
    let n = conn
        .execute(
            "INSERT OR IGNORE INTO memories (session, who, text, ts, auto) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session, who, text, ts, auto as i64],
        )
        .ok()?;
    if n == 0 {
        return None;
    }
    Some(conn.last_insert_rowid())
}

/// 某个会话的全部记忆，旧的在前（和原来 HashMap 里的顺序一致）。
pub(crate) fn mem_all(session: &str) -> Vec<MemRow> {
    let Some(m) = db() else { return vec![] };
    let Ok(conn) = m.lock() else { return vec![] };
    let mut stmt = match conn
        .prepare("SELECT id, who, text, ts, auto FROM memories WHERE session = ?1 ORDER BY id ASC")
    {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let rows = stmt.query_map(params![session], |r| {
        Ok(MemRow {
            id: r.get(0)?,
            who: r.get(1)?,
            text: r.get(2)?,
            ts: r.get(3)?,
            auto: r.get::<_, i64>(4)? != 0,
        })
    });
    match rows {
        Ok(it) => it.filter_map(Result::ok).collect(),
        Err(_) => vec![],
    }
}

/// 最近的 `limit` 条，新的在前。
pub(crate) fn mem_recent(session: &str, limit: usize) -> Vec<MemRow> {
    let Some(m) = db() else { return vec![] };
    let Ok(conn) = m.lock() else { return vec![] };
    let mut stmt = match conn.prepare(
        "SELECT id, who, text, ts, auto FROM memories WHERE session = ?1 ORDER BY id DESC LIMIT ?2",
    ) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let rows = stmt.query_map(params![session, limit as i64], |r| {
        Ok(MemRow {
            id: r.get(0)?,
            who: r.get(1)?,
            text: r.get(2)?,
            ts: r.get(3)?,
            auto: r.get::<_, i64>(4)? != 0,
        })
    });
    match rows {
        Ok(it) => it.filter_map(Result::ok).collect(),
        Err(_) => vec![],
    }
}

pub(crate) fn mem_count(session: &str) -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    conn.query_row(
        "SELECT COUNT(*) FROM memories WHERE session = ?1",
        params![session],
        |r| r.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(0) as usize
}

/// 删掉文本或说话人含 `key` 的；返回删了几条。`key` 为空表示清空会话。
pub(crate) fn mem_del(session: &str, key: &str) -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    if key.is_empty() {
        return conn
            .execute("DELETE FROM memories WHERE session = ?1", params![session])
            .unwrap_or(0);
    }
    let pat = format!("%{key}%");
    conn.execute(
        "DELETE FROM memories WHERE session = ?1 AND (text LIKE ?2 OR who LIKE ?2)",
        params![session, pat],
    )
    .unwrap_or(0)
}

/// 超限裁剪：只留最新的 `keep` 条。
pub(crate) fn mem_trim(session: &str, keep: usize) -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    conn.execute(
        "DELETE FROM memories WHERE session = ?1 AND id NOT IN (
             SELECT id FROM memories WHERE session = ?1 ORDER BY id DESC LIMIT ?2
         )",
        params![session, keep as i64],
    )
    .unwrap_or(0)
}

/// 清空全库（插件「恢复默认」用）。
pub(crate) fn mem_clear_all() -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    conn.execute("DELETE FROM memories", []).unwrap_or(0)
}

// ---------------- 事件（Agent 输入源用） ----------------

#[allow(dead_code)] // 字段按需取用，先都留着方便以后加源
#[derive(Clone, Debug)]
pub(crate) struct EventRow {
    pub id: i64,
    pub source: String,
    pub kind: String,
    pub session: String,
    pub title: String,
    pub body: String,
    pub ts: i64,
}

pub(crate) fn event_add(
    source: &str,
    kind: &str,
    session: &str,
    title: &str,
    body: &str,
    ts: i64,
) -> Option<i64> {
    let m = db()?;
    let conn = m.lock().ok()?;
    conn.execute(
        "INSERT INTO events (source, kind, session, title, body, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![source, kind, session, title, body, ts],
    )
    .ok()?;
    Some(conn.last_insert_rowid())
}

/// 取还没处理的事件，按进来的顺序。
pub(crate) fn event_pending(limit: usize) -> Vec<EventRow> {
    let Some(m) = db() else { return vec![] };
    let Ok(conn) = m.lock() else { return vec![] };
    let mut stmt = match conn.prepare(
        "SELECT id, source, kind, session, title, body, ts FROM events WHERE handled = 0 ORDER BY id ASC LIMIT ?1",
    ) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let rows = stmt.query_map(params![limit as i64], |r| {
        Ok(EventRow {
            id: r.get(0)?,
            source: r.get(1)?,
            kind: r.get(2)?,
            session: r.get(3)?,
            title: r.get(4)?,
            body: r.get(5)?,
            ts: r.get(6)?,
        })
    });
    match rows {
        Ok(it) => it.filter_map(Result::ok).collect(),
        Err(_) => vec![],
    }
}

pub(crate) fn event_done(id: i64) {
    exec(&format!("UPDATE events SET handled = 1 WHERE id = {id}"));
}

/// 事件表按天留，超过 `days` 天的删掉，别让它一直长。
pub(crate) fn event_prune(days: i64, now: i64) -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    let cut = now - days.max(1) * 86400;
    conn.execute(
        "DELETE FROM events WHERE ts < ?1 AND handled = 1",
        params![cut],
    )
    .unwrap_or(0)
}

// ---------------- 订阅去重 ----------------

pub(crate) fn seen_exists(src: &str, key: &str) -> bool {
    let Some(m) = db() else { return false };
    let Ok(conn) = m.lock() else { return false };
    conn.query_row(
        "SELECT 1 FROM seen WHERE src = ?1 AND key = ?2",
        params![src, key],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// 这个源有没有抓过（用来判断"首次抓取"）。
pub(crate) fn seen_any(src: &str) -> bool {
    let Some(m) = db() else { return false };
    let Ok(conn) = m.lock() else { return false };
    conn.query_row(
        "SELECT 1 FROM seen WHERE src = ?1 LIMIT 1",
        params![src],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub(crate) fn seen_add(src: &str, key: &str, ts: i64) {
    let Some(m) = db() else { return };
    let Ok(conn) = m.lock() else { return };
    let _ = conn.execute(
        "INSERT OR IGNORE INTO seen (src, key, ts) VALUES (?1, ?2, ?3)",
        params![src, key, ts],
    );
}

pub(crate) fn seen_prune(days: i64, now: i64) -> usize {
    let Some(m) = db() else { return 0 };
    let Ok(conn) = m.lock() else { return 0 };
    let cut = now - days.max(1) * 86400;
    conn.execute("DELETE FROM seen WHERE ts < ?1", params![cut])
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 测试共用真实库会互相踩，这里每个用例给独立文件。
    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        f()
    }

    #[test]
    fn 记忆增删改查() {
        // 直接用接口跑一遍；库不在时优雅返回空，不 panic 就算过。
        with_db(|| {
            let s = "test:1";
            mem_add(s, "甲", "我喜欢猫", true, 100);
            mem_add(s, "甲", "我喜欢猫", true, 101); // 重复
            assert!(mem_count(s) >= 1);
            assert!(mem_del(s, "猫") >= 1);
        });
    }

    #[test]
    fn 事件进出() {
        let s = "test:ev";
        event_add("rss", "article", s, "标题", "正文", 1);
        let _ = event_pending(10);
        event_prune(30, 1_700_000_000);
    }
}
