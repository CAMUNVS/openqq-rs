//! QQ 原生互动：资料卡点赞 / 空间发说说。
//!
//! 三者都不是"发消息"，而是让 QQ 自己去干一件事，所以走 `Out::Action` 下发；
//! 结果靠 `reply` 回执——bridge 与 OneBot WS 都会把 action_result 配回发起会话，
//! 成功失败都回一条，否则"点了没反应"和"没生效"分不清。
//!
//! 动作名：`send_like` / `qzone_publish`。

use super::*;
use serde_json::json;

/// 北京时间（UTC+8）：(yyyy-mm-dd, 小时)。
/// 不引 chrono：项目里日期一直这么手算，保持一致。
fn beijing_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + 8 * 3600
}

/// 1970-01-01 起的天数 → "YYYY-MM-DD"。
fn date_of(mut days: i64) -> String {
    let mut y = 1970i64;
    loop {
        let len = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
            366
        } else {
            365
        };
        if days < len {
            break;
        }
        days -= len;
        y += 1;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let md = [
        31,
        if leap { 29 } else { 28 },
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
    let mut m = 1usize;
    for len in md {
        if days < len as i64 {
            break;
        }
        days -= len as i64;
        m += 1;
    }
    format!("{y:04}-{m:02}-{:02}", days + 1)
}

/// 北京时间：日期、时、分。
fn beijing_now_hm() -> (String, i64, i64) {
    let local = beijing_secs();
    let rem = local.rem_euclid(86400);
    (
        date_of(local.div_euclid(86400)),
        rem / 3600,
        (rem % 3600) / 60,
    )
}

#[cfg(test)]
fn beijing_now() -> (String, i64) {
    let (d, h, _) = beijing_now_hm();
    (d, h)
}

/// "8:05" / "08:05" → "08:05"；不合法返回 None。
/// 中文输入法很容易打出全角冒号 / 全角数字（08：30、０８：３０），先统一成半角再解析。
fn normalize_hm(s: &str) -> Option<String> {
    let s: String = s
        .chars()
        .map(|c| match c {
            '：' => ':',
            '０'..='９' => char::from_u32('0' as u32 + (c as u32 - '０' as u32)).unwrap_or(c),
            c => c,
        })
        .collect();
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(format!("{h:02}:{m:02}"))
}

/// 把多行配置里的 QQ 号 / 群号读成数字列表（逗号、空格、# 前缀都认）。
fn id_list(text: &str) -> Vec<i64> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == '，')
        .filter_map(|t| t.trim().trim_start_matches('#').parse::<i64>().ok())
        .filter(|n| *n > 0)
        .collect()
}

// ================= 资料卡点赞 =================

#[derive(Default)]
pub struct ProfileLike {
    enabled: bool,
    cfg: Cfg,
}

static PL_FIELDS: &[Field] = &[
    int(
        "times",
        "每次点几下",
        "QQ 对每人每天有总量上限，点多了也不会再加",
        10,
        1,
        20,
        "次",
    ),
    multi(
        "friends",
        "常赞好友",
        "一行一个 QQ 号；/赞 全部 会挨个点",
        "",
        5,
    ),
    boolean(
        "allow_self",
        "响应自己发的命令",
        "在 QQ 里用自己的号发命令也执行（自测方便）",
        false,
    ),
];

static PL_CMDS: &[Cmd] = &[Cmd {
    name: "赞",
    aliases: &["点赞", "like"],
    usage: "/赞 [@某人 | QQ号 | 全部]",
    desc: "给 QQ 资料卡点赞（名片赞）",
    cooldown: 20,
}];

impl ProfileLike {
    fn friend_ids(&self) -> Vec<i64> {
        id_list(self.cfg.s("friends"))
    }

