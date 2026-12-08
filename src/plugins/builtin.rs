//! 内置插件（文本类）：关键词回复 / 入群欢迎 / 统计 / 帮助 / 今日人品 /
//! 签到 / 翻译·天气工具箱 / 群管 / 点歌。
//! 图片类（表情包 / 词云 / 随机图）在 media.rs。

use super::*;
use crate::util::clip;
use cpui::Ui;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 从事件 detail 文本里宽松抠一个数字字段（detail 是 JSON 文本的截断片段，
/// 整体 parse 可能失败，按 `"key":` 定位就够用）。
fn pick_i64(text: &str, key: &str) -> Option<i64> {
    let pat = format!("\"{key}\":");
    let i = text.find(&pat)?;
    let rest = &text[i + pat.len()..];
    let s = rest.trim_start().trim_start_matches('"');
    let num: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    num.parse().ok()
}

/// 稳定伪随机（同输入同输出，测试可复现）。
fn hash64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// 今天的日期串（UTC+8），签到 / 人品按天翻新。
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = (secs + 8 * 3600) / 86400;
    // 1970-01-01 是周四（day 0），用蔡勒太麻烦，直接反推 yyyy-mm-dd
    let mut y = 1970;
    let mut d = days;
    loop {
        let len = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
            366
        } else {
            365
        };
        if d < len {
            break;
        }
        d -= len;
        y += 1;
    }
    let mut m = 1;
    let md = [
        31,
        if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for len in md {
        if d < len {
            break;
        }
        d -= len;
        m += 1;
    }
    format!("{y:04}-{m:02}-{:02}", d + 1)
}

// ================= 关键词回复 =================

#[derive(Default)]
pub struct KeywordReply {
    enabled: bool,
    /// 每行 [关键词, 回复]，`on` 是单条启用
    rules: Vec<Row>,
    /// 冷却：(会话, 发送者) → 上次回复时刻
    last: HashMap<(i64, i64), std::time::Instant>,
    cfg: Cfg,
    dirty: bool,
}

static KEYWORD_LIST: ListSpec = ListSpec {
    cols: &["关键词", "回复内容"],
    toggle: true,
    blank: &["", ""],
    add_label: "＋ 新增规则",
    keep: 0,
};

/// 回复内容留空（或写成 {ai}）= 命中后不念固定话术，交给大模型按人格接。
fn is_ai_reply(v: &str) -> bool {
    let t = v.trim();
    t.is_empty() || t.eq_ignore_ascii_case("{ai}")
}

/// system 留空，由主界面在分发时换成当前人格提示词。
fn ai_out(text: &str) -> Out {
    Out::Llm {
        label: "关键词".into(),
        system: String::new(),
        user: text.to_string(),
    }
}

fn reply_out(v: &str, text: &str) -> Out {
    if is_ai_reply(v) {
        ai_out(text)
    } else {
        Out::text(v.trim().to_string())
    }
}

static KEYWORD_FIELDS: &[Field] = &[
    select("mode", "匹配方式", "", "包含", &["包含", "全等", "前缀"]),
    boolean("case", "区分大小写", "", false),
    select(
        "multi",
        "多条命中",
        "一句话里有多个关键词时",
        "只回第一条",
        &["只回第一条", "全部回复", "随机一条"],
    ),
    int("cooldown", "冷却", "同一会话同一人", 0, 0, 600, "秒"),
];

static KEYWORD_CMDS: &[Cmd] = &[
    Cmd {
        name: "关键词",
        aliases: &["kw"],
        usage: "/关键词 加 <词>|<回复> · /关键词 删 <词> · /关键词 列表",
        desc: "管理关键词自动回复",
        cooldown: 1,
    },
    Cmd {
        name: "回复",
        aliases: &[],
        usage: "/回复 你好|喵～",
        desc: "加一条关键词回复（同 /关键词 加）",
        cooldown: 1,
    },
];

impl Plugin for KeywordReply {
    fn id(&self) -> &'static str {
        "keyword-reply"
    }
    fn name(&self) -> &'static str {
        "关键词回复"
    }
    fn version(&self) -> &'static str {
        "0.3.0"
    }
    fn desc(&self) -> &'static str {
        "匹配关键词自动回复，规则可增删改、单条启停"
    }
    fn mark(&self) -> &'static str {
        "词"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        KEYWORD_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let mut out = Vec::new();
        if cmd == "回复" {
            return self.add_rule(args);
        }
        let (sub, rest) = match args.split_once(char::is_whitespace) {
            Some((a, b)) => (a, b.trim()),
            None => (args, ""),
        };
        match sub {
            "加" | "add" => out.extend(self.add_rule(rest)),
            "删" | "del" => {
                let mut rows = self.rules_now();
                let before = rows.len();
                rows.retain(|r| r.cell(0) != rest);
                if rows.len() < before {
                    self.set_rules_now(rows);
                    out.push(Out::text(format!("已删除关键词「{rest}」")));
                } else {
                    out.push(Out::text(format!("没有找到关键词「{rest}」")));
                }
            }
            "列表" | "list" => {
                let rows = self.rules_now();
                if rows.is_empty() {
                    out.push(Out::text("还没有关键词规则。用「/关键词 加 词|回复」添加"));
                } else {
                    let mut s = String::from("关键词规则：\n");
                    for (i, r) in rows.iter().enumerate() {
                        let off = if r.on { "" } else { " (已停用)" };
                        s.push_str(&format!(
                            "{}. {} → {}{off}\n",
                            i + 1,
                            r.cell(0),
                            clip(r.cell(1), 30)
                        ));
                    }
                    out.push(Out::text(s.trim_end().to_string()));
                }
            }
            _ => out.push(Out::text(
                "用法：/关键词 加 <词>|<回复> · /关键词 删 <词> · /关键词 列表",
            )),
        }
        out
    }
    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        // 自己的消息不触发，否则发一条命令也会被自己回
        if ctx.mine {
            return vec![];
        }
        let mode = self.cfg.s("mode");
        let case = self.cfg.b("case");
        let hay = if case {
            text.to_string()
        } else {
            text.to_lowercase()
        };
        // 命中的回复（保持规则添加顺序）；停用或关键词为空的行不参与
        let rows = self.rules_now();
        let hits: Vec<&str> = rows
            .iter()
            .filter(|r| r.on && !r.cell(0).trim().is_empty())
            .filter(|r| {
                let k = if case {
                    r.cell(0).to_string()
                } else {
                    r.cell(0).to_lowercase()
                };
                match mode {
                    "全等" => hay == k,
                    "前缀" => hay.starts_with(&k),
                    _ => hay.contains(&k),
                }
            })
            .map(|r| r.cell(1))
            .collect();
        if hits.is_empty() {
            return vec![];
        }
        let cool = self.cfg.i("cooldown").max(0) as u64;
        if cool > 0 {
            let key = (ctx.id, ctx.uid);
            if let Some(last) = self.last.get(&key) {
                if last.elapsed().as_secs() < cool {
                    return vec![];
                }
            }
            self.last.insert(key, std::time::Instant::now());
            if self.last.len() > 2048 {
                self.last.retain(|_, t| t.elapsed().as_secs() < 600);
            }
        }
        match self.cfg.s("multi") {
            "全部回复" => {
                // 留空 / {ai} 的规则交给大模型；多命中只发一次，免得连环请求
                let mut outs: Vec<Out> = Vec::new();
                let mut ai_sent = false;
                for v in &hits {
                    if is_ai_reply(v) {
                        if !ai_sent {
                            ai_sent = true;
                            outs.push(ai_out(text));
                        }
                    } else {
                        outs.push(Out::text(*v));
                    }
                }
                outs
            }
            "随机一条" => {
                let i = (hash64(text) % hits.len() as u64) as usize;
                vec![reply_out(hits[i], text)]
            }
            _ => vec![reply_out(hits[0], text)],
        }
    }
    fn fields(&self) -> &'static [Field] {
        KEYWORD_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("回复内容留空（或填 {ai}）＝ 命中后让大模型按当前人格自己接话")
            .text_sm()
            .muted();
        let g = self.cfg.group();
        if g != 0 {
            let own = self.cfg.group_value(g, "rules").is_some();
            let t = if own {
                format!("群 {g} 的规则（只影响本群）")
            } else {
                format!("群 {g} 未单独配置，当前继承全局；改一下就会单独存")
            };
            ui.text(t).text_sm().muted();
        }
        let mut rows = self.rules_now();
        if rows_ui(ui, &mut rows, &KEYWORD_LIST) {
            self.set_rules_now(rows);
        }
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.rules.clear();
        self.last.clear();
        self.dirty = true;
    }
    fn save(&self) -> Value {
        let rules: Vec<Value> = self
            .rules
            .iter()
            .map(|r| json!({ "kw": r.cell(0), "reply": r.cell(1), "on": r.on }))
            .collect();
        let mut v = json!({ "rules": rules });
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(rules) = v.get("rules").and_then(Value::as_array) {
            self.rules = rules
                .iter()
                .filter_map(|r| match r {
                    // 旧格式：["关键词", "回复"]
                    Value::Array(a) => Some(Row {
                        cells: vec![
                            a.first()?.as_str()?.to_string(),
                            a.get(1)?.as_str()?.to_string(),
                        ],
                        on: true,
                    }),
                    // 新格式：{kw, reply, on}
                    _ => Some(Row {
                        cells: vec![
                            r.get("kw")?.as_str()?.to_string(),
                            r.get("reply")?.as_str()?.to_string(),
                        ],
                        on: r.get("on").and_then(Value::as_bool).unwrap_or(true),
                    }),
                })
                .collect();
        }
    }
}

