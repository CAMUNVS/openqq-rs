//! 搬运转发：把源群的聊天记录实时转到目标群。
//!
//! 只能搬文本和图片——消息段模型就这三种，语音 / 视频 / 文件 / 卡片搬不了，
//! 卡片在桥接层会被拍平成文本，这点没法绕。
//!
//! 防环靠两道锁：
//! 1. 加规则时拒绝源=目标；
//! 2. 转发出去的消息带 `[搬]` 前缀，收到带这个前缀的消息直接跳过，
//!    这样 A→B、B→A 同时存在也不会来回弹。

use super::*;
use cpui::Ui;
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Default)]
pub struct FwdRule {
    /// 源群号
    pub src: String,
    /// 目标群号
    pub dst: String,
    /// 备注 / 来源显示名
    pub note: String,
    pub on: bool,
}

pub struct Forward {
    enabled: bool,
    rules: Vec<FwdRule>,
    cfg: Cfg,
    dirty: bool,
    /// 限流：(源, 目标) → (窗口起点, 已转条数)
    rate: HashMap<(String, String), (std::time::Instant, u32)>,
}

impl Default for Forward {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
            cfg: Cfg::default(),
            dirty: false,
            rate: HashMap::new(),
        }
    }
}

static FWD_LIST: ListSpec = ListSpec {
    cols: &["源群号", "目标群号", "备注（可空）"],
    toggle: true,
    blank: &["", "", ""],
    add_label: "＋ 新增搬运规则",
    keep: 0,
};

static FWD_FIELDS: &[Field] = &[
    boolean("nick", "带上发送者", "格式：[来源] 昵称：内容", true),
    boolean("image", "转发图片", "文本 + 图片一起转", true),
    boolean("skip_cmd", "跳过命令", "以 / 开头的消息不转", true),
    text("tag", "来源标记", "带这个前缀的消息不再转发（防环）", "[搬]"),
    int("limit", "每分钟上限", "单条规则每分钟最多转几条，0 = 不限", 30, 0, 500, "条"),
];

static FWD_CMDS: &[Cmd] = &[Cmd {
    name: "搬运",
    aliases: &["forward", "搬史"],
    usage: "/搬运 加 <源群> <目标群> [备注] · /搬运 删 <源群> · /搬运 列表",
    desc: "把源群的聊天记录转到目标群",
    admin_only: true,
    cooldown: 1,
}];

impl Forward {
    /// 限流：每分钟每规则最多 limit 条，返回 false 表示这条要丢。
    fn pass_rate(&mut self, src: &str, dst: &str, limit: u32) -> bool {
        if limit == 0 {
            return true;
        }
        let e = self
            .rate
            .entry((src.to_string(), dst.to_string()))
            .or_insert((std::time::Instant::now(), 0));
        if e.0.elapsed().as_secs() >= 60 {
            *e = (std::time::Instant::now(), 0);
        }
        if e.1 >= limit {
            return false;
        }
        e.1 += 1;
        true
    }

    /// 把一条消息拼成转发用的消息段。
    fn build(&self, rule: &FwdRule, ctx: &MsgCtx, text: &str) -> OutMsg {
        let tag = self.cfg.s("tag").to_string();
        let nick = self.cfg.b("nick");
        let with_img = self.cfg.b("image");
        let label = {
            let n = rule.note.trim();
            if n.is_empty() {
                format!("群{}", rule.src)
            } else {
                n.to_string()
            }
        };
        let mut head = String::new();
        let t = tag.trim();
        if !t.is_empty() {
            head.push_str(t);
        }
        if nick {
            if !head.is_empty() {
                head.push(' ');
            }
            head.push_str(&format!("[{label}] {}：", ctx.name));
        } else if !head.is_empty() {
            head.push(' ');
        }
        let body = crate::util::clip(text.trim(), 1500);
        let mut segs: Vec<Segment> = Vec::new();
        if !head.is_empty() || !body.is_empty() {
            segs.push(Segment::text(format!("{head}{body}")));
        }
        if with_img {
            for img in &ctx.images {
                segs.push(Segment::Image(img.clone()));
            }
        }
        segs
    }
}

