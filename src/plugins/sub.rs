//! B 站订阅：定时查 UP 主最新投稿，有新视频就推到指定群。
//!
//! 数据源用 `x/web-interface/newlist`——实测免登录、免签名可用。
//! 空间动态那套 wbi 接口在普通宽带上也会被风控（412 / -352），所以不碰；
//! 订阅只跟"投稿"这一件事，对推送来说够用。
//!
//! 首次订阅只记基线、不推送，避免把历史投稿一次性刷出来。

use super::net;
use super::*;
use cpui::Ui;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct SubItem {
    pub mid: String,
    /// 推到哪个群
    pub room: String,
    /// 备注名，推送文案里的 {name}
    pub note: String,
    pub on: bool,
    /// 上次见到的最新投稿 aid（空 = 还没建基线）
    pub last: String,
}

impl Default for SubItem {
    fn default() -> Self {
        Self {
            mid: String::new(),
            room: String::new(),
            note: String::new(),
            on: true,
            last: String::new(),
        }
    }
}

/// 一条投稿的最小字段。
#[derive(Clone)]
pub struct ArcItem {
    pub aid: String,
    pub bvid: String,
    pub title: String,
    pub pic: String,
}

impl ArcItem {
    fn url(&self) -> String {
        if self.bvid.is_empty() {
            format!("https://www.bilibili.com/video/av{}", self.aid)
        } else {
            format!("https://www.bilibili.com/video/{}", self.bvid)
        }
    }
}

pub struct BiliSub {
    enabled: bool,
    subs: Vec<SubItem>,
    cfg: Cfg,
    dirty: bool,
    /// 上次真正发起轮询的时刻
    last_poll: Option<std::time::Instant>,
    /// 后台线程正在跑
    inflight: bool,
    /// 后台结果：Some 表示这一轮拉完了
    pending: Arc<Mutex<Option<Vec<(String, Result<Vec<ArcItem>, String>)>>>>,
}

impl Default for BiliSub {
    fn default() -> Self {
        Self {
            enabled: true,
            subs: Vec::new(),
            cfg: Cfg::default(),
            dirty: false,
            last_poll: None,
            inflight: false,
            pending: Arc::new(Mutex::new(None)),
        }
    }
}

static SUB_LIST: ListSpec = ListSpec {
    cols: &["UP 主 mid", "推到群号", "备注（可空）"],
    toggle: true,
    blank: &["", "", ""],
    add_label: "＋ 新增订阅",
    keep: 0,
};

static SUB_FIELDS: &[Field] = &[
    int(
        "interval",
        "检查间隔",
        "每个 UP 主多久查一次",
        300,
        60,
        86400,
        "秒",
    ),
    boolean("cover", "带封面图", "推送时附上视频封面", true),
    text(
        "template",
        "推送文案",
        "可用 {name} {title} {url} {mid}",
        "「{name}」更新啦：{title}\n{url}",
    ),
];

static SUB_CMDS: &[Cmd] = &[Cmd {
    name: "订阅",
    aliases: &["sub"],
    usage: "/订阅 加 <mid> [群号] [备注] · /订阅 删 <mid> · /订阅 列表 · /订阅 查 <mid>",
    desc: "订阅 B 站 UP 主投稿，有新视频推到群",
    cooldown: 1,
}];