impl KeywordReply {
    /// 当前视角的规则：群视角下有覆盖用自己的，否则继承全局。
    fn rules_now(&self) -> Vec<Row> {
        let g = self.cfg.group();
        if g != 0 {
            if let Some(v) = self.cfg.group_value(g, "rules") {
                if let Ok(rows) = serde_json::from_value::<Vec<Row>>(v.clone()) {
                    return rows;
                }
            }
        }
        self.rules.clone()
    }

    /// 写回当前视角；群视角写群层，不动全局。
    fn set_rules_now(&mut self, rows: Vec<Row>) {
        let g = self.cfg.group();
        if g == 0 {
            self.rules = rows;
        } else {
            let v = serde_json::to_value(&rows).unwrap_or(Value::Null);
            self.cfg.set_group_value(g, "rules", v);
        }
        self.dirty = true;
    }

    fn add_rule(&mut self, args: &str) -> Vec<Out> {
        let Some((k, v)) = args.split_once('|') else {
            return vec![Out::text("用法：/关键词 加 <词>|<回复>")];
        };
        let (k, v) = (k.trim().to_string(), v.trim().to_string());
        if k.is_empty() || v.is_empty() {
            return vec![Out::text("关键词和回复都不能为空")];
        }
        let mut rows = self.rules_now();
        rows.retain(|r| r.cell(0) != k);
        rows.push(Row::new(&[&k, &v]));
        self.set_rules_now(rows);
        vec![Out::text(format!("好～有人发「{k}」我就会回"))]
    }
}

// ================= 入群欢迎 =================

pub struct Welcome {
    enabled: bool,
    /// 多套欢迎语，每行一条；多条时随机挑
    templates: Vec<Row>,
    cfg: Cfg,
    dirty: bool,
}

const DEFAULT_WELCOME: &str = "欢迎 {name} 加入本群～";

impl Default for Welcome {
    fn default() -> Self {
        Self {
            enabled: false,
            templates: vec![Row::new(&[DEFAULT_WELCOME])],
            cfg: Cfg::default(),
            dirty: false,
        }
    }
}

static WELCOME_LIST: ListSpec = ListSpec {
    cols: &["欢迎语模板"],
    toggle: true,
    blank: &[""],
    add_label: "＋ 新增模板",
    keep: 1,
};

static WELCOME_FIELDS: &[Field] = &[
    boolean("at_new", "同时 @ 新成员", "", true),
    int("delay", "延迟发送", "防刷屏，0 表示立即", 0, 0, 60, "秒"),
    boolean("bye", "退群通知", "", false),
    multi(
        "bye_template",
        "退群文案",
        "{name} {qq} {group} 可用",
        "{name} 离开了本群",
        2,
    ),
];

static WELCOME_CMDS: &[Cmd] = &[Cmd {
    name: "欢迎语",
    aliases: &["welcome"],
    usage: "/欢迎语 设置 <模板> · 加 <模板> · 删 <序号> · 查看",
    desc: "管理入群欢迎语（{name} {qq} {group} 可用）",
    cooldown: 1,
}];

