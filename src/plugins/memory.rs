//! 长期记忆：按会话攒"关于对方的事"，下次聊天挑相关的塞进 system。
//!
//! 数据在 SQLite（`data/agent.db`），不再整份 JSON 重写；条目上限在写的时候裁。
//! 检索还是零依赖的字符 2-gram：中文按相邻两字，英文按单词，算覆盖率而不是绝对值，
//! 短句不至于被长句压死。要换真 embedding 时只动 `recall` 的打分，其余不用碰。

use super::*;
use crate::store::{self, MemRow};
use cpui::Ui;
use serde_json::{Value, json};

#[derive(Clone)]
#[allow(dead_code)] // ts / auto 目前只用于落库和以后排序
pub struct MemItem {
    /// 原句（截断到 80 字）
    pub text: String,
    /// 谁说的（群名片 / 昵称），注入时带上，避免张冠李戴
    pub who: String,
    /// unix 秒
    pub ts: i64,
    /// 自动抓的还是 /记住 手动记的
    pub auto: bool,
}

impl From<MemRow> for MemItem {
    fn from(r: MemRow) -> Self {
        Self {
            text: r.text,
            who: r.who,
            ts: r.ts,
            auto: r.auto,
        }
    }
}

pub struct Memory {
    enabled: bool,
    cfg: Cfg,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
        }
    }
}

static MEM_FIELDS: &[Field] = &[
    boolean(
        "auto",
        "自动记事",
        "抓到「我叫 / 我喜欢 / 我住」这类自述就记一条",
        true,
    ),
    int("keep", "每会话最多记", "超了丢最旧的", 200, 10, 2000, "条"),
    int("inject", "每次注入", "挑几条给大模型参考", 3, 0, 10, "条"),
    boolean("recent", "没相关记忆时", "带上最近几条，保持对话连贯", true),
];

static MEM_CMDS: &[Cmd] = &[
    Cmd {
        name: "记住",
        aliases: &["remember"],
        usage: "/记住 <内容>",
        desc: "让机器人记住一件事",
        cooldown: 2,
    },
    Cmd {
        name: "记忆",
        aliases: &["mem"],
        usage: "/记忆 · /忘掉 <关键词>",
        desc: "看看记住了什么",
        cooldown: 2,
    },
    Cmd {
        name: "忘掉",
        aliases: &["forget"],
        usage: "/忘掉 <关键词> · /忘掉 全部",
        desc: "删掉记忆",
        cooldown: 2,
    },
];

/// 自述信号词：命中才自动记。
const CUES: &[&str] = &[
    "我叫",
    "我是",
    "我的名字",
    "我喜欢",
    "我爱",
    "我住",
    "我家",
    "我在",
    "我生日",
    "我今年",
    "我养",
    "我玩",
    "我学",
    "我读",
    "我工作",
    "我上班",
    "我讨厌",
    "我怕",
];

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn key_of(mtype: &str, id: i64) -> String {
    format!("{mtype}:{id}")
}

/// 中文 2-gram + 英文单词。
fn grams(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = s
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .collect();
    for w in chars.windows(2) {
        out.push(w.iter().collect());
    }
    for w in s.split(|c: char| !c.is_alphanumeric()) {
        let w = w.trim();
        if w.len() >= 2 && w.chars().all(|c| c.is_ascii_alphanumeric()) {
            out.push(w.to_lowercase());
        }
    }
    out
}

/// 相关度：query 的 gram 有多少比例出现在记忆里（0~1），点名到人再补一点。
fn score(query: &str, item: &str, who: &str) -> f32 {
    let q = grams(query);
    if q.is_empty() {
        return 0.0;
    }
    let hg = grams(&item.to_lowercase());
    let hit = q.iter().filter(|g| hg.iter().any(|h| h == *g)).count();
    let cover = hit as f32 / q.len() as f32;
    let named = if !who.is_empty() && query.contains(who) {
        0.25
    } else {
        0.0
    };
    cover + named
}

impl Memory {
    fn session(&self, mtype: &str, id: i64) -> String {
        key_of(mtype, id)
    }

    fn push(&mut self, mtype: &str, id: i64, who: &str, text: &str, auto: bool) {
        let text: String = text.chars().take(80).collect();
        let t = text.trim();
        if t.chars().count() < 2 {
            return;
        }
        let key = self.session(mtype, id);
        if store::mem_add(&key, who, t, auto, now_ts()).is_none() {
            return;
        }
        let keep = self.cfg.i("keep").max(10) as usize;
        store::mem_trim(&key, keep);
    }

