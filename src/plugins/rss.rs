//! RSS / Atom 订阅源：后台抓取 → 事件表 → 定时推送（可选大模型摘要）。
//!
//! 这是"输入源"的第一个非 QQ 实现：抓下来的条目先落进 `events` 表，
//! 再由 tick 一条条取出来发。好处是网络请求在后台线程里，UI 线程只做
//! "取一条、发一条"，掉线或退出也不会丢已经抓到的内容。

use super::*;
use cpui::Ui;
use serde_json::{Value, json};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// 后台线程抓取时记的备注，等 tick 时搬到插件里。
static NOTES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn note(s: &str) {
    if let Ok(mut v) = NOTES.get_or_init(|| Mutex::new(Vec::new())).lock() {
        v.push(s.to_string());
        if v.len() > 8 {
            v.remove(0);
        }
    }
}

fn drain_notes() -> Vec<String> {
    NOTES
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default()
}

pub struct Rss {
    enabled: bool,
    cfg: Cfg,
    /// 上次发起抓取的时间（unix 秒）
    last: i64,
    /// 上次抓取结果，给设置页看
    note: String,
}

impl Default for Rss {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
            last: 0,
            note: String::new(),
        }
    }
}

static RSS_FIELDS: &[Field] = &[
    multi(
        "feeds",
        "订阅源",
        "一行一个：名称|地址。支持 RSS 2.0 和 Atom",
        "",
        5,
    ),
    int("every", "检查间隔", "到点抓一次", 30, 5, 1440, "分钟"),
    text("room", "推到哪个群", "填群号；留空只记录不推送", ""),
    boolean(
        "ai",
        "让 AI 写摘要",
        "开：把几条新内容交给大模型合并成一段；关：原样列标题和链接",
        true,
    ),
    int(
        "max",
        "每次每源最多",
        "一轮里一个源最多推几条，防刷屏",
        3,
        1,
        10,
        "条",
    ),
    boolean(
        "first",
        "首次抓取也推送",
        "关：第一次只记基线，不把历史文章全推出来",
        false,
    ),
];

static RSS_CMDS: &[Cmd] = &[
    Cmd {
        name: "订阅",
        aliases: &["sub"],
        usage: "/订阅 <RSS 地址>",
        desc: "加一个订阅源",
        cooldown: 3,
    },
    Cmd {
        name: "订阅列表",
        aliases: &["subs"],
        usage: "/订阅列表 · /退订 <序号>",
        desc: "看看订了什么",
        cooldown: 3,
    },
    Cmd {
        name: "退订",
        aliases: &["unsub"],
        usage: "/退订 <序号>",
        desc: "删掉一个订阅源",
        cooldown: 3,
    },
];

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 调试日志开关：排查"抓了没"时改成 true，会在 data/rss-debug.log 里留痕。
const DEBUG_LOG: bool = false;

/// 调试日志：抓取全在后台线程，出错也看不见，留一条线备用。
fn flog(msg: &str) {
    if !DEBUG_LOG {
        return;
    }
    use std::io::Write;
    let dir = crate::util::app_dir().join("data");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("rss-debug.log"))
    {
        let _ = writeln!(f, "[{}] {msg}", now_ts());
    }
}

fn http(url: &str) -> Result<String, String> {
    let resp = ureq::get(url)
        .set("User-Agent", "RustQQ/0.2 (RSS reader)")
        .set(
            "Accept",
            "application/rss+xml, application/atom+xml, application/xml, text/xml, */*",
        )
        // 不让服务器压缩：省得自己解 gzip
        .set("Accept-Encoding", "identity")
        .timeout(Duration::from_secs(15))
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("HTTP {code}"),
            ureq::Error::Transport(t) => t.to_string(),
        })?;
    resp.into_string().map_err(|e| e.to_string())
}

/// 解析出来的一条。
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub title: String,
    pub link: String,
    pub desc: String,
    /// 去重键：guid / id / link / 标题
    pub key: String,
}

/// 去掉 CDATA、HTML 标签、实体，压空白并截断。
fn clean(s: &str) -> String {
    let mut t = s.trim().to_string();
    if let Some(a) = t.find("<![CDATA[") {
        let rest = &t[a + 9..];
        if let Some(b) = rest.find("]]>") {
            t = rest[..b].to_string();
        }
    }
    // 去标签
    let mut out = String::with_capacity(t.len());
    let mut depth = 0;
    for c in t.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth <= 0 => out.push(c),
            _ => {}
        }
    }
    let t = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(300).collect()
}