impl Plugin for Welcome {
    fn id(&self) -> &'static str {
        "welcome"
    }
    fn name(&self) -> &'static str {
        "入群欢迎"
    }
    fn version(&self) -> &'static str {
        "0.3.0"
    }
    fn desc(&self) -> &'static str {
        "有新成员进群时自动发欢迎语，支持多套模板随机"
    }
    fn mark(&self) -> &'static str {
        "迎"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        WELCOME_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let (sub, rest) = match args.split_once(char::is_whitespace) {
            Some((a, b)) => (a, b.trim()),
            None => (args.trim(), ""),
        };
        match sub {
            "设置" => {
                if rest.is_empty() {
                    return vec![Out::text("欢迎语模板不能为空")];
                }
                // 设置 = 改第一套，其余模板保留
                let mut rows = self.tpls_now();
                if let Some(first) = rows.first_mut() {
                    first.cells = vec![rest.to_string()];
                } else {
                    rows.push(Row::new(&[rest]));
                }
                self.set_tpls_now(rows);
                vec![Out::text(format!("第一套欢迎语已改为：{rest}"))]
            }
            "加" => {
                if rest.is_empty() {
                    return vec![Out::text("用法：/欢迎语 加 <模板>")];
                }
                let mut rows = self.tpls_now();
                rows.push(Row::new(&[rest]));
                let n = rows.len();
                self.set_tpls_now(rows);
                vec![Out::text(format!("已添加第 {n} 套欢迎语"))]
            }
            "删" => {
                let Ok(i) = rest.parse::<usize>() else {
                    return vec![Out::text("用法：/欢迎语 删 <序号>（从 1 开始）")];
                };
                let mut rows = self.tpls_now();
                if i == 0 || i > rows.len() || rows.len() <= 1 {
                    return vec![Out::text("序号不对，或者只剩一套模板删不得")];
                }
                rows.remove(i - 1);
                let n = rows.len();
                self.set_tpls_now(rows);
                vec![Out::text(format!("已删除第 {i} 套，剩 {n} 套"))]
            }
            "查看" | "" => {
                let rows = self.tpls_now();
                let mut s = String::from("入群欢迎语：\n");
                for (i, r) in rows.iter().enumerate() {
                    let off = if r.on { "" } else { " (已停用)" };
                    s.push_str(&format!("{}. {}{off}\n", i + 1, r.cell(0)));
                }
                s.push_str("（{name} {qq} {group} 会被替换，多条时随机挑）");
                vec![Out::text(s)]
            }
            _ => vec![Out::text(
                "用法：/欢迎语 设置|加 <模板> · /欢迎语 删 <序号> · /欢迎语 查看",
            )],
        }
    }
    fn on_event(&mut self, kind: &str, detail: &str) -> Vec<Out> {
        let joined = kind == "notice.group_increase"
            || (kind == "notice" && detail.contains("group_increase"));
        let left = kind == "notice.group_decrease"
            || (kind == "notice" && detail.contains("group_decrease"));
        if !joined && !(left && self.cfg.b("bye")) {
            return vec![];
        }
        let uid = pick_i64(detail, "user_id").unwrap_or(0);
        let gid = pick_i64(detail, "group_id").unwrap_or(0);
        let tpl = if joined {
            self.tpl()
        } else {
            self.cfg.s("bye_template").to_string()
        };
        let text = tpl
            .replace("{name}", &format!("[{uid}]"))
            .replace("{qq}", &uid.to_string())
            .replace("{group}", &gid.to_string());
        let mut out = if joined && self.cfg.b("at_new") && uid > 0 {
            Out::Msg(vec![Segment::At(uid), Segment::text(text)])
        } else {
            Out::text(text)
        };
        // 延迟发送：扔到后台线程睡一会儿再回，不卡消息流水线
        let delay = self.cfg.i("delay").clamp(0, 60) as u64;
        if delay > 0 {
            out = Out::Task {
                label: "入群欢迎".into(),
                job: Box::new(move || {
                    std::thread::sleep(std::time::Duration::from_secs(delay));
                    Ok(out)
                }),
            };
        }
        vec![out]
    }
    fn fields(&self) -> &'static [Field] {
        WELCOME_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let rows = self.tpls_now();
        let g = self.cfg.group();
        if g != 0 {
            let own = self.cfg.group_value(g, "templates").is_some();
            let t = if own {
                format!("群 {g} 的欢迎语（只影响本群）")
            } else {
                format!("群 {g} 未单独配置，当前继承全局；改一下就会单独存")
            };
            ui.text(t).text_sm().muted();
        }
        // 预览固定看第一条启用的：真发送时才随机，否则每帧刷新会闪
        let first = rows
            .iter()
            .filter(|r| r.on)
            .map(|r| r.cell(0).trim())
            .find(|t| !t.is_empty())
            .unwrap_or(DEFAULT_WELCOME);
        let n = rows.iter().filter(|r| r.on).count();
        if n > 1 {
            ui.text(format!("预览（{n} 套随机）：{first}"))
                .text_sm()
                .muted();
        } else {
            ui.text(format!("预览：{first}")).text_sm().muted();
        }
        let mut rows = rows;
        if rows_ui(ui, &mut rows, &WELCOME_LIST) {
            self.set_tpls_now(rows);
        }
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.templates = vec![Row::new(&[DEFAULT_WELCOME])];
        self.dirty = true;
    }
    fn save(&self) -> Value {
        let list: Vec<Value> = self
            .templates
            .iter()
            .map(|r| json!({ "t": r.cell(0), "on": r.on }))
            .collect();
        let mut v = json!({ "templates": list });
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(arr) = v.get("templates").and_then(Value::as_array) {
            let rows: Vec<Row> = arr
                .iter()
                .filter_map(|x| match x {
                    // 纯字符串（早期版本）
                    Value::String(s) => Some(Row::new(&[s])),
                    // {t, on}
                    _ => Some(Row {
                        cells: vec![x.get("t")?.as_str()?.to_string()],
                        on: x.get("on").and_then(Value::as_bool).unwrap_or(true),
                    }),
                })
                .collect();
            if !rows.is_empty() {
                self.templates = rows;
            }
        } else if let Some(t) = v.get("template").and_then(Value::as_str) {
            // 旧版单模板
            if !t.trim().is_empty() {
                self.templates = vec![Row::new(&[t])];
            }
        }
        // 旧键迁走后不再写回
        self.cfg.remove("template");
    }
}

impl Welcome {
    /// 当前视角的模板：群视角下有覆盖用自己的，否则继承全局。
    fn tpls_now(&self) -> Vec<Row> {
        let g = self.cfg.group();
        if g != 0 {
            if let Some(v) = self.cfg.group_value(g, "templates") {
                if let Ok(rows) = serde_json::from_value::<Vec<Row>>(v.clone()) {
                    if !rows.is_empty() {
                        return rows;
                    }
                }
            }
        }
        self.templates.clone()
    }

    /// 写回当前视角；群视角写群层，不动全局。
    fn set_tpls_now(&mut self, rows: Vec<Row>) {
        let g = self.cfg.group();
        if g == 0 {
            self.templates = rows;
        } else {
            let v = serde_json::to_value(&rows).unwrap_or(Value::Null);
            self.cfg.set_group_value(g, "templates", v);
        }
        self.dirty = true;
    }

    /// 从启用且非空的模板里挑一条；多条时按时间戳随机。
    fn tpl(&self) -> String {
        let rows = self.tpls_now();
        let list: Vec<&str> = rows
            .iter()
            .filter(|r| r.on)
            .map(|r| r.cell(0).trim())
            .filter(|t| !t.is_empty())
            .collect();
        match list.len() {
            0 => DEFAULT_WELCOME.into(),
            1 => list[0].to_string(),
            n => {
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                list[(seed % n as u64) as usize].to_string()
            }
        }
    }
}

// ================= 消息统计 =================

#[derive(Default)]
pub struct Stats {
    enabled: bool,
    /// (会话) → (消息数, 字数, 发送者 → 条数)
    groups: HashMap<(&'static str, i64), (u64, u64, HashMap<i64, u64>)>,
    cfg: Cfg,
}

static STATS_FIELDS: &[Field] = &[
    int("top_n", "排行榜条数", "", 5, 1, 20, "人"),
    boolean("show_chars", "统计字数", "", true),
    boolean("self_count", "统计机器人自己", "自己的消息也算进去", false),
];

static STATS_CMDS: &[Cmd] = &[Cmd {
    name: "统计",
    aliases: &["stats"],
    usage: "/统计",
    desc: "看看本会话的消息统计",
    cooldown: 3,
}];

impl Plugin for Stats {
    fn id(&self) -> &'static str {
        "stats"
    }
    fn name(&self) -> &'static str {
        "消息统计"
    }
    fn version(&self) -> &'static str {
        "0.2.0"
    }
    fn desc(&self) -> &'static str {
        "统计各会话消息量与活跃成员"
    }
    fn mark(&self) -> &'static str {
        "统"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        STATS_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, _cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        let Some((msgs, chars, users)) = self.groups.get(&(ctx.mtype, ctx.id)) else {
            return vec![Out::text("本会话还没有统计，多聊聊再来～")];
        };
        let top_n = self.cfg.i("top_n").clamp(1, 20) as usize;
        let mut top: Vec<(i64, u64)> = users.iter().map(|(u, c)| (*u, *c)).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1));
        let mut s = if self.cfg.b("show_chars") {
            format!(
                "📊 本会话：{} 条消息 / {} 字 / {} 位发言人\n发言榜：\n",
                msgs,
                chars,
                users.len()
            )
        } else {
            format!(
                "📊 本会话：{} 条消息 / {} 位发言人\n发言榜：\n",
                msgs,
                users.len()
            )
        };
        for (i, (u, c)) in top.iter().take(top_n).enumerate() {
            s.push_str(&format!("{}. [{}] {} 条\n", i + 1, u, c));
        }
        vec![Out::text(s.trim_end().to_string())]
    }
    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        if ctx.mine && !self.cfg.b("self_count") {
            return vec![];
        }
        let e = self.groups.entry((ctx.mtype, ctx.id)).or_default();
        e.0 += 1;
        e.1 += text.chars().count() as u64;
        *e.2.entry(ctx.uid).or_default() += 1;
        vec![]
    }
    fn fields(&self) -> &'static [Field] {
        STATS_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
}