    fn like_out(&self, target: i64, reply: Option<(&'static str, i64, String)>) -> Out {
        let times = self.cfg.i("times").clamp(1, 20);
        Out::Action {
            request: json!({"action": "send_like", "params": {"user_id": target, "times": times}}),
            reply,
        }
    }
}

impl Plugin for ProfileLike {
    fn id(&self) -> &'static str {
        "profile_like"
    }
    fn name(&self) -> &'static str {
        "名片点赞"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "给好友的资料卡点赞，支持一次点多个"
    }
    fn mark(&self) -> &'static str {
        "赞"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        PL_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, _cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        if ctx.mine && !self.cfg.b("allow_self") {
            return vec![];
        }
        let arg = args.trim();
        if arg.eq_ignore_ascii_case("全部") || arg.eq_ignore_ascii_case("all") {
            let friends = self.friend_ids();
            if friends.is_empty() {
                return vec![Out::text(
                    "还没配常赞好友。插件设置 → 名片点赞 → 常赞好友，一行填一个 QQ 号",
                )];
            }
            return friends
                .into_iter()
                .map(|f| self.like_out(f, Some((ctx.mtype, ctx.id, format!("给 {f} 点赞")))))
                .collect();
        }
        // @ 优先，其次显式 QQ 号，都没有就点发送者自己
        let target = if let Some(u) = ctx.ats.iter().find(|u| **u != ctx.self_id && **u > 0) {
            *u
        } else if !arg.is_empty() {
            match arg.trim_start_matches('@').parse::<i64>() {
                Ok(n) if n > 0 => n,
                _ => return vec![Out::text("要 @ 一个人，或者写 QQ 号，比如 /赞 123456")],
            }
        } else {
            ctx.uid
        };
        vec![self.like_out(
            target,
            Some((ctx.mtype, ctx.id, format!("给 {target} 点赞"))),
        )]
    }
    fn fields(&self) -> &'static [Field] {
        PL_FIELDS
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

// ================= 空间发说说 =================

/// 一条定时说说。
#[derive(Clone, Default)]
pub struct QzTask {
    /// "HH:MM"
    time: String,
    content: String,
    on: bool,
    /// 上次触发的 "YYYY-MM-DD HH:MM"，同一分钟不重复发（重启也不重复）
    last: String,
}

#[derive(Default)]
pub struct QzonePost {
    enabled: bool,
    cfg: Cfg,
    tasks: Vec<QzTask>,
    dirty: bool,
}

static QP_FIELDS: &[Field] = &[
    text("prefix", "说说前缀", "自动加在正文前面，可空", ""),
    text(
        "suffix",
        "说说后缀",
        "自动加在正文后面，比如固定话题，可空",
        "",
    ),
    boolean(
        "allow_self",
        "响应自己发的命令",
        "在 QQ 里用自己的号发命令也执行（自测方便）",
        false,
    ),
];

static QZ_LIST: ListSpec = ListSpec {
    cols: &["时间 HH:MM", "说说内容（支持 {date} {time}）"],
    toggle: true,
    blank: &["08:00", ""],
    add_label: "＋ 新增定时说说",
    keep: 0,
};

static QP_CMDS: &[Cmd] = &[
    Cmd {
        name: "发动态",
        aliases: &["发说说", "说说", "qzone"],
        usage: "/发动态 <内容>",
        desc: "把内容发到 QQ 空间说说",
        cooldown: 60,
    },
    Cmd {
        name: "删动态",
        aliases: &["删说说", "delqzone"],
        usage: "/删动态 [tid]（不带 tid 就删最新一条）",
        desc: "删掉空间里自己的一条说说",
        cooldown: 10,
    },
    Cmd {
        name: "说说评论",
        aliases: &["评论说说", "qzcomment"],
        usage: "/说说评论 [tid] <内容>",
        desc: "在自己的一条说说下面评论",
        cooldown: 10,
    },
    Cmd {
        name: "说说转发",
        aliases: &["转发说说", "qzforward"],
        usage: "/说说转发 [tid] [附言]",
        desc: "转发自己的一条说说",
        cooldown: 10,
    },
];

/// "123456 正文" 拆成 (tid, 正文)；第一个词不是纯数字就都当正文。
fn split_tid(body: &str) -> (&str, &str) {
    match body.split_once(char::is_whitespace) {
        Some((first, rest)) if !first.is_empty() && first.chars().all(|c| c.is_ascii_digit()) => {
            (first, rest)
        }
        _ => ("", body),
    }
}