/// 取 `<tag>...</tag>` 之间的内容。
fn tag_text(block: &str, tag: &str) -> Option<String> {
    let open = block.find(&format!("<{tag}"))?;
    let rest = &block[open + tag.len() + 1..];
    let gt = rest.find('>')?;
    if rest[..gt].ends_with('/') {
        return None; // <tag/>
    }
    let after = &rest[gt + 1..];
    let close = format!("</{tag}>");
    let end = after.find(&close)?;
    let v = clean(&after[..end]);
    if v.is_empty() { None } else { Some(v) }
}

/// 取 `<tag ... attr="v" ...>` 里的属性。
fn attr(block: &str, tag: &str, name: &str) -> Option<String> {
    let mut idx = 0;
    while let Some(p) = block[idx..].find(&format!("<{tag}")) {
        let start = idx + p;
        let end = block[start..].find('>')? + start;
        let t = &block[start..=end];
        idx = end + 1;
        // href 前面要跟空格，避免匹配到 data-href
        for q in ['"', '\''] {
            let pat = format!("{name}={q}");
            if let Some(a) = t.find(&pat) {
                let rest = &t[a + pat.len()..];
                if let Some(b) = rest.find(q) {
                    let v = rest[..b].trim();
                    if !v.is_empty() {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }
    None
}

/// 切出所有 `<item>` / `<entry>` 块。
fn blocks(xml: &str) -> Vec<&str> {
    for (open, close) in [("<item", "</item>"), ("<entry", "</entry>")] {
        let mut out = Vec::new();
        let mut idx = 0;
        while let Some(p) = xml[idx..].find(open) {
            let start = idx + p;
            let Some(e) = xml[start..].find(close) else {
                break;
            };
            let end = start + e + close.len();
            out.push(&xml[start..end]);
            idx = end;
        }
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

/// 解析 RSS 2.0 / Atom。返回值保持原顺序。
pub fn parse(xml: &str) -> Vec<Item> {
    let mut out = Vec::new();
    for b in blocks(xml) {
        let title = tag_text(b, "title").unwrap_or_default();
        // RSS 的 <link> 是文本，Atom 的是 <link href="..."/>
        let link = tag_text(b, "link")
            .or_else(|| attr(b, "link", "href"))
            .unwrap_or_default();
        let desc = tag_text(b, "description")
            .or_else(|| tag_text(b, "summary"))
            .or_else(|| tag_text(b, "content"))
            .unwrap_or_default();
        let key = tag_text(b, "guid")
            .or_else(|| tag_text(b, "id"))
            .or_else(|| {
                if link.is_empty() {
                    None
                } else {
                    Some(link.clone())
                }
            })
            .or_else(|| {
                if title.is_empty() {
                    None
                } else {
                    Some(title.clone())
                }
            })
            .unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        out.push(Item {
            title: if title.is_empty() {
                "(无标题)".into()
            } else {
                title
            },
            link,
            desc,
            key,
        });
    }
    out
}

/// `名称|地址` 一行一个。
fn feeds_of(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in s.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, url) = match line.split_once('|') {
            Some((n, u)) => (n.trim().to_string(), u.trim().to_string()),
            None => (String::new(), line.to_string()),
        };
        if !url.starts_with("http") {
            continue;
        }
        let name = if name.is_empty() {
            url.split("//")
                .nth(1)
                .unwrap_or(&url)
                .split('/')
                .next()
                .unwrap_or("订阅")
                .to_string()
        } else {
            name
        };
        out.push((name, url));
    }
    out
}

impl Rss {
    /// 起后台线程抓一轮，新条目落进事件表。
    fn fetch_async(&self) -> bool {
        let feeds = feeds_of(&self.cfg.s("feeds"));
        flog(&format!(
            "fetch_async 起：feeds={} room={:?} max={} first={}",
            feeds.len(),
            self.cfg.s("room"),
            self.cfg.i("max"),
            self.cfg.b("first")
        ));
        if feeds.is_empty() {
            return false;
        }
        let room = self.cfg.s("room").trim().to_string();
        let max = self.cfg.i("max").max(1) as usize;
        let first = self.cfg.b("first");
        std::thread::spawn(move || {
            let now = now_ts();
            let mut total = 0;
            for (name, url) in feeds {
                let xml = match http(&url) {
                    Ok(x) => {
                        flog(&format!("抓 {name} 成功，{} 字节", x.len()));
                        x
                    }
                    Err(e) => {
                        flog(&format!("抓 {name} 失败：{e}"));
                        note(&format!("订阅 {name} 抓取失败：{e}"));
                        continue;
                    }
                };
                let items = parse(&xml);
                let baseline = !crate::store::seen_any(&url);
                flog(&format!(
                    "{name} 解析出 {} 条，baseline={baseline}",
                    items.len()
                ));
                let mut fresh = 0;
                for it in items.into_iter().take(30) {
                    if crate::store::seen_exists(&url, &it.key) {
                        continue;
                    }
                    crate::store::seen_add(&url, &it.key, now);
                    if baseline && !first {
                        continue;
                    }
                    if fresh >= max {
                        continue;
                    }
                    fresh += 1;
                    total += 1;
                    let title = format!("{name}｜{}", it.title);
                    let body = if it.desc.is_empty() {
                        it.link.clone()
                    } else {
                        format!("{}\n{}", it.desc, it.link)
                    };
                    crate::store::event_add("rss", "article", &room, &title, &body, now);
                }
                if baseline && !first && fresh == 0 {
                    note(&format!("订阅 {name} 建了基线，下次起推新条目"));
                }
            }
            crate::store::seen_prune(60, now);
            crate::store::event_prune(7, now);
            flog(&format!("本轮结束，新内容 {total} 条"));
            if total > 0 {
                note(&format!("订阅抓到 {total} 条新内容"));
            }
        });
        true
    }
}

impl Plugin for Rss {
    fn id(&self) -> &'static str {
        "rss"
    }
    fn name(&self) -> &'static str {
        "RSS 订阅"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "定时抓 RSS / Atom，新条目推到群里，可让大模型合并摘要"
    }
    fn mark(&self) -> &'static str {
        "订"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        RSS_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        RSS_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, _ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        match cmd {
            "订阅" | "sub" => {
                let url = args.trim();
                if !url.starts_with("http") {
                    return vec![Out::text("用法：/订阅 https://example.com/feed.xml")];
                }
                let mut cur = self.cfg.s("feeds").to_string();
                if cur.lines().any(|l| l.contains(url)) {
                    return vec![Out::text("这个地址已经订过了")];
                }
                if !cur.is_empty() && !cur.ends_with('\n') {
                    cur.push('\n');
                }
                cur.push_str(url);
                self.cfg_mut().set("feeds", json!(cur));
                vec![Out::text(format!(
                    "加上了。下一次检查在 {} 分钟内。",
                    self.cfg.i("every").max(5)
                ))]
            }
            "订阅列表" | "subs" => {
                let feeds = feeds_of(&self.cfg.s("feeds"));
                if feeds.is_empty() {
                    return vec![Out::text("还没订东西。发「/订阅 <RSS 地址>」")];
                }
                let room = self.cfg.s("room");
                let mut s = format!(
                    "订了 {} 个源，每 {} 分钟检查一次",
                    feeds.len(),
                    self.cfg.i("every").max(5)
                );
                if room.trim().is_empty() {
                    s.push_str("；没配推送群，只记录不推");
                } else {
                    s.push_str("；有更新推到群里");
                }
                s.push('\n');
                for (i, (name, url)) in feeds.iter().enumerate() {
                    s.push_str(&format!("{}. {name} — {url}\n", i + 1));
                }
                if !self.note.is_empty() {
                    s.push_str(&format!("\n最近：{}", self.note));
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "退订" | "unsub" => {
                let arg = args.trim();
                let feeds = feeds_of(&self.cfg.s("feeds"));
                if feeds.is_empty() {
                    return vec![Out::text("本来就没订东西")];
                }
                let idx: Option<usize> = arg.parse::<usize>().ok();
                let keep: Vec<String> = feeds
                    .iter()
                    .enumerate()
                    .filter(|(i, (n, u))| match idx {
                        Some(k) => *i + 1 != k,
                        None => !((n.contains(arg) || u.contains(arg)) && !arg.is_empty()),
                    })
                    .map(|(_, (n, u))| {
                        if n.is_empty() {
                            u.clone()
                        } else {
                            format!("{n}|{u}")
                        }
                    })
                    .collect();
                if keep.len() == feeds.len() {
                    return vec![Out::text("没找到这一条，发「/订阅列表」看序号")];
                }
                self.cfg_mut().set("feeds", json!(keep.join("\n")));
                vec![Out::text(format!("退了，还剩 {} 个源", keep.len()))]
            }
            _ => vec![],
        }
    }

    /// 不管有没有连上 QQ，到点就抓：输入源要一直跑着，不能等连接。
    fn on_heartbeat(&mut self) {
        if !self.enabled {
            return;
        }
        let notes = drain_notes();
        if let Some(last) = notes.last() {
            self.note = last.clone();
        }
        let now = now_ts();
        let every = self.cfg.i("every").max(5) * 60;
        if self.last == 0 {
            let n = feeds_of(&self.cfg.s("feeds")).len();
            flog(&format!(
                "心跳首跳：enabled={} feeds={n} every={every}s，等 30 秒再抓",
                self.enabled
            ));
            // 启动后先等半分钟，别和开机抢网络
            self.last = now - every + 30;
            return;
        }
        if now - self.last < every {
            return;
        }
        flog("到点，开始抓");
        self.last = now;
        self.fetch_async();
    }

    /// 只负责把已经抓到的内容推出去（需要连接，主循环在连上后才会调）。
    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        if !self.enabled {
            return vec![];
        }
        let room: i64 = self.cfg.s("room").trim().parse().unwrap_or(0);
        if room <= 0 {
            return vec![];
        }
        let pending = crate::store::event_pending(1);
        let Some(ev) = pending.into_iter().next() else {
            return vec![];
        };
        crate::store::event_done(ev.id);
        if self.cfg.b("ai") {
            let system = "你是订阅助手。下面一条（或多条）是刚抓到的文章标题和摘要，\
                用中文写两三句话，说清楚这几条讲了什么、值不值得点开，别用列表，别复述原文。"
                .to_string();
            let user = format!("{}\n\n{}", ev.title, ev.body);
            return vec![(
                room,
                Out::Llm {
                    label: "订阅摘要".into(),
                    system,
                    user,
                },
            )];
        }
        let mut s = format!("【{}】\n{}", ev.title, ev.body);
        if s.chars().count() > 400 {
            s = s.chars().take(400).collect::<String>() + "…";
        }
        vec![(room, Out::text(s))]
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let feeds = feeds_of(&self.cfg.s("feeds"));
        let pending = crate::store::event_pending(99).len();
        ui.text(format!("{} 个订阅源 · 待推 {pending} 条", feeds.len()))
            .text_sm()
            .muted();
        if !self.note.is_empty() {
            ui.text(self.note.clone()).text_sm().muted();
        }
        ui.text("订阅源抓下来的内容先落进 data/agent.db 的 events 表，再一条条推送；掉线不会丢。")
            .text_sm()
            .muted();
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.note.clear();
    }

    fn save(&self) -> Value {
        let mut v = json!({ "last": self.last, "note": self.note });
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        self.last = v.get("last").and_then(Value::as_i64).unwrap_or(0);
        self.note = v
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>某博客</title>
<item>
  <title>第一篇 &amp; 标题</title>
  <link>https://example.com/a</link>
  <description><![CDATA[<p>摘要<b>加粗</b></p>]]></description>
  <guid>post-1</guid>
</item>
<item>
  <title>第二篇</title>
  <link>https://example.com/b</link>
  <description>普通摘要</description>
</item>
</channel></rss>"#;

    const ATOM: &str = r#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom">
<title>Atom 站</title>
<entry>
  <title>Atom 一条</title>
  <link rel="alternate" href="https://example.com/atom-1"/>
  <summary>摘要在这里</summary>
  <id>urn:uuid:1</id>
</entry>
</feed>"#;

    #[test]
    fn 解析_rss() {
        let items = parse(RSS);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "第一篇 & 标题");
        assert_eq!(items[0].link, "https://example.com/a");
        assert_eq!(items[0].desc, "摘要加粗");
        assert_eq!(items[0].key, "post-1");
        assert_eq!(items[1].key, "https://example.com/b");
    }

    #[test]
    fn 解析_atom() {
        let items = parse(ATOM);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Atom 一条");
        assert_eq!(items[0].link, "https://example.com/atom-1");
        assert_eq!(items[0].key, "urn:uuid:1");
    }

    #[test]
    fn 订阅行解析() {
        let f =
            feeds_of("少数派|https://sspai.com/feed\n\n# 注释\nhttps://example.com/rss\n乱写的行");
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].0, "少数派");
        assert_eq!(f[1].0, "example.com");
    }

    #[test]
    fn 空的不是崩溃() {
        assert!(parse("").is_empty());
        assert!(parse("<html><body>404</body></html>").is_empty());
    }
}