/// 解析 newlist 返回。
fn parse_newlist(v: &Value) -> Result<Vec<ArcItem>, String> {
    let code = v.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(format!("B 站返回 code={code} {msg}"));
    }
    let arr = v
        .pointer("/data/archives")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(arr
        .iter()
        .filter_map(|a| {
            Some(ArcItem {
                aid: a.get("aid")?.as_i64()?.to_string(),
                bvid: a
                    .get("bvid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                title: a
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                pic: a
                    .get("pic")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .collect())
}

/// 拉一个 UP 主的最新投稿（按发布时间倒序）。
fn poll_one(mid: &str) -> Result<Vec<ArcItem>, String> {
    let url = format!("https://api.bilibili.com/x/web-interface/newlist?mid={mid}&ps=6&pn=1");
    let (body, _) = net::get_bytes(&url, 15, 4, &[("Referer", "https://space.bilibili.com/")])?;
    let text = String::from_utf8_lossy(&body);
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析失败: {e}"))?;
    parse_newlist(&v)
}

impl Plugin for BiliSub {
    fn id(&self) -> &'static str {
        "bili-sub"
    }
    fn name(&self) -> &'static str {
        "B 站订阅"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "订阅 UP 主投稿，有新视频自动推到指定群"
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
        SUB_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        SUB_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let (sub, rest) = match args.split_once(char::is_whitespace) {
            Some((a, b)) => (a, b.trim()),
            None => (args, ""),
        };
        match sub {
            "加" | "add" => {
                let mut it = rest.split_whitespace();
                let Some(mid) = it.next() else {
                    return vec![Out::text(
                        "用法：/订阅 加 <mid> [群号] [备注]（mid 是空间地址里那串数字）",
                    )];
                };
                if !mid.chars().all(|c| c.is_ascii_digit()) {
                    return vec![Out::text("mid 只能是数字，比如 /订阅 加 2")];
                }
                let room = match it.next() {
                    Some(s) if s.chars().all(|c| c.is_ascii_digit()) => s.to_string(),
                    _ => {
                        if ctx.mtype != "group" {
                            return vec![Out::text(
                                "私聊里加订阅要写明群号：/订阅 加 <mid> <群号>",
                            )];
                        }
                        ctx.id.to_string()
                    }
                };
                let note: Vec<&str> = it.collect();
                let note = note.join(" ");
                if let Some(old) = self
                    .subs
                    .iter_mut()
                    .find(|s| s.mid == mid && s.room == room)
                {
                    old.on = true;
                    if !note.is_empty() {
                        old.note = note;
                    }
                    self.dirty = true;
                    return vec![Out::text(format!(
                        "已经订阅过 UP {mid} → 群 {room}，已重新启用"
                    ))];
                }
                self.subs.push(SubItem {
                    mid: mid.to_string(),
                    room: room.clone(),
                    note: if note.is_empty() {
                        format!("UP{mid}")
                    } else {
                        note
                    },
                    on: true,
                    last: String::new(),
                });
                self.dirty = true;
                vec![Out::text(format!(
                    "订阅成功：UP {mid} → 群 {room}。第一次只记基线，之后有新投稿才推"
                ))]
            }
            "删" | "del" => {
                let before = self.subs.len();
                let key: Vec<&str> = rest.split_whitespace().collect();
                if key.len() >= 2 {
                    self.subs.retain(|s| !(s.mid == key[0] && s.room == key[1]));
                } else {
                    self.subs.retain(|s| s.mid != rest.trim());
                }
                self.dirty = true;
                if self.subs.len() < before {
                    vec![Out::text(format!("已删掉订阅 {rest}"))]
                } else {
                    vec![Out::text(format!("没有找到订阅 {rest}"))]
                }
            }
            "列表" | "list" | "" => {
                if self.subs.is_empty() {
                    return vec![Out::text("还没有订阅。用「/订阅 加 <mid>」加一个")];
                }
                let mut s = String::from("B 站订阅：\n");
                for (i, it) in self.subs.iter().enumerate() {
                    let off = if it.on { "" } else { "（已停用）" };
                    let base = if it.last.is_empty() {
                        "待建基线"
                    } else {
                        "监控中"
                    };
                    s.push_str(&format!(
                        "{}. {} → 群 {}  {}{off}  [{base}]\n",
                        i + 1,
                        it.note,
                        it.room,
                        it.mid
                    ));
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "查" | "check" => {
                let mid = rest.trim();
                if mid.is_empty() {
                    return vec![Out::text("用法：/订阅 查 <mid>")];
                }
                match poll_one(mid) {
                    Ok(items) if !items.is_empty() => {
                        let mut s = format!("UP {mid} 最新投稿：\n");
                        for a in items.iter().take(3) {
                            s.push_str(&format!("· {}\n  {}\n", a.title, a.url()));
                        }
                        vec![Out::text(s.trim_end().to_string())]
                    }
                    Ok(_) => vec![Out::text(format!("UP {mid} 没有公开投稿"))],
                    Err(e) => vec![Out::text(format!("查询失败：{e}"))],
                }
            }
            _ => vec![Out::text(
                "用法：/订阅 加 <mid> [群号] · /订阅 删 <mid> · /订阅 列表 · /订阅 查 <mid>",
            )],
        }
    }

    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        let mut outs: Vec<(i64, Out)> = Vec::new();

        // 1）先收后台结果
        let done = { self.pending.lock().ok().and_then(|mut g| g.take()) };
        if let Some(results) = done {
            self.inflight = false;
            let template = {
                let t = self.cfg.s("template").to_string();
                if t.trim().is_empty() {
                    "「{name}」更新啦：{title}\n{url}".to_string()
                } else {
                    t
                }
            };
            let cover = self.cfg.b("cover");
            for (mid, res) in results {
                let items = match res {
                    Ok(v) => v,
                    // 单个 UP 拉失败不打扰群里，只跳过
                    Err(_) => continue,
                };
                let Some(newest) = items.first().cloned() else {
                    continue;
                };
                // 这个 mid 可能同时订了多个群
                let targets: Vec<usize> = self
                    .subs
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.on && s.mid == mid)
                    .map(|(i, _)| i)
                    .collect();
                for i in targets {
                    let room: i64 = self.subs[i].room.trim().parse().unwrap_or(0);
                    if room <= 0 {
                        continue;
                    }
                    if self.subs[i].last.is_empty() {
                        // 首次：只记基线，不推历史
                        self.subs[i].last = newest.aid.clone();
                        self.dirty = true;
                        continue;
                    }
                    if self.subs[i].last == newest.aid {
                        continue;
                    }
                    // 列表是倒序的，取到上次见过的那条为止
                    let fresh: Vec<&ArcItem> = items
                        .iter()
                        .take_while(|a| a.aid != self.subs[i].last)
                        .collect();
                    if fresh.is_empty() {
                        self.subs[i].last = newest.aid.clone();
                        self.dirty = true;
                        continue;
                    }
                    let name = {
                        let n = self.subs[i].note.trim();
                        if n.is_empty() {
                            format!("UP{mid}")
                        } else {
                            n.to_string()
                        }
                    };
                    let text = if fresh.len() == 1 {
                        let a = fresh[0];
                        template
                            .replace("{name}", &name)
                            .replace("{title}", &a.title)
                            .replace("{url}", &a.url())
                            .replace("{mid}", &mid)
                            .replace("{bvid}", &a.bvid)
                    } else {
                        let mut s = format!("「{name}」更新了 {} 个视频：\n", fresh.len());
                        for a in fresh.iter().take(5) {
                            s.push_str(&format!("· {}\n  {}\n", a.title, a.url()));
                        }
                        s.trim_end().to_string()
                    };
                    let mut segs = vec![Segment::text(text)];
                    if cover {
                        let pic = newest.pic.clone();
                        if !pic.is_empty() {
                            let pic = if pic.starts_with("http://") {
                                pic.replacen("http://", "https://", 1)
                            } else {
                                pic
                            };
                            if let Ok(path) = net::download_image(&pic, "bili", 15) {
                                segs.push(Segment::Image(path));
                            }
                        }
                    }
                    outs.push((room, Out::Msg(segs)));
                    self.subs[i].last = newest.aid.clone();
                    self.dirty = true;
                }
            }
        }

        // 2）到点就发起新一轮
        let interval = self.cfg.i("interval").max(60) as u64;
        let due = match self.last_poll {
            Some(t) => t.elapsed().as_secs() >= interval,
            None => true,
        };
        if self.inflight || !due {
            return outs;
        }
        let mut mids: Vec<String> = Vec::new();
        for s in &self.subs {
            if s.on && !s.mid.trim().is_empty() && !mids.contains(&s.mid) {
                mids.push(s.mid.clone());
            }
        }
        if mids.is_empty() {
            return outs;
        }
        self.last_poll = Some(std::time::Instant::now());
        self.inflight = true;
        let slot = Arc::clone(&self.pending);
        std::thread::spawn(move || {
            let mut all = Vec::new();
            for mid in mids {
                let r = poll_one(&mid);
                all.push((mid, r));
                // 两个 UP 之间歇一下，别把接口打急
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            if let Ok(mut g) = slot.lock() {
                *g = Some(all);
            }
        });
        outs
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("mid 是 UP 主空间地址里那串数字（space.bilibili.com/123456）。")
            .text_sm()
            .muted();
        ui.text("第一次订阅只记当前最新一稿做基线，之后有新投稿才推，不会把历史刷出来。")
            .text_sm()
            .muted();
        let mut rows: Vec<Row> = self
            .subs
            .iter()
            .map(|s| Row {
                cells: vec![s.mid.clone(), s.room.clone(), s.note.clone()],
                on: s.on,
            })
            .collect();
        if rows_ui(ui, &mut rows, &SUB_LIST) {
            // 保留每条订阅的基线，按 mid+群 对回去
            let mut next: Vec<SubItem> = Vec::new();
            for r in rows {
                let mid = r.cell(0).trim().to_string();
                let room = r.cell(1).trim().to_string();
                let old = self.subs.iter().find(|s| s.mid == mid && s.room == room);
                next.push(SubItem {
                    last: old.map(|s| s.last.clone()).unwrap_or_default(),
                    mid,
                    room,
                    note: r.cell(2).trim().to_string(),
                    on: r.on,
                });
            }
            self.subs = next;
            self.dirty = true;
        }
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.subs.clear();
        self.last_poll = None;
        self.dirty = true;
    }

    fn save(&self) -> Value {
        let subs: Vec<Value> = self
            .subs
            .iter()
            .map(|s| {
                json!({
                    "mid": s.mid, "room": s.room, "note": s.note, "on": s.on, "last": s.last
                })
            })
            .collect();
        let mut v = json!({ "subs": subs });
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(arr) = v.get("subs").and_then(Value::as_array) {
            self.subs = arr
                .iter()
                .filter_map(|s| {
                    Some(SubItem {
                        mid: s.get("mid")?.as_str()?.to_string(),
                        room: s.get("room")?.as_str()?.to_string(),
                        note: s
                            .get("note")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        on: s.get("on").and_then(Value::as_bool).unwrap_or(true),
                        last: s
                            .get("last")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析投稿列表与链接() {
        let v: Value = serde_json::from_str(
            r#"{"code":0,"data":{"archives":[
                {"aid":1,"bvid":"BV1xx","title":"第一个","pic":"http://i0/x.jpg"},
                {"aid":2,"bvid":"","title":"第二个","pic":""}
            ]}}"#,
        )
        .unwrap();
        let items = parse_newlist(&v).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].aid, "1");
        assert_eq!(items[0].url(), "https://www.bilibili.com/video/BV1xx");
        // 没有 bvid 时退回 av 号链接
        assert_eq!(items[1].url(), "https://www.bilibili.com/video/av2");
    }

    #[test]
    fn 风控返回要报错() {
        let v: Value = serde_json::from_str(r#"{"code":-352,"message":"风控校验失败"}"#).unwrap();
        assert!(parse_newlist(&v).is_err());
    }

    #[test]
    fn 存盘读回保留基线() {
        let mut p = BiliSub::default();
        p.subs.push(SubItem {
            mid: "2".into(),
            room: "123".into(),
            note: "碧诗".into(),
            on: true,
            last: "999".into(),
        });
        let v = p.save();
        let mut q = BiliSub::default();
        q.load(&v);
        assert_eq!(q.subs.len(), 1);
        assert_eq!(q.subs[0].last, "999");
        assert_eq!(q.subs[0].note, "碧诗");
        assert!(q.subs[0].on);
    }
}
