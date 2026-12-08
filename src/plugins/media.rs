//! 内置插件（图片类）：表情包制作 / 群词云 / 随机图。
//! 渲染和下载都在后台任务里跑（Out::Task），不卡 UI。

use super::*;
use serde_json::Value;

// ================= 表情包 =================

#[derive(Default)]
pub struct Meme {
    enabled: bool,
    cfg: Cfg,
}

static MEME_FIELDS: &[Field] = &[
    slider("font", "字号", "0 表示按图高自动", 48, 16, 160, 2, "px"),
    boolean("upper", "自动大写", "英文转大写，表情包更冲", false),
    boolean("card", "无底图时出文字卡", "关掉就只能带图用", true),
];

static MEME_CMDS: &[Cmd] = &[
    Cmd {
        name: "表情包",
        aliases: &["meme", "梗图"],
        usage: "/表情包 上排字|下排字",
        desc: "图上加字做表情包（带图就用图当底，没图出文字卡）",
        cooldown: 5,
    },
    Cmd {
        name: "表情包色卡",
        aliases: &["文字卡"],
        usage: "/表情包色卡 一句话",
        desc: "纯文字渐变卡片（不用底图）",
        cooldown: 5,
    },
];

impl Plugin for Meme {
    fn id(&self) -> &'static str {
        "meme"
    }
    fn name(&self) -> &'static str {
        "表情包制作"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "给图片加字，或生成渐变文字卡"
    }
    fn mark(&self) -> &'static str {
        "梗"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        MEME_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, cmd: &str, args: &str, view: &HostView) -> Vec<Out> {
        let (mut top, mut bottom) = match args.split_once('|') {
            Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
            None => (args.trim().to_string(), String::new()),
        };
        if top.is_empty() && bottom.is_empty() {
            return vec![Out::text("用法：/表情包 上排字|下排字（也可以只写一行）")];
        }
        // 色卡强制无底图；表情包优先用本会话最近一张图
        let bg = if cmd == "表情包色卡" {
            None
        } else {
            view.last_image
                .filter(|p| std::path::Path::new(p).is_file())
                .map(str::to_string)
        };
        if bg.is_none() && !self.cfg.b("card") {
            return vec![Out::text(
                "当前设置只支持带图做表情包：先发一张图，再发 /表情包 上排字|下排字",
            )];
        }
        if self.cfg.b("upper") {
            top = top.to_uppercase();
            bottom = bottom.to_uppercase();
        }
        let font = self.cfg.i("font").clamp(0, 160) as u32;
        vec![Out::Task {
            label: "表情包渲染".into(),
            job: Box::new(move || {
                let out = crate::util::app_dir()
                    .join("data")
                    .join("media")
                    .join(format!(
                        "meme-{}.png",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    ));
                crate::imgtool::render_meme(bg.as_deref(), &top, &bottom, &out, font)
                    .map(|_| Out::image(out.to_string_lossy().to_string()))
            }),
        }]
    }
    fn fields(&self) -> &'static [Field] {
        MEME_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn save(&self) -> Value {
        let mut v = serde_json::json!({});
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
    }
}

// ================= 群词云 =================