impl Plugin for QzonePost {
    fn id(&self) -> &'static str {
        "qzone_post"
    }
    fn name(&self) -> &'static str {
        "空间说说"
    }
    fn version(&self) -> &'static str {
        "0.2.1"
    }
    fn desc(&self) -> &'static str {
        "让机器人替你在 QQ 空间发/删/评论/转发说说（纯文字，可定时）"
    }
    fn mark(&self) -> &'static str {
        "空"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        QP_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, args: &str, _view: &HostView) -> Vec<Out> {
        if ctx.mine && !self.cfg.b("allow_self") {
            return vec![];
        }
        let body = args.trim();
        match cmd {
            "删动态" | "删说说" | "delqzone" => {
                if !body.is_empty() && !body.chars().all(|c| c.is_ascii_digit()) {
                    return vec![Out::text(
                        "tid 只能是数字。用法：/删动态 [tid]，不带就删最新一条",
                    )];
                }
                vec![Out::Action {
                    request: json!({"action": "qzone_delete", "params": {"tid": body}}),
                    reply: Some((ctx.mtype, ctx.id, "删说说".into())),
                }]
            }
            "说说评论" | "评论说说" | "qzcomment" => {
                let (tid, content) = split_tid(body);
                if content.trim().is_empty() {
                    return vec![Out::text("要评论什么？用法：/说说评论 [tid] 内容")];
                }
                vec![Out::Action {
                    request: json!({"action": "qzone_comment", "params": {"tid": tid, "content": content.trim()}}),
                    reply: Some((ctx.mtype, ctx.id, "评论说说".into())),
                }]
            }
            "说说转发" | "转发说说" | "qzforward" => {
                let (tid, content) = split_tid(body);
                vec![Out::Action {
                    request: json!({"action": "qzone_forward", "params": {"tid": tid, "content": content.trim()}}),
                    reply: Some((ctx.mtype, ctx.id, "转发说说".into())),
                }]
            }
            _ => {
                if body.is_empty() {
                    return vec![Out::text("要发什么？用法：/发动态 今天天气不错")];
                }
                let content = format!("{}{}{}", self.cfg.s("prefix"), body, self.cfg.s("suffix"));
                if content.chars().count() > 1000 {
                    return vec![Out::text("太长了，说说正文超过 1000 字发不出去")];
                }
                vec![Out::Action {
                    request: json!({"action": "qzone_publish", "params": {"content": content}}),
                    reply: Some((ctx.mtype, ctx.id, "发说说".into())),
                }]
            }
        }
    }
    fn on_tick(&mut self) -> Vec<(i64, Out)> {
        let (today, hour, minute) = beijing_now_hm();
        let hm = format!("{hour:02}:{minute:02}");
        let stamp = format!("{today} {hm}");
        let prefix = self.cfg.s("prefix").to_string();
        let suffix = self.cfg.s("suffix").to_string();
        let mut outs = Vec::new();
        for t in &mut self.tasks {
            if !t.on || t.last == stamp {
                continue;
            }
            if normalize_hm(&t.time).as_deref() != Some(hm.as_str()) {
                continue;
            }
            let body = t.content.trim();
            if body.is_empty() {
                continue;
            }
            let body = body.replace("{date}", &today).replace("{time}", &hm);
            let content = format!("{prefix}{body}{suffix}");
            if content.chars().count() > 1000 {
                continue;
            }
            // 先记时间再返回：主循环约每 5 秒调一次，同一分钟只发一次
            t.last = stamp.clone();
            self.dirty = true;
            // 目标群号 0：不对准任何会话，主循环看到是 Action 就直接下发给 bridge
            outs.push((
                0,
                Out::Action {
                    request: json!({"action": "qzone_publish", "params": {"content": content}}),
                    reply: None,
                },
            ));
        }
        outs
    }
    fn fields(&self) -> &'static [Field] {
        QP_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("除了发说说，还能 /删动态、/说说评论、/说说转发；不带 tid 就作用于最新一条。")
            .text_sm()
            .muted();
        ui.text("到点自动发到 QQ 空间，同一分钟只发一次（重启也不会重发）。")
            .text_sm()
            .muted();
        ui.text("内容支持 {date}（2026-12-03）和 {time}（08:00），前缀后缀照样生效。")
            .text_sm()
            .muted();
        let old = self.tasks.clone();
        let mut rows: Vec<Row> = old
            .iter()
            .map(|t| Row {
                cells: vec![t.time.clone(), t.content.clone()],
                on: t.on,
            })
            .collect();
        if rows_ui(ui, &mut rows, &QZ_LIST) {
            self.tasks = rows
                .into_iter()
                .map(|r| {
                    // 时间原样保存：中文输入法可能打出全角冒号（08：30），
                    // 这里不做改写，免得正在输入时被强行补零、光标乱跳；到点匹配再规范化
                    let time = r.cell(0).trim().to_string();
                    let content = r.cell(1).to_string();
                    // 时间和内容都没动的行沿用原来的 last，改别的行不会让它重发
                    let last = old
                        .iter()
                        .find(|t| t.time == time && t.content == content)
                        .map(|t| t.last.clone())
                        .unwrap_or_default();
                    QzTask {
                        time,
                        content,
                        on: r.on,
                        last,
                    }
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
        self.tasks.clear();
        self.dirty = true;
    }
    fn save(&self) -> Value {
        let tasks: Vec<Value> = self
            .tasks
            .iter()
            .map(|t| {
                json!({
                    "time": t.time,
                    "content": t.content,
                    "on": t.on,
                    "last": t.last,
                })
            })
            .collect();
        let mut v = json!({ "tasks": tasks });
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(arr) = v.get("tasks").and_then(Value::as_array) {
            self.tasks = arr
                .iter()
                .filter_map(|t| {
                    Some(QzTask {
                        time: t.get("time")?.as_str()?.to_string(),
                        content: t
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        on: t.get("on").and_then(Value::as_bool).unwrap_or(true),
                        last: t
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

    fn ctx(mtype: &'static str, id: i64, uid: i64) -> MsgCtx {
        MsgCtx {
            mtype,
            id,
            uid,
            name: "tester".into(),
            self_id: uid,
            mine: false,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "1".into(),
        }
    }

    fn view() -> HostView<'static> {
        HostView {
            cmds: &[],
            last_image: None,
            chan: "bridge",
        }
    }

    #[test]
    fn 点赞给被_at_的人() {
        let mut p = ProfileLike::default();
        p.cfg.set("times", serde_json::json!(5));
        let mut c = ctx("group", 100, 200);
        c.ats = vec![777];
        let outs = p.on_command(&c, "赞", "", &view());
        match &outs[0] {
            Out::Action { request, .. } => {
                assert_eq!(request["action"], "send_like");
                assert_eq!(request["params"]["user_id"], 777);
                assert_eq!(request["params"]["times"], 5);
            }
            _ => panic!("应该是 Action"),
        }
    }

    #[test]
    fn 点赞没参数点自己() {
        let mut p = ProfileLike::default();
        let outs = p.on_command(&ctx("group", 100, 200), "赞", "", &view());
        match &outs[0] {
            Out::Action { request, .. } => assert_eq!(request["params"]["user_id"], 200),
            _ => panic!("应该是 Action"),
        }
    }

    #[test]
    fn 发说说带前后缀() {
        let mut p = QzonePost::default();
        p.cfg.set("prefix", serde_json::json!("【测试】"));
        p.cfg.set("suffix", serde_json::json!(" #日常"));
        let outs = p.on_command(&ctx("private", 1, 1), "发动态", "今天不上班", &view());
        match &outs[0] {
            Out::Action { request, reply } => {
                assert_eq!(request["action"], "qzone_publish");
                assert_eq!(request["params"]["content"], "【测试】今天不上班 #日常");
                assert!(reply.is_some());
            }
            _ => panic!("应该是 Action"),
        }
    }

    #[test]
    fn 北京时间格式正常() {
        let (d, h) = beijing_now();
        assert_eq!(d.len(), 10, "日期应是 yyyy-mm-dd：{d}");
        assert!((0..24).contains(&h));
    }

    #[test]
    fn 定时说说到点只发一次() {
        let mut p = QzonePost::default();
        let (_, h, m) = beijing_now_hm();
        p.tasks.push(QzTask {
            time: format!("{h:02}:{m:02}"),
            content: "定时测试 {date}".into(),
            on: true,
            last: String::new(),
        });
        let outs = p.on_tick();
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].0, 0, "定时说说不对准任何会话");
        match &outs[0].1 {
            Out::Action { request, .. } => {
                assert_eq!(request["action"], "qzone_publish");
                let c = request["params"]["content"].as_str().unwrap();
                assert!(c.contains("定时测试 20"), "日期占位符没替换：{c}");
            }
            _ => panic!("应该是 Action"),
        }
        // 同一分钟再 tick 不重发
        assert!(p.on_tick().is_empty());
    }

    #[test]
    fn 定时说说存盘读回() {
        let mut p = QzonePost::default();
        p.tasks.push(QzTask {
            time: "09:30".into(),
            content: "早安".into(),
            on: false,
            last: "2026-12-03 09:30".into(),
        });
        let v = p.save();
        let mut q = QzonePost::default();
        q.load(&v);
        assert_eq!(q.tasks.len(), 1);
        assert_eq!(q.tasks[0].time, "09:30");
        assert_eq!(q.tasks[0].content, "早安");
        assert!(!q.tasks[0].on);
        assert_eq!(q.tasks[0].last, "2026-12-03 09:30");
    }

    #[test]
    fn 时间格式规范化() {
        assert_eq!(normalize_hm("8:05").as_deref(), Some("08:05"));
        assert_eq!(normalize_hm(" 23:59 ").as_deref(), Some("23:59"));
        assert_eq!(normalize_hm("24:00"), None);
        assert_eq!(normalize_hm("abc"), None);
        // 中文输入法的全角冒号 / 全角数字
        assert_eq!(normalize_hm("08：30").as_deref(), Some("08:30"));
        assert_eq!(normalize_hm("０８：３０").as_deref(), Some("08:30"));
    }
}
