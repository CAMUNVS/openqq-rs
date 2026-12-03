//! 长期记忆（简化版 RAG）：按会话攒"关于对方的事"，下次聊天挑相关的塞进 system。
//!
//! 不向量化、不调外部服务：中文按 2-gram 重合度打分，英文按单词，零依赖也够用。
//! 想要真 RAG 时，把 `recall` 换成 embeddings + 余弦即可，其余不用动。

use super::*;
use cpui::Ui;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone)]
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

pub struct Memory {
    enabled: bool,
    cfg: Cfg,
    /// "group:123" / "private:456" → 条目（旧的在前）
    store: HashMap<String, Vec<MemItem>>,
    dirty: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self { enabled: true, cfg: Cfg::default(), store: HashMap::new(), dirty: false }
    }
}

static MEM_FIELDS: &[Field] = &[
    boolean("auto", "自动记事", "抓到「我叫 / 我喜欢 / 我住」这类自述就记一条", true),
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
        admin_only: false,
        cooldown: 2,
    },
    Cmd {
        name: "记忆",
        aliases: &["mem"],
        usage: "/记忆 · /忘掉 <关键词>",
        desc: "看看记住了什么",
        admin_only: false,
        cooldown: 2,
    },
    Cmd {
        name: "忘掉",
        aliases: &["forget"],
        usage: "/忘掉 <关键词> · /忘掉 全部",
        desc: "删掉记忆",
        admin_only: false,
        cooldown: 2,
    },
];

/// 自述信号词：命中才自动记。
const CUES: &[&str] = &[
    "我叫", "我是", "我的名字", "我喜欢", "我爱", "我住", "我家", "我在", "我生日",
    "我今年", "我养", "我玩", "我学", "我读", "我工作", "我上班", "我讨厌", "我怕",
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
    let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation()).collect();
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

/// 相关度：query 的 gram 在记忆里出现几次。
fn score(query: &str, item: &str) -> usize {
    let q = grams(query);
    if q.is_empty() {
        return 0;
    }
    let hay = item.to_lowercase();
    let hg = grams(&hay);
    q.iter().filter(|g| hg.iter().any(|h| h == *g)).count()
}

impl Memory {
    fn bucket(&self, mtype: &str, id: i64) -> &Vec<MemItem> {
        static EMPTY: Vec<MemItem> = Vec::new();
        self.store.get(&key_of(mtype, id)).unwrap_or(&EMPTY)
    }

    fn push(&mut self, mtype: &str, id: i64, who: &str, text: &str, auto: bool) {
        let text: String = text.chars().take(80).collect();
        let t = text.trim();
        if t.chars().count() < 2 {
            return;
        }
        let keep = self.cfg.i("keep").max(10) as usize;
        let v = self.store.entry(key_of(mtype, id)).or_default();
        // 同一句话说两遍不重复记
        if v.iter().any(|i| i.text == t) {
            return;
        }
        v.push(MemItem { text: t.to_string(), who: who.to_string(), ts: now_ts(), auto });
        if v.len() > keep {
            let cut = v.len() - keep;
            v.drain(0..cut);
        }
        self.dirty = true;
    }