#[derive(Default)]
pub struct WordCloud {
    enabled: bool,
    /// (会话) → 词 → 出现次数
    words: std::collections::HashMap<(&'static str, i64), std::collections::HashMap<String, u64>>,
    /// 每攒够 N 条消息落一次盘
    pending: u32,
    cfg: Cfg,
    dirty: bool,
}

static WORDCLOUD_FIELDS: &[Field] = &[
    int(
        "top",
        "展示词数",
        "词云和热词榜都按它截断",
        60,
        5,
        200,
        "词",
    ),
    int(
        "min_len",
        "英文最短词长",
        "短于这个长度的英文词丢掉",
        3,
        2,
        8,
        "字母",
    ),
    multi("stop", "额外停用词", "一行一个，或逗号分隔", "", 4),
    boolean("url", "过滤链接", "把 http(s) 开头的长串剔掉", true),
];

static WORDCLOUD_CMDS: &[Cmd] = &[
    Cmd {
        name: "词云",
        aliases: &["wordcloud", "热词"],
        usage: "/词云",
        desc: "本会话热词词云图",
        cooldown: 10,
    },
    Cmd {
        name: "热词榜",
        aliases: &["词榜"],
        usage: "/热词榜",
        desc: "本会话热词文字榜",
        cooldown: 5,
    },
];

/// 中文停用词（单字 + 常见虚词），过滤后词云才不全是「的了是我」。
const STOP: &[&str] = &[
    "的", "了", "是", "在", "我", "有", "和", "就", "不", "人", "都", "一", "上", "也", "很", "到",
    "说", "要", "去", "你", "会", "着", "没", "看", "好", "这", "那", "他", "她", "它", "们", "个",
    "吧", "啊", "呢", "吗", "呀", "哈", "嘿", "嗯", "哦", "被", "把", "让", "给", "跟", "对", "还",
    "能", "可以", "什么", "怎么", "一个",
];

impl Plugin for WordCloud {
    fn id(&self) -> &'static str {
        "wordcloud"
    }
    fn name(&self) -> &'static str {
        "群词云"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn desc(&self) -> &'static str {
        "统计群里聊得最多的热词，一键出词云图"
    }
    fn mark(&self) -> &'static str {
        "云"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        WORDCLOUD_CMDS
    }
    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        let Some(map) = self.words.get(&(ctx.mtype, ctx.id)) else {
            return vec![Out::text("还没攒到热词，多聊点再来～")];
        };
        let top = self.cfg.i("top").clamp(5, 200) as usize;
        let mut list: Vec<(String, u64)> = map.iter().map(|(w, c)| (w.clone(), *c)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1));
        if cmd == "热词榜" {
            let mut s = String::from("🔥 本会话热词榜：\n");
            for (i, (w, c)) in list.iter().take(top).enumerate() {
                let bar = "█".repeat((c * 10 / list[0].1.max(1)).max(1) as usize);
                s.push_str(&format!("{}. {} {bar} {c}\n", i + 1, w));
            }
            return vec![Out::text(s.trim_end().to_string())];
        }
        vec![Out::Task {
            label: "词云渲染".into(),
            job: Box::new(move || {
                let out = crate::util::app_dir()
                    .join("data")
                    .join("media")
                    .join(format!(
                        "wordcloud-{}.png",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    ));
                crate::imgtool::render_wordcloud(&list, &out, top)
                    .map(|_| Out::image(out.to_string_lossy().to_string()))
            }),
        }]
    }
    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        let min_len = self.cfg.i("min_len").clamp(2, 8) as usize;
        let filter_url = self.cfg.b("url");
        let extra: Vec<String> = self
            .cfg
            .s("stop")
            .split(['\n', ',', '，', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let map = self.words.entry((ctx.mtype, ctx.id)).or_default();
        for w in tokenize(text, min_len, &extra, filter_url) {
            *map.entry(w).or_default() += 1;
        }
        // 每个会话的词表上限 800，防长跑内存涨
        if map.len() > 800 {
            let mut list: Vec<(String, u64)> = map.iter().map(|(w, c)| (w.clone(), *c)).collect();
            list.sort_by(|a, b| b.1.cmp(&a.1));
            list.truncate(500);
            *map = list.into_iter().collect();
        }
        self.pending += 1;
        if self.pending >= 50 {
            self.pending = 0;
            self.dirty = true;
        }
        vec![]
    }
    fn fields(&self) -> &'static [Field] {
        WORDCLOUD_FIELDS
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
        // 只落盘每个会话 top300 词，数据文件不至于膨胀
        let mut out = serde_json::Map::new();
        for ((mt, id), map) in &self.words {
            let mut list: Vec<(String, u64)> = map.iter().map(|(w, c)| (w.clone(), *c)).collect();
            list.sort_by(|a, b| b.1.cmp(&a.1));
            list.truncate(300);
            out.insert(
                format!("{mt}:{id}"),
                serde_json::to_value(list).unwrap_or_default(),
            );
        }
        let mut v = serde_json::json!({ "words": Value::Object(out) });
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        // 旧格式把词表直接铺在顶层，新格式收在 words 里
        let table = v.get("words").unwrap_or(v);
        let Some(map) = table.as_object() else { return };
        for (k, list) in map {
            let Some((mt, id)) = k.split_once(':') else {
                continue;
            };
            let mt: &'static str = if mt == "group" { "group" } else { "private" };
            let Ok(id) = id.parse::<i64>() else { continue };
            if let Some(arr) = list.as_array() {
                let words = arr
                    .iter()
                    .filter_map(|e| Some((e.get(0)?.as_str()?.to_string(), e.get(1)?.as_u64()?)))
                    .collect();
                self.words.insert((mt, id), words);
            }
        }
    }
}