// ================= 帮助 =================

pub struct Help {
    enabled: bool,
    cfg: Cfg,
}

impl Default for Help {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
        }
    }
}

static HELP_FIELDS: &[Field] = &[
    text("prefix", "命令前缀", "帮助里展示的前缀", "/"),
    boolean("show_alias", "显示别名", "例：/签到（打卡、sign）", false),
    boolean(
        "show_version",
        "显示版本号",
        "每组命令后面标插件版本",
        false,
    ),
];

static HELP_CMDS: &[Cmd] = &[Cmd {
    name: "help",
    aliases: &["帮助", "菜单", "menu"],
    usage: "/help",
    desc: "显示全部命令菜单",
    cooldown: 3,
}];

impl Plugin for Help {
    fn id(&self) -> &'static str {
        "help"
    }
    fn name(&self) -> &'static str {
        "帮助菜单"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "自动汇总所有插件命令，随时可查"
    }
    fn mark(&self) -> &'static str {
        "帮"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn fields(&self) -> &'static [Field] {
        HELP_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
    fn commands(&self) -> &'static [Cmd] {
        HELP_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, _args: &str, view: &HostView) -> Vec<Out> {
        let prefix = self.cfg.s("prefix").to_string();
        let show_alias = self.cfg.b("show_alias");
        let show_version = self.cfg.b("show_version");
        let mut s = format!("📖 命令菜单（{prefix}命令 参数 的形式使用）\n");
        let mut last_plugin = "";
        for e in view.cmds {
            if e.plugin != last_plugin {
                let ver = if show_version {
                    format!(" v{}", e.version)
                } else {
                    String::new()
                };
                s.push_str(&format!("\n【{}】{ver}\n", e.plugin));
                last_plugin = e.plugin;
            }
            let mut use_text = e.cmd.usage.to_string();
            if prefix != "/" {
                if let Some(rest) = use_text.strip_prefix('/') {
                    use_text = format!("{prefix}{rest}");
                }
            }
            let alias = if show_alias && !e.cmd.aliases.is_empty() {
                format!("（{}）", e.cmd.aliases.join("、"))
            } else {
                String::new()
            };
            s.push_str(&format!("{use_text}{alias} —— {}\n", e.cmd.desc));
        }
        vec![Out::text(s.trim_end().to_string())]
    }
}

// ================= 今日人品 =================

pub struct Jrrp {
    enabled: bool,
    cfg: Cfg,
}

impl Default for Jrrp {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
        }
    }
}

static JRRP_FIELDS: &[Field] = &[
    text("title", "标题", "发出去的第一行开头", "🍀 今日人品"),
    boolean("comment", "显示评语", "按分数段说一句", true),
    boolean("color", "附带幸运色", "", true),
    boolean("num", "附带幸运数字", "", true),
];

static JRRP_CMDS: &[Cmd] = &[Cmd {
    name: "jrrp",
    aliases: &["今日人品", "人品"],
    usage: "/jrrp",
    desc: "测测今天的人品",
    cooldown: 3,
}];

const LUCKY_COLORS: &[&str] = &["赤", "橙", "金", "松绿", "天青", "靛蓝", "紫罗兰", "珍珠白"];

impl Plugin for Jrrp {
    fn id(&self) -> &'static str {
        "jrrp"
    }
    fn name(&self) -> &'static str {
        "今日人品"
    }
    fn version(&self) -> &'static str {
        "0.1.1"
    }
    fn desc(&self) -> &'static str {
        "每天一次，看看今天运气如何"
    }
    fn mark(&self) -> &'static str {
        "运"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn fields(&self) -> &'static [Field] {
        JRRP_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
    fn commands(&self) -> &'static [Cmd] {
        JRRP_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, _cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        let today = today();
        let v = jrrp_value(ctx.uid, &today);
        let mut s = format!("{}：{v}", self.cfg.s("title"));
        if self.cfg.b("comment") {
            let comment = match v {
                0..=9 => "诸事不宜，早点休息（",
                10..=29 => "今天有点背，走路看路",
                30..=59 => "平平淡淡才是真",
                60..=79 => "运气不错，可以小赌怡情（仅限抽卡）",
                80..=94 => "欧皇附体！快去抽卡！",
                _ => "人品大爆发！今天做什么都顺！",
            };
            s.push('\n');
            s.push_str(comment);
        }
        if self.cfg.b("color") || self.cfg.b("num") {
            let h = hash64(&format!("lucky:{uid}:{today}", uid = ctx.uid));
            if self.cfg.b("color") {
                s.push_str(&format!(
                    "\n幸运色：{}",
                    LUCKY_COLORS[(h % LUCKY_COLORS.len() as u64) as usize]
                ));
            }
            if self.cfg.b("num") {
                let last = if self.cfg.b("color") { " · " } else { "\n" };
                s.push_str(&format!("{last}幸运数字：{}", h / 7 % 100));
            }
        }
        vec![Out::text(s)]
    }
}

fn jrrp_value(uid: i64, date: &str) -> u8 {
    (hash64(&format!("jrrp:{uid}:{date}")) % 101) as u8
}

// ================= 签到 =================

#[derive(Default)]
pub struct Sign {
    enabled: bool,
    /// uid → (日期, 连签天数, 积分, 累计天数)
    users: HashMap<i64, (String, u64, u64, u64)>,
    cfg: Cfg,
    dirty: bool,
}

static SIGN_FIELDS: &[Field] = &[
    int("base", "基础积分", "每次签到固定给", 10, 1, 1000, "分"),
    int(
        "rand",
        "随机浮动",
        "0 表示不随机；实际再加 0..rand",
        20,
        0,
        100,
        "分",
    ),
    int("streak", "连签加成", "每天连签额外加", 2, 0, 100, "分/天"),
    int("top_n", "排行榜条数", "", 10, 1, 50, "人"),
];

static SIGN_CMDS: &[Cmd] = &[
    Cmd {
        name: "签到",
        aliases: &["打卡", "sign"],
        usage: "/签到",
        desc: "每日签到攒积分",
        cooldown: 3,
    },
    Cmd {
        name: "积分",
        aliases: &["我的积分"],
        usage: "/积分",
        desc: "查看我的签到积分",
        cooldown: 3,
    },
    Cmd {
        name: "签到榜",
        aliases: &["积分榜"],
        usage: "/签到榜",
        desc: "积分排行榜",
        cooldown: 5,
    },
];