    /// 挑相关记忆：先按分数，分数为 0 的再按"最近"补齐。
    fn recall(&self, mtype: &str, id: i64, query: &str) -> Vec<MemItem> {
        let n = self.cfg.i("inject").max(0) as usize;
        if n == 0 {
            return vec![];
        }
        let all = self.bucket(mtype, id);
        if all.is_empty() {
            return vec![];
        }
        let mut scored: Vec<(usize, &MemItem)> = all.iter().map(|i| (score(query, &i.text), i)).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.ts.cmp(&a.1.ts)));
        let mut picked: Vec<MemItem> = scored
            .iter()
            .filter(|(s, _)| *s > 0)
            .take(n)
            .map(|(_, i)| (*i).clone())
            .collect();
        if picked.is_empty() && self.cfg.b("recent") {
            picked = all.iter().rev().take(n.min(2)).cloned().collect();
            picked.reverse();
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
        "0.1.0"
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
                let who = if ctx.name.is_empty() { format!("{}", ctx.uid) } else { ctx.name.clone() };
                self.push(ctx.mtype, ctx.id, &who, t, false);
                vec![Out::text("记下了。")]
            }
            "记忆" | "mem" => {
                let all = self.bucket(ctx.mtype, ctx.id);
                if all.is_empty() {
                    return vec![Out::text("这个会话还没记过东西。发「/记住 xxx」或直接聊自己的事")];
                }
                let mut s = format!("这个会话记了 {} 条：\n", all.len());
                for i in all.iter().rev().take(20) {
                    let who = if i.who.is_empty() { String::new() } else { format!("{}：", i.who) };
                    s.push_str(&format!("· {who}{}\n", i.text));
                }
                if all.len() > 20 {
                    s.push_str("（只显示最近 20 条）");
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "忘掉" | "forget" => {
                let k = args.trim();
                if k.is_empty() {
                    return vec![Out::text("用法：/忘掉 <关键词>，或者 /忘掉 全部")];
                }
                let key = key_of(ctx.mtype, ctx.id);
                let Some(v) = self.store.get_mut(&key) else {
                    return vec![Out::text("这个会话本来就没记东西")];
                };
                let before = v.len();
                if k == "全部" || k == "all" {
                    v.clear();
                } else {
                    v.retain(|i| !i.text.contains(k) && !i.who.contains(k));
                }
                let n = before - v.len();
                self.dirty = true;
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
        let who = if ctx.name.is_empty() { format!("{}", ctx.uid) } else { ctx.name.clone() };
        self.push(ctx.mtype, ctx.id, &who, t, true);
        vec![]
    }

    fn memory_hint(&self, mtype: &str, id: i64, query: &str) -> Option<String> {
        let picked = self.recall(mtype, id, query);
        if picked.is_empty() {
            return None;
        }
        let mut s = String::from("【你记得的事】下面是你之前记下的、跟这次对话有关的片段，自然地用，别逐条复述：\n");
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
        let key = if g != 0 { format!("group:{g}") } else { String::new() };
        let n = if key.is_empty() { 0 } else { self.store.get(&key).map(|v| v.len()).unwrap_or(0) };
        if !key.is_empty() {
            ui.text(format!("本群已记 {n} 条")).text_sm().muted();
        }
        ui.text("简化版记忆：按 2-gram 重合度挑相关条目，不走向量库。群里的记忆按群共享，条目带说话人。")
            .text_sm()
            .muted();
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.store.clear();
        self.dirty = true;
    }

    fn save(&self) -> Value {
        let mut sessions = serde_json::Map::new();
        for (k, v) in &self.store {
            let arr: Vec<Value> = v
                .iter()
                .map(|i| json!({ "text": i.text, "who": i.who, "ts": i.ts, "auto": i.auto }))
                .collect();
            sessions.insert(k.clone(), Value::Array(arr));
        }
        let mut v = json!({ "sessions": Value::Object(sessions) });
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        self.store.clear();
        if let Some(map) = v.get("sessions").and_then(Value::as_object) {
            for (k, arr) in map {
                let items: Vec<MemItem> = arr
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|i| {
                                Some(MemItem {
                                    text: i.get("text")?.as_str()?.to_string(),
                                    who: i.get("who").and_then(Value::as_str).unwrap_or("").to_string(),
                                    ts: i.get("ts").and_then(Value::as_i64).unwrap_or(0),
                                    auto: i.get("auto").and_then(Value::as_bool).unwrap_or(true),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !items.is_empty() {
                    self.store.insert(k.clone(), items);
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

    #[test]
    fn 相关记忆排在前面() {
        let mut m = fresh();
        m.push("group", 1, "小明", "我喜欢吃草莓", true);
        m.push("group", 1, "小红", "我住在成都", true);
        let hit = m.recall("group", 1, "你喜欢吃什么水果");
        assert_eq!(hit.len(), 1);
        assert!(hit[0].text.contains("草莓"));
    }

    #[test]
    fn 没有相关就取最近几条() {
        let mut m = fresh();
        m.push("group", 1, "小明", "我喜欢吃草莓", true);
        m.push("group", 1, "小红", "我住在成都", true);
        let hit = m.recall("group", 1, "今天天气怎么样");
        assert!(!hit.is_empty());
        assert!(hit.iter().any(|i| i.text.contains("成都")));
    }

    #[test]
    fn 同一句不重复记且超限丢最旧() {
        let mut m = fresh();
        m.push("group", 1, "a", "我喜欢猫", true);
        m.push("group", 1, "a", "我喜欢猫", true);
        assert_eq!(m.bucket("group", 1).len(), 1);
        // keep 默认 200，手动塞过界看裁剪
        m.cfg_mut().set("keep", json!(10));
        for i in 0..15 {
            m.push("group", 1, "a", &format!("第{i}句话我记住了"), true);
        }
        assert_eq!(m.bucket("group", 1).len(), 10);
    }

    #[test]
    fn 提示词带上说话人() {
        let mut m = fresh();
        m.push("group", 7, "小明", "我养了一只叫年糕的猫", true);
        let hint = m.memory_hint("group", 7, "年糕最近怎么样").unwrap();
        assert!(hint.contains("小明：我养了一只叫年糕的猫"));
        assert!(hint.contains("你记得的事"));
    }

    #[test]
    fn 会话之间互不串() {
        let mut m = fresh();
        m.push("group", 1, "a", "我喜欢猫", true);
        assert!(m.memory_hint("group", 2, "猫").is_none());
    }

    #[test]
    fn 存盘读回() {
        let mut m = fresh();
        m.push("private", 42, "阿鱼", "我生日是三月七号", false);
        let v = m.save();
        let mut q = fresh();
        q.load(&v);
        let items = q.bucket("private", 42);
        assert_eq!(items.len(), 1);
        assert!(!items[0].auto);
        assert_eq!(items[0].who, "阿鱼");
    }
}