    /// 挑相关记忆：按覆盖率排，分数为 0 的再按"最近"补齐。
    fn recall(&self, mtype: &str, id: i64, query: &str) -> Vec<MemItem> {
        let n = self.cfg.i("inject").max(0) as usize;
        if n == 0 {
            return vec![];
        }
        let all = store::mem_all(&self.session(mtype, id));
        if all.is_empty() {
            return vec![];
        }
        let mut scored: Vec<(f32, MemRow)> = all
            .into_iter()
            .map(|r| {
                let s = score(query, &r.text, &r.who);
                (s, r)
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.1.ts.cmp(&a.1.ts))
        });
        let mut picked: Vec<MemItem> = scored
            .iter()
            .filter(|(s, _)| *s > 0.0)
            .take(n)
            .map(|(_, r)| r.clone().into())
            .collect();
        if picked.is_empty() && self.cfg.b("recent") {
            let mut recent = store::mem_recent(&self.session(mtype, id), n.min(2));
            recent.reverse();
            picked = recent.into_iter().map(MemItem::from).collect();
        }
        picked
    }
}

impl Plugin for Memory {
    fn id(&self) -> &'static str {
        "memory"
    }
    fn name(&self) -> &'static str {
        "长期记忆"
    }
    fn version(&self) -> &'static str {
        "0.2.0"
    }
    fn desc(&self) -> &'static str {
        "记住群里聊过的个人信息，聊天时按相关度带上"
    }
    fn mark(&self) -> &'static str {
        "忆"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        MEM_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        MEM_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        match cmd {
            "记住" | "remember" => {
                let t = args.trim();
                if t.is_empty() {
                    return vec![Out::text("用法：/记住 我喜欢吃草莓")];
                }
                let who = if ctx.name.is_empty() {
                    format!("{}", ctx.uid)
                } else {
                    ctx.name.clone()
                };
                self.push(ctx.mtype, ctx.id, &who, t, false);
                vec![Out::text("记下了。")]
            }
            "记忆" | "mem" => {
                let key = self.session(ctx.mtype, ctx.id);
                let n = store::mem_count(&key);
                if n == 0 {
                    return vec![Out::text(
                        "这个会话还没记过东西。发「/记住 xxx」或直接聊自己的事",
                    )];
                }
                let mut s = format!("这个会话记了 {n} 条：\n");
                for r in store::mem_recent(&key, 20) {
                    let who = if r.who.is_empty() {
                        String::new()
                    } else {
                        format!("{}：", r.who)
                    };
                    s.push_str(&format!("· {who}{}\n", r.text));
                }
                if n > 20 {
                    s.push_str("（只显示最近 20 条）");
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "忘掉" | "forget" => {
                let k = args.trim();
                if k.is_empty() {
                    return vec![Out::text("用法：/忘掉 <关键词>，或者 /忘掉 全部")];
                }
                let key = self.session(ctx.mtype, ctx.id);
                let all = k == "全部" || k == "all";
                let n = store::mem_del(&key, if all { "" } else { k });
                if n == 0 {
                    vec![Out::text(format!("没有含「{k}」的记忆"))]
                } else {
                    vec![Out::text(format!("忘掉了 {n} 条"))]
                }
            }
            _ => vec![],
        }
    }

    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        if ctx.mine || !self.cfg.b("auto") {
            return vec![];
        }
        let t = text.trim();
        // 命令不记、太短太长不记
        if t.starts_with('/') || t.chars().count() < 4 || t.chars().count() > 80 {
            return vec![];
        }
        if !CUES.iter().any(|c| t.contains(c)) {
            return vec![];
        }
        let who = if ctx.name.is_empty() {
            format!("{}", ctx.uid)
        } else {
            ctx.name.clone()
        };
        self.push(ctx.mtype, ctx.id, &who, t, true);
        vec![]
    }

    fn memory_hint(&self, mtype: &str, id: i64, query: &str) -> Option<String> {
        let picked = self.recall(mtype, id, query);
        if picked.is_empty() {
            return None;
        }
        let mut s = String::from(
            "【你记得的事】下面是你之前记下的、跟这次对话有关的片段，自然地用，别逐条复述：\n",
        );
        for i in &picked {
            if i.who.is_empty() {
                s.push_str(&format!("- {}\n", i.text));
            } else {
                s.push_str(&format!("- {}：{}\n", i.who, i.text));
            }
        }
        Some(s.trim_end().to_string())
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let g = self.cfg.group();
        if g != 0 {
            let n = store::mem_count(&format!("group:{g}"));
            ui.text(format!("本群已记 {n} 条")).text_sm().muted();
        }
        ui.text("记忆存在 data/agent.db（SQLite）。检索按 2-gram 覆盖率排序，群里的记忆按群共享，条目带说话人。")
            .text_sm()
            .muted();
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        store::mem_clear_all();
    }

    /// 现在数据在库里，JSON 只留配置。
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        // 老版本把条目塞在 JSON 里，这里顺手搬进库（唯一索引保幂等）。
        if let Some(map) = v.get("sessions").and_then(Value::as_object) {
            for (session, arr) in map {
                let Some(items) = arr.as_array() else {
                    continue;
                };
                for it in items {
                    let Some(text) = it.get("text").and_then(Value::as_str) else {
                        continue;
                    };
                    let who = it.get("who").and_then(Value::as_str).unwrap_or("");
                    let ts = it.get("ts").and_then(Value::as_i64).unwrap_or(0);
                    let auto = it.get("auto").and_then(Value::as_bool).unwrap_or(true);
                    store::mem_add(session, who, text, auto, ts);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Memory {
        let mut m = Memory::default();
        let fields = m.fields();
        m.cfg_mut().ensure(fields);
        m
    }

    /// 每个用例用自己的 session，避免并行测试互相踩。
    fn clean(mtype: &str, id: i64) {
        store::mem_del(&key_of(mtype, id), "");
    }

    #[test]
    fn 相关记忆排在前面() {
        let (t, id) = ("group", 90001);
        clean(t, id);
        let mut m = fresh();
        m.push(t, id, "小明", "我喜欢吃草莓", true);
        m.push(t, id, "小红", "我住在成都", true);
        let hit = m.recall(t, id, "你喜欢吃什么水果");
        assert_eq!(hit.len(), 1);
        assert!(hit[0].text.contains("草莓"));
        clean(t, id);
    }

    #[test]
    fn 没有相关就取最近几条() {
        let (t, id) = ("group", 90002);
        clean(t, id);
        let mut m = fresh();
        m.push(t, id, "小明", "我喜欢吃草莓", true);
        m.push(t, id, "小红", "我住在成都", true);
        let hit = m.recall(t, id, "今天天气怎么样");
        assert!(!hit.is_empty());
        assert!(hit.iter().any(|i| i.text.contains("成都")));
        clean(t, id);
    }

    #[test]
    fn 同一句不重复记且超限丢最旧() {
        let (t, id) = ("group", 90003);
        clean(t, id);
        let mut m = fresh();
        m.push(t, id, "a", "我喜欢猫", true);
        m.push(t, id, "a", "我喜欢猫", true);
        assert_eq!(store::mem_count(&key_of(t, id)), 1);
        m.cfg_mut().set("keep", json!(10));
        for i in 0..15 {
            m.push(t, id, "a", &format!("第{i}句话我记住了"), true);
        }
        assert_eq!(store::mem_count(&key_of(t, id)), 10);
        clean(t, id);
    }

    #[test]
    fn 提示词带上说话人() {
        let (t, id) = ("group", 90004);
        clean(t, id);
        let mut m = fresh();
        m.push(t, id, "小明", "我养了一只叫年糕的猫", true);
        let hint = m.memory_hint(t, id, "年糕最近怎么样").unwrap();
        assert!(hint.contains("小明：我养了一只叫年糕的猫"));
        assert!(hint.contains("你记得的事"));
        clean(t, id);
    }

    #[test]
    fn 会话之间互不串() {
        let (t, a, b) = ("group", 90005, 90006);
        clean(t, a);
        clean(t, b);
        let mut m = fresh();
        m.push(t, a, "a", "我喜欢猫", true);
        assert!(m.memory_hint(t, b, "猫").is_none());
        clean(t, a);
    }

    #[test]
    fn 存盘读回() {
        let (t, id) = ("private", 90007);
        clean(t, id);
        let mut m = fresh();
        m.push(t, id, "阿鱼", "我生日是三月七号", false);
        // 新实例直接查库，数据不依赖内存副本
        let _q = fresh();
        let items = store::mem_all(&key_of(t, id));
        assert_eq!(items.len(), 1);
        assert!(!items[0].auto);
        assert_eq!(items[0].who, "阿鱼");
        clean(t, id);
    }
}