/// 粗切词：英文按词，中文按二元组。没有分词库时二元组足够撑起词云观感。
/// `min_len` 是英文词的最短长度，`extra` 是用户加的停用词，`filter_url` 剔掉 http(s) 长串。
fn tokenize(text: &str, min_len: usize, extra: &[String], filter_url: bool) -> Vec<String> {
    let cleaned;
    let text = if filter_url {
        cleaned = strip_urls(text);
        cleaned.as_str()
    } else {
        text
    };
    let mut out = Vec::new();
    let mut ascii = String::new();
    let mut cjk: Vec<char> = Vec::new();
    let is_stop = |s: &str| STOP.contains(&s) || extra.iter().any(|e| e == s);
    let flush_cjk = |cjk: &mut Vec<char>, out: &mut Vec<String>| {
        for w in cjk.windows(2) {
            let bigram: String = w.iter().collect();
            // 整个二元组或组成它的单字是虚词，都丢掉
            let all_single_stop = w.iter().all(|c| {
                let s = c.to_string();
                is_stop(s.as_str())
            });
            if !is_stop(&bigram) && !all_single_stop {
                out.push(bigram);
            }
        }
        cjk.clear();
    };
    let flush_ascii = |s: &mut String, out: &mut Vec<String>| {
        if s.chars().count() >= min_len.max(2) && !(filter_url && s.starts_with("http")) {
            out.push(s.to_ascii_lowercase());
        }
        s.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            // 英文词与中文串交界：先收中文二元组，避免 "今天test" 切出 "天t" 这类脏词
            flush_cjk(&mut cjk, &mut out);
            ascii.push(ch);
            continue;
        }
        // 非 ASCII 字符才切换词段：英文词攒够再出，中文按二元组
        flush_ascii(&mut ascii, &mut out);
        if (0x4E00..=0x9FFF).contains(&(ch as u32)) {
            cjk.push(ch);
        } else {
            flush_cjk(&mut cjk, &mut out);
        }
    }
    flush_ascii(&mut ascii, &mut out);
    flush_cjk(&mut cjk, &mut out);
    out
}