impl Plugin for Sign {
    fn id(&self) -> &'static str {
        "sign"
    }
    fn name(&self) -> &'static str {
        "每日签到"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "每天签到攒积分，带连签天数和排行榜"
    }
    fn mark(&self) -> &'static str {
        "签"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        SIGN_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        match cmd {
            "积分" => {
                let Some((d, streak, points, days)) = self.users.get(&ctx.uid) else {
                    return vec![Out::text("你还没签过到，发 /签到 试试")];
                };
                vec![Out::text(format!(
                    "💰 积分：{points}\n连续签到：{streak} 天（最近 {d}）\n累计签到：{days} 天"
                ))]
            }
            "签到榜" => {
                let top_n = self.cfg.i("top_n").clamp(1, 50) as usize;
                let mut top: Vec<(i64, u64, u64)> = self
                    .users
                    .iter()
                    .map(|(u, (_, s, p, _))| (*u, *p, *s))
                    .collect();
                top.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
                let mut s = String::from("🏆 签到积分榜：\n");
                for (i, (u, p, streak)) in top.iter().take(top_n).enumerate() {
                    s.push_str(&format!("{}. [{}] {p} 分（连签 {streak} 天）\n", i + 1, u));
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            _ => {
                let today = today();
                let prev = self.users.get(&ctx.uid).cloned();
                match prev {
                    Some((d, streak, points, _days)) if d == today => {
                        vec![Out::text(format!(
                            "今天已经签过啦！当前积分 {points}，连签 {streak} 天"
                        ))]
                    }
                    prev => {
                        let (streak, points, days) = match prev {
                            Some((d, s, p, dy)) => {
                                // 昨天也签了才算连签，否则重新计数
                                let continued = days_ago(&d) == 1;
                                (if continued { s + 1 } else { 1 }, p, dy)
                            }
                            None => (1, 0, 0),
                        };
                        let gain = self.cfg.i("base").max(1) as u64
                            + (hash64(&format!("sign:{}:{}", ctx.uid, today))
                                % (self.cfg.i("rand").max(0) as u64 + 1))
                            + streak.saturating_mul(self.cfg.i("streak").max(0) as u64);
                        let points = points + gain;
                        let days = days + 1;
                        self.users
                            .insert(ctx.uid, (today.clone(), streak, points, days));
                        self.dirty = true;
                        vec![Out::text(format!(
                            "✅ 签到成功！积分 +{gain}（共 {points}）\n连续签到 {streak} 天，累计 {days} 天"
                        ))]
                    }
                }
            }
        }
    }
    fn fields(&self) -> &'static [Field] {
        SIGN_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn save(&self) -> Value {
        let map: HashMap<String, (String, u64, u64, u64)> = self
            .users
            .iter()
            .map(|(u, v)| (u.to_string(), v.clone()))
            .collect();
        let mut out = json!({ "users": map });
        self.cfg.merge_into(&mut out);
        out
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(map) = v.get("users").and_then(Value::as_object) {
            self.users = map
                .iter()
                .filter_map(|(u, v)| {
                    Some((
                        u.parse().ok()?,
                        (
                            v.get(0)?.as_str()?.to_string(),
                            v.get(1)?.as_u64()?,
                            v.get(2)?.as_u64()?,
                            v.get(3)?.as_u64()?,
                        ),
                    ))
                })
                .collect();
        }
    }
}

/// 某个日期串距今天数（0=今天，1=昨天）。
fn days_ago(date: &str) -> i64 {
    day_num(&today()) - day_num(date)
}

fn day_num(date: &str) -> i64 {
    let mut it = date.split('-');
    let y: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1970);
    let m: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let d: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut days = d;
    for yy in 1970..y {
        days += if (yy % 4 == 0 && yy % 100 != 0) || yy % 400 == 0 {
            366
        } else {
            365
        };
    }
    let md = [
        31,
        if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for mm in 0..(m - 1).clamp(0, 11) as usize {
        days += md[mm];
    }
    days
}

// ================= 工具箱：翻译 / 天气 =================

#[derive(Default)]
pub struct ToolBox {
    enabled: bool,
    cfg: Cfg,
}

static TOOLBOX_FIELDS: &[Field] = &[
    text("city", "默认城市", "发 /天气 不带城市时用它", "资阳"),
    select("unit", "温度单位", "", "摄氏度", &["摄氏度", "华氏度"]),
    int("days", "预报天数", "今天起算", 3, 1, 7, "天"),
    select(
        "lang",
        "翻译方向",
        "",
        "中↔英",
        &["中↔英", "中→日", "中→韩", "自动识别"],
    ),
];

static TOOLBOX_CMDS: &[Cmd] = &[
    Cmd {
        name: "翻译",
        aliases: &["fy", "translate"],
        usage: "/翻译 <要翻译的内容>",
        desc: "中英互译（走大模型）",
        cooldown: 5,
    },
    Cmd {
        name: "天气",
        aliases: &["weather"],
        usage: "/天气 <城市>",
        desc: "查天气（wttr.in）",
        cooldown: 5,
    },
];

impl Plugin for ToolBox {
    fn id(&self) -> &'static str {
        "toolbox"
    }
    fn name(&self) -> &'static str {
        "翻译·天气"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "中英互译与城市天气查询"
    }
    fn mark(&self) -> &'static str {
        "译"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        TOOLBOX_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        match cmd {
            "翻译" => {
                if args.trim().is_empty() {
                    return vec![Out::text("用法：/翻译 要翻译的内容")];
                }
                let system = match self.cfg.s("lang") {
                    "中→日" => "你是翻译引擎。把用户消息翻译成日语。只输出译文，不解释。",
                    "中→韩" => "你是翻译引擎。把用户消息翻译成韩语。只输出译文，不解释。",
                    "自动识别" => {
                        "你是翻译引擎。自动判断用户消息的语言：不是中文就翻成中文，是中文就翻成英文。只输出译文，不解释。"
                    }
                    _ => {
                        "你是翻译引擎。把用户消息在中文和英文之间互译：输入是中文就翻成英文，是英文就翻成中文。只输出译文，不解释。"
                    }
                };
                vec![Out::Llm {
                    label: "翻译".into(),
                    system: system.into(),
                    user: args.to_string(),
                }]
            }
            _ => {
                let city = if args.trim().is_empty() {
                    self.cfg.s("city").to_string()
                } else {
                    args.trim().to_string()
                };
                let unit = self.cfg.s("unit").to_string();
                let days = self.cfg.i("days").clamp(1, 7) as usize;
                vec![Out::Task {
                    label: format!("天气:{city}"),
                    job: Box::new(move || fetch_weather(&city, &unit, days)),
                }]
            }
        }
    }
    fn fields(&self) -> &'static [Field] {
        TOOLBOX_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
}