impl Plugin for Forward {
    fn id(&self) -> &'static str {
        "forward"
    }
    fn name(&self) -> &'static str {
        "搬运转发"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "把源群的聊天记录实时转到目标群（文本 + 图片）"
    }
    fn mark(&self) -> &'static str {
        "搬"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        FWD_CMDS
    }
    fn fields(&self) -> &'static [Field] {
        FWD_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        let (sub, rest) = match args.split_once(char::is_whitespace) {
            Some((a, b)) => (a, b.trim()),
            None => (args, ""),
        };
        match sub {
            "加" | "add" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() < 2 {
                    return vec![Out::text("用法：/搬运 加 <源群> <目标群> [备注]")];
                }
                let (src, dst) = (parts[0], parts[1]);
                if !src.chars().all(|c| c.is_ascii_digit()) || !dst.chars().all(|c| c.is_ascii_digit()) {
                    return vec![Out::text("群号只能是数字")];
                }
                if src == dst {
                    return vec![Out::text("源群和目标群不能是同一个，会自己转自己")];
                }
                // 目标群不能再当源（A→B 已存在时，B→A 会弹回去；虽然有标记兜底，先拦一道）
                if self.rules.iter().any(|r| r.src == dst && r.dst == src) {
                    return vec![Out::text(format!("已经有一条 {dst} → {src} 的反向规则，再加会互相弹"))];
                }
                let note = parts[2..].join(" ");
                if let Some(old) = self.rules.iter_mut().find(|r| r.src == src && r.dst == dst) {
                    old.on = true;
                    if !note.is_empty() {
                        old.note = note;
                    }
                    self.dirty = true;
                    return vec![Out::text(format!("规则已存在：{src} → {dst}，已重新启用"))];
                }
                self.rules.push(FwdRule {
                    src: src.to_string(),
                    dst: dst.to_string(),
                    note: if note.is_empty() { format!("群{src}") } else { note },
                    on: true,
                });
                self.dirty = true;
                vec![Out::text(format!("开始搬运：{src} → {dst}"))]
            }
            "删" | "del" => {
                let before = self.rules.len();
                self.rules.retain(|r| r.src != rest.trim() && !(r.src == rest.trim() && r.dst.is_empty()));
                self.dirty = true;
                if self.rules.len() < before {
                    vec![Out::text(format!("已删掉源群 {rest} 的搬运规则"))]
                } else {
                    vec![Out::text(format!("没有找到源群 {rest} 的规则"))]
                }
            }
            "列表" | "list" | "" => {
                if self.rules.is_empty() {
                    return vec![Out::text("还没有搬运规则。用「/搬运 加 <源群> <目标群>」加一条")];
                }
                let mut s = String::from("搬运规则：\n");
                for (i, r) in self.rules.iter().enumerate() {
                    let off = if r.on { "" } else { "（已停用）" };
                    s.push_str(&format!("{}. {} → {}  {}{off}\n", i + 1, r.src, r.dst, r.note));
                }
                vec![Out::text(s.trim_end().to_string())]
            }
            _ => vec![Out::text("用法：/搬运 加 <源群> <目标群> [备注] · /搬运 删 <源群> · /搬运 列表")],
        }
    }

    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        if ctx.mtype != "group" || ctx.mine {
            return vec![];
        }
        let tag = self.cfg.s("tag").to_string();
        // 防环：这条本身就是别处搬来的，不再二次搬
        if !tag.trim().is_empty() && text.trim_start().starts_with(tag.trim()) {
            return vec![];
        }
        if self.cfg.b("skip_cmd") && text.trim_start().starts_with('/') {
            return vec![];
        }
        let limit = self.cfg.i("limit").max(0) as u32;
        // 先挑出命中的规则，避免持着 rules 的可变借用去查限流表
        let targets: Vec<FwdRule> = self
            .rules
            .iter()
            .filter(|r| r.on && r.src == ctx.id.to_string())
            .cloned()
            .collect();
        let mut outs = Vec::new();
        for r in targets {
            let room: i64 = r.dst.trim().parse().unwrap_or(0);
            if room <= 0 || room == ctx.id {
                continue;
            }
            if !self.pass_rate(&r.src, &r.dst, limit) {
                continue;
            }
            let segs = self.build(&r, ctx, text);
            if segs.is_empty() {
                continue;
            }
            outs.push(Out::To { mtype: "group", id: room, segs });
        }
        outs
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("搬的是文本和图片；语音、视频、文件、卡片搬不了（消息段模型限制）。")
            .text_sm()
            .muted();
        ui.text("转发出去的消息会带「来源标记」前缀，带这个前缀的消息不会再被搬，防止两个群来回弹。")
            .text_sm()
            .muted();
        let mut rows: Vec<Row> = self
            .rules
            .iter()
            .map(|r| Row {
                cells: vec![r.src.clone(), r.dst.clone(), r.note.clone()],
                on: r.on,
            })
            .collect();
        if rows_ui(ui, &mut rows, &FWD_LIST) {
            self.rules = rows
                .into_iter()
                .map(|r| FwdRule {
                    src: r.cell(0).trim().to_string(),
                    dst: r.cell(1).trim().to_string(),
                    note: r.cell(2).trim().to_string(),
                    on: r.on,
                })
                .collect();
            self.dirty = true;
        }
    }

    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.rules.clear();
        self.rate.clear();
        self.dirty = true;
    }

    fn save(&self) -> Value {
        let rules: Vec<Value> = self
            .rules
            .iter()
            .map(|r| json!({ "src": r.src, "dst": r.dst, "note": r.note, "on": r.on }))
            .collect();
        let mut v = json!({ "rules": rules });
        self.cfg.merge_into(&mut v);
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(arr) = v.get("rules").and_then(Value::as_array) {
            self.rules = arr
                .iter()
                .filter_map(|r| {
                    Some(FwdRule {
                        src: r.get("src")?.as_str()?.to_string(),
                        dst: r.get("dst")?.as_str()?.to_string(),
                        note: r.get("note").and_then(Value::as_str).unwrap_or("").to_string(),
                        on: r.get("on").and_then(Value::as_bool).unwrap_or(true),
                    })
                })
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(group: i64, uid: i64) -> MsgCtx {
        MsgCtx {
            mtype: "group",
            id: group,
            uid,
            name: "阿鱼".into(),
            self_id: 639177056,
            mine: false,
            at_me: false,
            ats: vec![],
            images: vec![],
            msg_id: "1".into(),
            is_admin: false,
        }
    }

    fn plug() -> Forward {
        let mut p = Forward::default();
        let fields = p.fields();
        p.cfg_mut().ensure(fields);
        p.rules.push(FwdRule {
            src: "111".into(),
            dst: "222".into(),
            note: "猫猫群".into(),
            on: true,
        });
        p
    }

    #[test]
    fn 源群消息转到目标群并带来源() {
        let mut p = plug();
        let outs = p.on_message(&ctx(111, 1001), "今天吃啥");
        assert_eq!(outs.len(), 1);
        match &outs[0] {
            Out::To { id, segs, .. } => {
                assert_eq!(*id, 222);
                match &segs[0] {
                    Segment::Text(t) => {
                        assert!(t.contains("[猫猫群] 阿鱼：今天吃啥"), "实际={t}");
                        assert!(t.starts_with("[搬]"));
                    }
                    _ => panic!("第一段应该是文本"),
                }
            }
            _ => panic!("应该是 To"),
        }
    }

    #[test]
    fn 非源群不动() {
        let mut p = plug();
        assert!(p.on_message(&ctx(333, 1001), "路过").is_empty());
    }

    #[test]
    fn 带标记的不再搬防止回环() {
        let mut p = plug();
        assert!(p.on_message(&ctx(111, 1001), "[搬][猫猫群] 阿鱼：刚才那句").is_empty());
    }

    #[test]
    fn 命令默认跳过() {
        let mut p = plug();
        assert!(p.on_message(&ctx(111, 1001), "/签到").is_empty());
    }

    #[test]
    fn 自己发的不搬() {
        let mut p = plug();
        let mut c = ctx(111, 639177056);
        c.mine = true;
        assert!(p.on_message(&c, "我是机器人").is_empty());
    }

    #[test]
    fn 图片一起转() {
        let mut p = plug();
        let mut c = ctx(111, 1001);
        c.images = vec!["C:\\tmp\\a.png".into()];
        let outs = p.on_message(&c, "看图");
        match &outs[0] {
            Out::To { segs, .. } => {
                assert!(matches!(segs.last(), Some(Segment::Image(p)) if p == "C:\\tmp\\a.png"));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn 每分钟上限会截断() {
        let mut p = plug();
        p.cfg_mut().set("limit", json!(2));
        assert_eq!(p.on_message(&ctx(111, 1), "1").len(), 1);
        assert_eq!(p.on_message(&ctx(111, 1), "2").len(), 1);
        assert!(p.on_message(&ctx(111, 1), "3").is_empty());
    }

    #[test]
    fn 存盘读回() {
        let p = plug();
        let v = p.save();
        let mut q = Forward::default();
        q.load(&v);
        assert_eq!(q.rules.len(), 1);
        assert_eq!(q.rules[0].src, "111");
        assert_eq!(q.rules[0].note, "猫猫群");
    }
}