/// 把 http(s)://xxx 这类长串整段删掉（按空白断）。
fn strip_urls(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("http") {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

// ================= 随机图 / 壁纸 =================

pub struct RandomImg {
    enabled: bool,
    /// 图源列表，每行一个地址；多条时随机挑
    sources: Vec<Row>,
    cfg: Cfg,
    dirty: bool,
}

const DEFAULT_SRC: &str = "https://picsum.photos/{w}/{h}";

impl Default for RandomImg {
    fn default() -> Self {
        Self {
            enabled: false,
            sources: vec![Row::new(&[DEFAULT_SRC])],
            cfg: Cfg::default(),
            dirty: false,
        }
    }
}

static IMG_LIST: ListSpec = ListSpec {
    cols: &["图源地址"],
    toggle: true,
    blank: &[""],
    add_label: "＋ 新增图源",
    keep: 1,
};

static IMG_FIELDS: &[Field] = &[
    int("w", "请求宽度", "支持 {w} {h} 占位", 1080, 120, 4096, "px"),
    int("h", "请求高度", "", 1920, 120, 4096, "px"),
    int("timeout", "下载超时", "", 20, 3, 120, "秒"),
];

static IMG_CMDS: &[Cmd] = &[Cmd {
    name: "随机图",
    aliases: &["壁纸", "来张图"],
    usage: "/随机图",
    desc: "随机来一张图（源可在插件设置里换）",
    cooldown: 5,
}];

impl Plugin for RandomImg {
    fn id(&self) -> &'static str {
        "randomimg"
    }
    fn name(&self) -> &'static str {
        "随机图"
    }
    fn version(&self) -> &'static str {
        "0.2.0"
    }
    fn desc(&self) -> &'static str {
        "随机图片 / 壁纸，多图源随机挑"
    }
    fn mark(&self) -> &'static str {
        "图"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        IMG_CMDS
    }
    fn on_command(&mut self, _ctx: &MsgCtx, _cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        let url = self.src();
        let (w, h) = (self.cfg.i("w"), self.cfg.i("h"));
        let timeout = self.cfg.i("timeout").clamp(3, 120) as u64;
        vec![Out::Task {
            label: "随机图".into(),
            job: Box::new(move || fetch_image(&url, w, h, timeout)),
        }]
    }
    fn fields(&self) -> &'static [Field] {
        IMG_FIELDS
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        let g = self.cfg.group();
        if g != 0 {
            let own = self.cfg.group_value(g, "sources").is_some();
            let t = if own {
                format!("群 {g} 的图源（只影响本群）")
            } else {
                format!("群 {g} 未单独配置，当前继承全局；改一下就会单独存")
            };
            ui.text(t).text_sm().muted();
        }
        // 提示画在列表上方：列表多时下方会被视口裁掉
        let mut rows = self.srcs_now();
        let bad = rows
            .iter()
            .filter(|r| r.on)
            .filter(|r| {
                let u = r.cell(0).trim();
                !u.is_empty() && !(u.starts_with("http://") || u.starts_with("https://"))
            })
            .count();
        if bad > 0 {
            let danger = ui.theme().danger;
            ui.text(format!(
                "有 {bad} 条地址格式不对（要以 http:// 或 https:// 开头）"
            ))
            .text_sm()
            .text_color(danger);
        }
        if rows_ui(ui, &mut rows, &IMG_LIST) {
            self.set_srcs_now(rows);
        }
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg_mut().reset(fields);
        self.sources = vec![Row::new(&[DEFAULT_SRC])];
        self.dirty = true;
    }
    fn save(&self) -> Value {
        let list: Vec<Value> = self
            .sources
            .iter()
            .map(|r| serde_json::json!({ "u": r.cell(0), "on": r.on }))
            .collect();
        let mut v = serde_json::json!({ "sources": list });
        self.cfg.merge_into(&mut v);
        v
    }
    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        if let Some(arr) = v.get("sources").and_then(Value::as_array) {
            let rows: Vec<Row> = arr
                .iter()
                .filter_map(|x| match x {
                    // 纯字符串（早期版本）
                    Value::String(s) => Some(Row::new(&[s])),
                    // {u, on}
                    _ => Some(Row {
                        cells: vec![x.get("u")?.as_str()?.to_string()],
                        on: x.get("on").and_then(Value::as_bool).unwrap_or(true),
                    }),
                })
                .collect();
            if !rows.is_empty() {
                self.sources = rows;
            }
        } else if let Some(u) = v.get("url").and_then(Value::as_str) {
            // 旧版单图源：迁进列表，并把旧键从配置里去掉
            if !u.trim().is_empty() {
                self.sources = vec![Row::new(&[u])];
            }
            self.cfg.remove("url");
        }
    }
}

impl RandomImg {
    /// 当前视角的图源：群视角下有覆盖用自己的，否则继承全局。
    fn srcs_now(&self) -> Vec<Row> {
        let g = self.cfg.group();
        if g != 0 {
            if let Some(v) = self.cfg.group_value(g, "sources") {
                if let Ok(rows) = serde_json::from_value::<Vec<Row>>(v.clone()) {
                    if !rows.is_empty() {
                        return rows;
                    }
                }
            }
        }
        self.sources.clone()
    }