/// wttr.in 天气（免费无 Key）。跑在后台线程，失败给出可读原因。
fn fetch_weather(city: &str, unit: &str, days: usize) -> Result<Out, String> {
    let url = format!("https://wttr.in/{}?format=j1&lang=zh", urlencode(city));
    let resp = ureq::get(&url)
        .set("User-Agent", "curl/8.0")
        .timeout(std::time::Duration::from_secs(15))
        .call()
        .map_err(|e| format!("天气查询失败: {e}"))?;
    let text = resp
        .into_string()
        .map_err(|e| format!("读取天气失败: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("天气数据解析失败: {e}"))?;
    let cur = v
        .pointer("/current_condition/0")
        .ok_or("天气数据里没有当前状况")?;
    let fahrenheit = unit == "华氏度";
    let (tc, tf) = if fahrenheit {
        ("temp_F", "FeelsLikeF")
    } else {
        ("temp_C", "FeelsLikeC")
    };
    let degree = if fahrenheit { "°F" } else { "°C" };
    let get = |p: &str, alt: &str| -> String {
        cur.pointer(p)
            .and_then(Value::as_str)
            .unwrap_or(alt)
            .to_string()
    };
    let temp = get(&format!("/{tc}"), "?");
    let feels = get(&format!("/{tf}"), "?");
    let desc = get("/weatherDesc/0/value", "未知");
    let hum = get("/humidity", "?");
    let wind = get("/windspeedKmph", "?");
    let mut s = format!(
        "🌤 {city} 现在：{desc} {temp}{degree}（体感 {feels}{degree}）\n湿度 {hum}% · 风 {wind}km/h\n"
    );
    if let Some(list) = v.get("weather").and_then(Value::as_array) {
        let (max_key, min_key) = if fahrenheit {
            ("maxtempF", "test_userempF")
        } else {
            ("maxtempC", "test_userempC")
        };
        for (i, d) in list.iter().take(days.clamp(1, 7)).enumerate() {
            let label = ["今天", "明天", "后天"].get(i).copied().unwrap_or("之后");
            let max = d.get(max_key).and_then(Value::as_str).unwrap_or("?");
            let min = d.get(min_key).and_then(Value::as_str).unwrap_or("?");
            let desc = d
                .pointer("/hourly/4/weatherDesc/0/value")
                .and_then(Value::as_str)
                .unwrap_or("");
            s.push_str(&format!("{label} {min}~{max}{degree} {desc}\n"));
        }
    }
    Ok(Out::text(s.trim_end().to_string()))
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ================= 群管：禁言 / 撤回 / 踢 / 谁艾特我 =================

#[derive(Default)]
pub struct ModTool {
    enabled: bool,
    /// (会话, 发送者) → (最近一条消息 id, 收到时刻)
    last_msgs: HashMap<(&'static str, i64, i64), (String, std::time::Instant)>,
    /// 本会话谁 @ 过机器人 → (QQ 号, 昵称, 次数)
    at_log: HashMap<(&'static str, i64), Vec<(i64, String, u64)>>,
    cfg: Cfg,
}

static MOD_FIELDS: &[Field] = &[
    int(
        "mute",
        "默认禁言时长",
        "不带分钟数时用",
        10,
        1,
        1440,
        "分钟",
    ),
    int(
        "mute_max",
        "禁言上限",
        "超过按上限算",
        43200,
        1,
        43200,
        "分钟",
    ),
    int(
        "recall",
        "撤回时间窗",
        "超过就不让撤；0 表示不限",
        0,
        0,
        86400,
        "秒",
    ),
    boolean("receipt", "操作回执", "禁言 / 踢人后在群里回一句", true),
];

static MOD_CMDS: &[Cmd] = &[
    Cmd {
        name: "禁言",
        aliases: &["mute"],
        usage: "/禁言 @某人|QQ号 [分钟]",
        desc: "禁言群成员（默认 10 分钟）",
        cooldown: 1,
    },
    Cmd {
        name: "解禁",
        aliases: &["unmute"],
        usage: "/解禁 @某人|QQ号",
        desc: "解除禁言",
        cooldown: 1,
    },
    Cmd {
        name: "踢人",
        aliases: &["kick"],
        usage: "/踢人 @某人|QQ号",
        desc: "移出群聊",
        cooldown: 1,
    },
    Cmd {
        name: "全员禁言",
        aliases: &["wholeban"],
        usage: "/全员禁言 开|关",
        desc: "开关全员禁言",
        cooldown: 1,
    },
    Cmd {
        name: "撤回",
        aliases: &["recall", "del"],
        usage: "/撤回 [@某人|QQ号]",
        desc: "撤回某人最近消息（不带参数=撤回命令本身）",
        cooldown: 1,
    },
    Cmd {
        name: "谁艾特我",
        aliases: &["whoat"],
        usage: "/谁艾特我",
        desc: "看看谁最近 @ 过我",
        cooldown: 3,
    },
];

impl Plugin for ModTool {
    fn id(&self) -> &'static str {
        "modtools"
    }
    fn name(&self) -> &'static str {
        "群管助手"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "禁言 / 撤回 / 踢人 / 全员禁言 / 谁艾特我"
    }
    fn mark(&self) -> &'static str {
        "管"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        MOD_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, args: &str, view: &HostView) -> Vec<Out> {
        if ctx.mtype != "group" {
            return vec![Out::text("群管命令只能在群里用")];
        }
        match cmd {
            "谁艾特我" => {
                let Some(log) = self.at_log.get(&(ctx.mtype, ctx.id)) else {
                    return vec![Out::text("这个会话还没人 @ 过我")];
                };
                let mut s = String::from("📣 最近 @ 过我的人：\n");
                for (uid, name, n) in log.iter().take(10) {
                    s.push_str(&format!("{} [{uid}] × {n}\n", clip(name, 12)));
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            "全员禁言" => {
                let enable = !matches!(args.trim(), "关" | "off" | "0");
                vec![Out::Action {
                    request: json!({"action": "set_group_whole_ban", "params": {"group_id": ctx.id, "enable": enable}}),
                    reply: None,
                }]
            }
            "撤回" => {
                let target = self.resolve_target(ctx, args);
                let found = match target {
                    Some(t) => self.last_msgs.get(&(ctx.mtype, ctx.id, t)).cloned(),
                    None => Some((ctx.msg_id.clone(), std::time::Instant::now())),
                };
                let Some((msg_id, at)) = found.filter(|(m, _)| !m.is_empty()) else {
                    return vec![Out::text(
                        "没找到可撤回的消息（只能撤回本次运行期间收到的）",
                    )];
                };
                let window = self.cfg.i("recall").max(0) as u64;
                if window > 0 && at.elapsed().as_secs() > window {
                    return vec![Out::text(format!(
                        "这条消息超过 {window} 秒了，按当前设置不让撤回"
                    ))];
                }
                return vec![self.delete_request(ctx, &msg_id, view.chan)];
            }
            _ => {
                let Some(target) = self.resolve_target(ctx, args) else {
                    return vec![Out::text("先 @ 某人或写上 QQ 号，比如：/禁言 @某人 10")];
                };
                // 分钟数：跳过目标 QQ 号那个数字（QQ 也是数字，别把它当时长）
                let max = self.cfg.i("mute_max").clamp(1, 43200);
                let mins: i64 = args
                    .split_whitespace()
                    .filter(|t| t.trim_start_matches('@').parse::<i64>().ok() != Some(target))
                    .find_map(|t| {
                        t.trim_start_matches('@')
                            .parse()
                            .ok()
                            .filter(|n: &i64| (1..=43200).contains(n))
                    })
                    .unwrap_or_else(|| self.cfg.i("mute").clamp(1, max))
                    .min(max);
                let receipt = self.cfg.b("receipt");
                let mut out = match cmd {
                    "禁言" => vec![Out::Action {
                        request: json!({"action": "set_group_ban", "params": {
                            "group_id": ctx.id, "user_id": target, "duration": mins * 60}}),
                        reply: None,
                    }],
                    "解禁" => vec![Out::Action {
                        request: json!({"action": "set_group_ban", "params": {
                            "group_id": ctx.id, "user_id": target, "duration": 0}}),
                        reply: None,
                    }],
                    _ => vec![Out::Action {
                        request: json!({"action": "set_group_kick", "params": {
                            "group_id": ctx.id, "user_id": target}}),
                        reply: None,
                    }],
                };
                if receipt {
                    let text = match cmd {
                        "禁言" => format!("已禁言 {target} {mins} 分钟"),
                        "解禁" => format!("已解除 {target} 的禁言"),
                        _ => format!("已把 {target} 移出本群"),
                    };
                    out.push(Out::text(text));
                }
                out
            }
        }
    }
    fn on_message(&mut self, ctx: &MsgCtx, _text: &str) -> Vec<Out> {
        // 记录每个人最近一条消息，供 /撤回 指名撤回
        if !ctx.msg_id.is_empty() {
            self.last_msgs.insert(
                (ctx.mtype, ctx.id, ctx.uid),
                (ctx.msg_id.clone(), std::time::Instant::now()),
            );
            if self.last_msgs.len() > 2000 {
                self.last_msgs.clear();
            }
        }
        // 谁 @ 了我
        if ctx.at_me && !ctx.mine {
            let log = self.at_log.entry((ctx.mtype, ctx.id)).or_default();
            match log.iter_mut().find(|(u, _, _)| *u == ctx.uid) {
                Some((_, _, n)) => *n += 1,
                None => {
                    log.push((ctx.uid, ctx.name.clone(), 1));
                    if log.len() > 50 {
                        log.remove(0);
                    }
                }
            }
        }
        vec![]
    }
    fn fields(&self) -> &'static [Field] {
        MOD_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
}

impl ModTool {
    /// @ 的第一个人（排除机器人自己）→ 参数里的 QQ 号。
    fn resolve_target(&self, ctx: &MsgCtx, args: &str) -> Option<i64> {
        if let Some(u) = ctx.ats.iter().find(|u| **u != ctx.self_id && **u > 0) {
            return Some(*u);
        }
        args.split_whitespace()
            .find_map(|t| t.trim_start_matches('@').parse::<i64>().ok())
    }

    /// 撤回请求：桥接要 openqq_ref（chatType/peerUid/msgId），WS 要 message_id。
    fn delete_request(&self, ctx: &MsgCtx, msg_id: &str, chan: &str) -> Out {
        if chan == "ws" {
            let mid: i64 = msg_id.parse().unwrap_or(0);
            Out::Action {
                request: json!({"action": "delete_msg", "params": {"message_id": mid}}),
                reply: None,
            }
        } else {
            Out::Action {
                request: json!({"action": "delete_msg", "params": {"openqq_ref": {
                    "chatType": if ctx.mtype == "group" { 2 } else { 1 },
                    "peerUid": ctx.id.to_string(),
                    "msgId": msg_id,
                }}}),
                reply: None,
            }
        }
    }
}

// ================= 点歌 =================

pub struct Music {
    enabled: bool,
    cfg: Cfg,
}

impl Default for Music {
    fn default() -> Self {
        Self {
            enabled: true,
            cfg: Cfg::default(),
        }
    }
}

static MUSIC_FIELDS: &[Field] = &[
    int("limit", "搜索条数", "从结果里取前几条", 5, 1, 20, "首"),
    boolean("all", "列出全部结果", "关掉只发第一首", false),
    text(
        "fallback",
        "搜不到时的提示",
        "",
        "没搜到这首歌，换个关键词试试",
    ),
];

static MUSIC_CMDS: &[Cmd] = &[Cmd {
    name: "点歌",
    aliases: &["music", "song"],
    usage: "/点歌 <歌名或歌手>",
    desc: "搜网易云音乐并分享歌曲链接",
    cooldown: 5,
}];

impl Plugin for Music {
    fn id(&self) -> &'static str {
        "music"
    }
    fn name(&self) -> &'static str {
        "点歌"
    }
    fn version(&self) -> &'static str {
        "0.1.1"
    }
    fn desc(&self) -> &'static str {
        "搜歌并分享网易云音乐链接"
    }
    fn mark(&self) -> &'static str {
        "歌"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn fields(&self) -> &'static [Field] {
        MUSIC_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
    fn commands(&self) -> &'static [Cmd] {
        MUSIC_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let kw = args.trim().to_string();
        if kw.is_empty() {
            return vec![Out::text("用法：/点歌 <歌名或歌手>")];
        }
        let limit = self.cfg.i("limit").clamp(1, 20) as usize;
        let all = self.cfg.b("all");
        let fallback = self.cfg.s("fallback").to_string();
        vec![Out::Task {
            label: format!("点歌:{kw}"),
            job: Box::new(move || search_music(&kw, limit, all, &fallback)),
        }]
    }
}