    /// 写回当前视角；群视角写群层，不动全局。
    fn set_srcs_now(&mut self, rows: Vec<Row>) {
        let g = self.cfg.group();
        if g == 0 {
            self.sources = rows;
        } else {
            let v = serde_json::to_value(&rows).unwrap_or(Value::Null);
            self.cfg.set_group_value(g, "sources", v);
        }
        self.dirty = true;
    }

    fn src(&self) -> String {
        let rows = self.srcs_now();
        let urls: Vec<&str> = rows
            .iter()
            .filter(|r| r.on)
            .map(|r| r.cell(0).trim())
            .filter(|u| !u.is_empty())
            .collect();
        match urls.len() {
            0 => DEFAULT_SRC.to_string(),
            1 => urls[0].to_string(),
            n => {
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                urls[(seed % n as u64) as usize].to_string()
            }
        }
    }
}

/// 下载图片 → 存本地 → 发图。跑在后台线程。
fn fetch_image(url: &str, w: i64, h: i64, timeout: u64) -> Result<Out, String> {
    let url = url
        .replace("{w}", &w.to_string())
        .replace("{h}", &h.to_string());
    let resp = ureq::get(&url)
        .timeout(std::time::Duration::from_secs(timeout))
        .call()
        .map_err(|e| format!("图片下载失败: {e}"))?;
    let content_type = resp
        .header("content-type")
        .map(str::to_string)
        .unwrap_or_default();
    let bytes = {
        use std::io::Read;
        let mut buf = Vec::new();
        resp.into_reader()
            .take(20 * 1024 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| format!("读取图片失败: {e}"))?;
        buf
    };
    let ext = if content_type.contains("png") {
        "png"
    } else if content_type.contains("gif") {
        "gif"
    } else if content_type.contains("webp") {
        "webp"
    } else {
        "jpg"
    };
    let out = crate::util::app_dir()
        .join("data")
        .join("media")
        .join(format!(
            "img-{}.{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            ext
        ));
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&out, &bytes).map_err(|e| format!("保存图片失败: {e}"))?;
    Ok(Out::image(out.to_string_lossy().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 切词_中英混合() {
        let words = tokenize("今天 test 一起打游戏 test 哈哈", 3, &[], true);
        assert!(words.contains(&"游戏".to_string()));
        assert!(words.contains(&"test".to_string()));
    }

    #[test]
    fn 切词_停用词过滤() {
        let words = tokenize("的是了我你", 3, &[], true);
        assert!(words.is_empty());
    }

    #[test]
    fn 切词_自定义停用词与链接() {
        let extra = vec!["游戏".to_string()];
        let words = tokenize("打游戏 看 https://example.com/a?b=1 电影", 3, &extra, true);
        assert!(
            !words
                .iter()
                .any(|w| w.contains("http") || w.contains("example"))
        );
        assert!(!words.contains(&"游戏".to_string()));
    }

    #[test]
    fn 随机图_旧字段迁移与多源() {
        let mut p = RandomImg::default();
        // 旧的单图源字段
        p.load(&serde_json::json!({ "url": "https://a.example/{w}" }));
        assert_eq!(p.sources.len(), 1);
        assert_eq!(p.sources[0].cell(0), "https://a.example/{w}");
        assert_eq!(p.src(), "https://a.example/{w}");
        // 旧键已经清掉，不会再写回文件
        assert!(p.cfg.s("url").is_empty());
        // 新格式：{u, on}，停用状态要能存回来
        p.load(&serde_json::json!({ "sources": [{ "u": "https://b.example", "on": true }, { "u": "https://c.example", "on": false }] }));
        assert_eq!(p.sources.len(), 2);
        assert!(!p.sources[1].on);
        let saved = p.save();
        let mut p2 = RandomImg::default();
        p2.load(&saved);
        assert!(!p2.sources[1].on);
        assert_eq!(p2.src(), "https://b.example");
        // 全停用时回落默认图源
        p2.sources.iter_mut().for_each(|r| r.on = false);
        assert_eq!(p2.src(), DEFAULT_SRC);
    }
}