fn search_music(kw: &str, limit: usize, all: bool, fallback: &str) -> Result<Out, String> {
    let url = format!(
        "https://music.163.com/api/search/get/web?kw={}&type=1&limit={}",
        urlencode(kw),
        limit
    );
    let resp = ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0")
        .set("Referer", "https://music.163.com/")
        .timeout(std::time::Duration::from_secs(12))
        .call()
        .map_err(|e| format!("搜索失败: {e}"))?;
    let text = resp
        .into_string()
        .map_err(|e| format!("读取搜索结果失败: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("搜索结果解析失败: {e}"))?;
    let songs = v
        .pointer("/result/songs")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| fallback.to_string())?;
    let name_of = |song: &Value| -> (String, String, i64) {
        let name = song
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("未知歌曲")
            .to_string();
        let artists = song
            .get("artists")
            .or_else(|| song.get("ar"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("name").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default();
        let id = song.get("id").and_then(Value::as_i64).unwrap_or(0);
        (
            name,
            if artists.is_empty() {
                "未知歌手".into()
            } else {
                artists
            },
            id,
        )
    };
    let total = songs.len();
    if all {
        let mut s = format!("🎵 搜到 {total} 首：\n");
        for (i, song) in songs.iter().take(limit).enumerate() {
            let (name, artists, id) = name_of(song);
            s.push_str(&format!(
                "{}. 《{name}》- {artists}\n   https://music.163.com/m/song/{id}\n",
                i + 1
            ));
        }
        return Ok(Out::text(s.trim_end().to_string()));
    }
    let (name, artists, id) = name_of(&songs[0]);
    Ok(Out::text(format!(
        "🎵 《{name}》- {artists}\n🔗 https://music.163.com/m/song/{id}\n（共搜到 {total} 首，取第一首）"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(uid: i64) -> MsgCtx {
        MsgCtx {
            mtype: "group",
            id: 20002,
            uid,
            self_id: 999,
            mine: uid == 999,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "777".into(),
            name: "测试".into(),
        }
    }

    #[test]
    fn 欢迎语_多套与旧字段迁移() {
        let mut w = Welcome::default();
        // 旧版单模板字段
        w.load(&serde_json::json!({ "template": "欢迎 {name}" }));
        assert_eq!(w.templates.len(), 1);
        assert_eq!(w.tpl(), "欢迎 {name}");
        assert!(w.cfg.s("template").is_empty());

        // 多套
        w.load(&serde_json::json!({ "templates": ["A {name}", "B {name}"] }));
        assert_eq!(w.templates.len(), 2);
        let t = w.tpl();
        assert!(t == "A {name}" || t == "B {name}");

        // 全部停用 → 回落默认
        w.templates.iter_mut().for_each(|r| r.on = false);
        assert_eq!(w.tpl(), DEFAULT_WELCOME);
    }

    #[test]
    fn 欢迎语_停用状态能存回来() {
        let mut w = Welcome::default();
        w.load(&serde_json::json!({
            "templates": [{ "t": "A {name}", "on": true }, { "t": "B {name}", "on": false }]
        }));
        assert_eq!(w.templates.len(), 2);
        assert!(w.templates[0].on);
        assert!(!w.templates[1].on);
        // 存一遍再读
        let saved = w.save();
        let mut w2 = Welcome::default();
        w2.load(&saved);
        assert_eq!(w2.templates[1].cell(0), "B {name}");
        assert!(!w2.templates[1].on);
        // 停用后只剩 A 生效
        assert_eq!(w2.tpl(), "A {name}");
    }

    #[test]
    fn 关键词_新旧格式与单条停用() {
        let mut p = KeywordReply::default();
        // 旧格式：["词", "回复"]
        p.load(&serde_json::json!({ "rules": [["你好", "在的"], ["晚安", "早点睡"]] }));
        assert_eq!(p.rules.len(), 2);
        assert!(p.rules[0].on);

        // 新格式 + 单条停用
        p.load(&serde_json::json!({ "rules": [{ "kw": "晚安", "reply": "睡吧", "on": false }] }));
        assert_eq!(p.rules.len(), 1);
        assert!(!p.rules[0].on);

        let c = ctx(10001);
        // 停用的规则不回复
        assert!(p.on_message(&c, "晚安").is_empty());
        // 打开就回复
        p.rules[0].on = true;
        assert_eq!(p.on_message(&c, "晚安").len(), 1);
    }

    #[test]
    fn 关键词_回复留空交给大模型() {
        let c = ctx(10001);
        // 留空：命中后产出 AI 请求，不发固定话术
        let mut p = KeywordReply::default();
        p.rules.push(Row::new(&["在吗", ""]));
        let outs = p.on_message(&c, "你在吗");
        assert_eq!(outs.len(), 1);
        assert!(matches!(outs[0], Out::Llm { .. }), "留空应该走大模型");

        // 写成 {ai} 等价
        let mut p2 = KeywordReply::default();
        p2.rules.push(Row::new(&["聊聊", "{ai}"]));
        let outs2 = p2.on_message(&c, "聊聊吧");
        assert_eq!(outs2.len(), 1);
        assert!(matches!(outs2[0], Out::Llm { .. }));

        // 有正文的仍是固定话术
        let mut p3 = KeywordReply::default();
        p3.rules.push(Row::new(&["晚安", "早点睡"]));
        let outs3 = p3.on_message(&c, "晚安");
        assert_eq!(outs3.len(), 1);
        assert!(matches!(outs3[0], Out::Msg(_)));

        // 全部回复模式：两条空规则只发一次 AI 请求，别连环调接口
        let mut p4 = KeywordReply::default();
        p4.cfg.set("multi", serde_json::json!("全部回复"));
        p4.rules.push(Row::new(&["你好", ""]));
        p4.rules.push(Row::new(&["在吗", "{ai}"]));
        let outs4 = p4.on_message(&c, "你好在吗");
        assert_eq!(outs4.len(), 1);
        assert!(matches!(outs4[0], Out::Llm { .. }));
    }

    #[test]
    fn 关键词_空关键词不触发() {
        let mut p = KeywordReply::default();
        p.rules.push(Row::new(&["", "不该出现"]));
        let c = ctx(10001);
        assert!(p.on_message(&c, "随便说点什么").is_empty());
    }

    #[test]
    fn 关键词_群覆盖独立且持久() {
        let mut p = KeywordReply::default();
        p.load(
            &serde_json::json!({ "rules": [{ "kw": "全局词", "reply": "全局回复", "on": true }] }),
        );

        // 群 20002 单独改成一套
        p.cfg.set_group(20002);
        let mut rows = p.rules_now();
        rows.clear();
        rows.push(Row::new(&["本群词", "本群回复"]));
        p.set_rules_now(rows);
        assert_eq!(p.rules_now()[0].cell(0), "本群词");

        // 群里发全局词不再命中，发本群词命中
        let c = ctx(10001);
        assert_eq!(p.on_message(&c, "本群词").len(), 1);
        assert!(p.on_message(&c, "全局词").is_empty());

        // 回到全局视角，原规则没被动过
        p.cfg.set_group(0);
        assert_eq!(p.rules_now()[0].cell(0), "全局词");

        // 存盘 → 重载，群覆盖还在（by_group 里带着列表）
        let v = p.save();
        assert!(v["by_group"]["20002"]["rules"].is_array());
        let mut p2 = KeywordReply::default();
        p2.load(&v);
        p2.cfg.set_group(20002);
        assert_eq!(p2.rules_now()[0].cell(0), "本群词");
        p2.cfg.set_group(0);
        assert_eq!(p2.rules_now()[0].cell(0), "全局词");
    }

    #[test]
    fn parse_command_解析() {
        assert_eq!(parse_command("/help"), Some(("help", "")));
        assert_eq!(parse_command("/签到  "), Some(("签到", "")));
        assert_eq!(parse_command("/禁言 @某人 10"), Some(("禁言", "@某人 10")));
        assert_eq!(parse_command("普通消息"), None);
    }

    #[test]
    fn jrrp_同人同天稳定() {
        let a = jrrp_value(10001, "2026-12-02");
        let b = jrrp_value(10001, "2026-12-02");
        assert_eq!(a, b);
        assert!(a <= 100);
    }

    #[test]
    fn 签到_连签逻辑() {
        let mut sign = Sign::default();
        sign.enabled = true;
        let c = ctx(10001);
        // 第一次签到
        let out = sign.on_command(
            &c,
            "签到",
            "",
            &HostView {
                cmds: &[],
                last_image: None,
                chan: "",
            },
        );
        assert_eq!(out.len(), 1);
        // 同一天再签被拒
        let out2 = sign.on_command(
            &c,
            "签到",
            "",
            &HostView {
                cmds: &[],
                last_image: None,
                chan: "",
            },
        );
        assert!(sign.users.get(&10001).unwrap().1 >= 1);
        assert_eq!(out2.len(), 1);
    }

    #[test]
    fn 日期_天数差() {
        assert_eq!(days_ago(&today()), 0);
    }

    #[test]
    fn pick_i64_宽松抠字段() {
        assert_eq!(pick_i64(r#"{"user_id":123,"x":1}"#, "user_id"), Some(123));
        assert_eq!(pick_i64(r#"{"user_id":"456"}"#, "user_id"), Some(456));
        assert_eq!(pick_i64("{}", "user_id"), None);
    }
}
