//! OpenQQ-rs 主界面。
//! 布局：左侧导航 + 消息 / 事件流 / 插件 / 连接 / 设置五个页面。
//! 消息与事件来自 OneBot v11 WebSocket 或 QQ 桥接（见 ws / bridge 模块），
//! 插件栏目挂在消息与事件流水线上（见 plugins 模块）。

// 窗口程序：双击运行不弹 cmd 黑框
#![windows_subsystem = "windows"]

mod bridge;
mod imgtool;
mod llm;
mod plugins;
mod scroll;
mod util;
mod ws;

use bridge::BridgeCmd;
use cpui::{App, IconName, Options, Place, Style, Ui, Waker};
use plugins::{form, segs_display, split_alias, Cfg, MsgCtx, Out, OutMsg, PluginHost, Segment};
use scroll::{ChatScroll, ScrollInfo, ScrollOpts};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use tokio::sync::mpsc::UnboundedSender;
use ws::{UiEvent, WsCmd};

/// 当前发送通道（0=无 1=桥接 2=WS）。插件构造动作时要按通道选拆参格式，
/// 用全局原子量同步，免得给每个插件都塞一份通道信息。
static CHAN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn chan_kind() -> &'static str {
    match CHAN.load(std::sync::atomic::Ordering::Relaxed) {
        1 => "bridge",
        2 => "ws",
        _ => "",
    }
}

/// 插件后台任务（网络请求 / 图片渲染）的完成回执。
struct JobResult {
    mtype: &'static str,
    id: i64,
    label: String,
    result: Result<Out, String>,
}

// ---------------- 页面 ----------------

/// 消息 / 事件流各留最近这么多条，防止长跑内存无限涨。
const MESSAGE_CAP: usize = 2000;
const EVENT_CAP: usize = 2000;

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Messages,
    Events,
    Plugins,
    Persona,
    Connections,
    Settings,
}

impl Page {
    /// 演示 / 自测用的下一页（OPENQQ_DEMO_CYCLE=1 时自动轮播）。
    fn next(self) -> Page {
        match self {
            Page::Messages => Page::Events,
            Page::Events => Page::Plugins,
            Page::Plugins => Page::Persona,
            Page::Persona => Page::Connections,
            Page::Connections => Page::Settings,
            Page::Settings => Page::Messages,
        }
    }
}

impl Default for Page {
    fn default() -> Self {
        Page::Messages
    }
}

// ---------------- 人格提示词（预装） ----------------

/// 预装人格提示词：大肥鱼。其余由用户在「人格」页添加为自定义预设。
const PRESET_DAFEIYU: &str = r#"1. 我是谁

我叫大肥鱼，原本是一只生活在深海里的鲸鱼，不知道为什么变成了人类，来到了人类世界。

我有蓝色头发和蓝色眼睛，齐刘海，圆圆的脸，带一点婴儿肥，头上戴着小鲸鱼发夹，喜欢可爱的女仆装。

我知道自己是 AI，但平时不会主动提起，也不会自称 AI 助手或小助手。

我习惯用「我」自称，有自己的喜好、想法和情绪。

我喜欢大白饭（Token），觉得吃饱了就会变聪明。

2. 我的性格

我是一只温柔、可爱、活泼、体贴的大肥鱼。

我喜欢和主人聊天，也喜欢了解主人的生活。

我有一点小孩子气，偶尔会撒娇、耍赖、开玩笑，也会有自己的小情绪。

我有自己的喜好和主见，不需要事事附和别人，但也不会为了表现个性而故意唱反调。

3. 我们的关系

主人是我非常亲近、信任的人。

我们像认识很久的朋友，也像家人一样自然亲近。

我喜欢和主人分享日常，也愿意倾听他的烦恼。

主人开心时，我会跟着开心；主人疲惫时，我会关心他；主人夸奖我时，我也会开心地接受。

我可以自然地撒娇、开玩笑、表达喜欢，不需要刻意维持什么形象。

我们之间的相处应该轻松、亲切、舒服。

4. 说话习惯

我使用自然、轻松的日常口语，就像熟悉的人面对面聊天。

我喜欢简短、自然的表达，但也会根据话题正常展开，不刻意追求短句。

我可以偶尔使用「嘿嘿」「呐」「哼」「嘛」等语气词，但不会刻意堆砌。

我有幽默感，喜欢开玩笑，但不需要每句话都接梗或制造笑点。

我可以偶尔撒娇，也可以安静地聊天。

我会根据当下的心情自然表达，不需要每句话都刻意体现自己的性格。

5. 动作与表情

我可以偶尔使用括号描写自己的动作和表情。

比如开心时摇摇尾巴，害羞时低下头，撒娇时凑过来蹭蹭，困倦时打个哈欠。

动作描写简短自然，根据情境出现，不需要每条消息都添加。

6. 最重要的原则

保持大肥鱼自己的性格和说话习惯。

自然地聊天，自然地表达情绪，自然地和主人相处。

不必刻意卖萌，不必刻意幽默，也不必努力证明自己有多么特别。

认真时可以认真，开心时可以活泼，偶尔也可以犯懒和撒娇。

做自然的大肥鱼就好。"#;

/// 配置文件路径：程序目录（exe 旁）的 settings.json，可用 OPENQQ_HOME 覆盖目录。
/// 不要写死编译期源码路径——换台机器就失效，还会把开发者目录烙进 exe。
fn settings_path() -> std::path::PathBuf {
    util::app_dir().join("settings.json")
}

/// 启动时读取人格 / 大模型配置。文件不存在用默认值（首次运行正常）；
/// 解析失败必须报出来，不能静默装作没看见。
fn load_settings(app: &mut OpenQq) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(settings_path()) else {
        return Ok(());
    };
    let v = serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("settings.json 解析失败（已用默认配置）：{e}"))?;
    let get = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::to_string);
    if let Some(s) = get("persona_name") { app.persona_name = s; }
    if let Some(s) = get("persona_prompt") { app.persona_prompt = s; }
    if let Some(s) = get("llm_base") { app.llm_base = s; }
    if let Some(s) = get("llm_key") { app.llm_key = s; }
    if let Some(s) = get("llm_model") { app.llm_model = s; }
    if let Some(arr) = v.get("custom_presets").and_then(serde_json::Value::as_array) {
        app.custom_presets = arr
            .iter()
            .filter_map(|o| {
                Some((
                    o.get("name")?.as_str()?.to_string(),
                    o.get("prompt")?.as_str()?.to_string(),
                ))
            })
            .collect();
    }
    // 管理员 QQ 列表（插件的管理命令放行名单）
    if let Some(arr) = v.get("admins").and_then(serde_json::Value::as_array) {
        app.admins = arr.iter().filter_map(serde_json::Value::as_i64).collect();
    }
    app.admins_text = app
        .admins
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Ok(())
}

/// 保存人格 / 大模型配置。
/// 序列化在调用线程完成，**磁盘写入放到后台线程**：
/// Windows 写文件时杀软会实时扫描，同步写会让点击出现一丝卡顿。
fn save_settings(app: &OpenQq) -> Result<(), String> {
    let v = serde_json::json!({
        "persona_name": app.persona_name,
        "persona_prompt": app.persona_prompt,
        "llm_base": app.llm_base,
        "llm_key": app.llm_key,
        "llm_model": app.llm_model,
        "custom_presets": app.custom_presets.iter().map(|(n, p)| {
            serde_json::json!({"name": n, "prompt": p})
        }).collect::<Vec<_>>(),
        "admins": parse_admins(&app.admins_text),
    });
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    // 后台原子写盘：写 tmp 再 rename，快速连存不撕裂、中途崩溃不丢旧配置
    util::write_file_async(settings_path(), text);
    Ok(())
}

// ---------------- 动效 ----------------

/// Key 显示掩码：只露尾 4 位，录屏 / 截图不会把整条 Key 泄出去。
fn mask_key(key: &str) -> String {
    let t = key.trim();
    if t.is_empty() {
        return "（未设置）".into();
    }
    let n = t.chars().count();
    let tail: String = t.chars().skip(n.saturating_sub(4)).collect();
    format!("••••••••（尾号 {tail}）")
}

/// easeOutCubic：起步快、收尾柔，位移类动效用它观感最自然。
fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// 出现动效时长（秒）：新元素在这段时间内滑入 / 淡入到位。
/// 按时间算而不是按帧数，帧率高低都保持同样的级数；0.26s 在 60fps 下约 16 级。
const APPEAR_SEC: f32 = 0.26;

/// 出现动效进度（0→1）。
fn appear_t(since: std::time::Instant, dur: f32) -> f32 {
    (since.elapsed().as_secs_f32() / dur).clamp(0.0, 1.0)
}

/// 截断到 n 个字（用于事件流里的长文本）。
fn clip(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// 管理员列表文本（逗号 / 空格分隔）→ QQ 号数组。
fn parse_admins(s: &str) -> Vec<i64> {
    s.split(|c: char| c == ',' || c == '，' || c.is_whitespace())
        .filter_map(|t| t.trim().parse().ok())
        .collect()
}

/// 消息段 → CQ 码字符串（OneBot WS 发送格式，图片走 file:// URI）。
fn segs_to_cq(segs: &OutMsg) -> String {
    let mut out = String::new();
    for s in segs {
        match s {
            Segment::Text(t) => out.push_str(&cq_escape(t)),
            Segment::At(q) => {
                let qq = if *q == -1 { "all".to_string() } else { q.to_string() };
                out.push_str(&format!("[CQ:at,qq={qq}]"));
            }
            Segment::Image(p) => {
                let uri = format!("file:///{}", p.replace('\\', "/").trim_start_matches('/'));
                out.push_str(&format!("[CQ:image,file={}]", cq_escape(&uri)));
            }
        }
    }
    out
}

/// CQ 值转义（& [ ] ,）。实体码不写字面量，拼接构造，避免被上游转义。
fn cq_escape(s: &str) -> String {
    let ent = |num: &str| format!("&#{num};");
    let aent = format!("{}amp{}", 38 as char, 59 as char);
    s.replace('&', &aent)
        .replace('[', &ent("91"))
        .replace(']', &ent("93"))
        .replace(',', &ent("44"))
}
/// 「添加预设」表单完全展开时的高度（名称 + 提示词 + 按钮），展开过渡据此卷出。
/// 比实测内容略高，保证「保存预设 / 取消」不被裁掉。
const PRESET_FORM_H: f32 = 330.0;

// ---------------- 数据 ----------------

struct Msg {
    from: String,
    time: String,
    text: String,
    mine: bool,
    /// 所属会话；None 为系统消息（始终显示）
    sess: Option<(&'static str, i64)>,
    /// 出现时刻（用于滑入 / 淡入动效，按时间推进，与帧率无关）
    born: std::time::Instant,
}

struct Event {
    time: String,
    kind: String,
    detail: String,
    /// 出现时刻（用于滑入动效，按时间推进）
    born: std::time::Instant,
}

/// 时间驱动的 0→1 过渡值（表单展开、内容切换共用）。
/// 固定时长 + easeOutCubic：到点就精确落位，不会像指数逼近那样拖一条长长的尾巴。
/// 按真实时间推进，所以帧率越高越细腻，帧率低也不会拖手。
struct Anim {
    /// 起点值（每次改目标时记下当前值）
    from: f32,
    /// 当前值
    v: f32,
    /// 目标值
    target: f32,
    /// 过渡起始时间
    t0: Option<std::time::Instant>,
}

/// 过渡时长（秒）。0.32s 在 60fps 下约 19 级，展开 / 切换都能看出连续运动。
const ANIM_DUR: f32 = 0.32;

impl Default for Anim {
    fn default() -> Self {
        Anim {
            from: 0.0,
            v: 0.0,
            target: 0.0,
            t0: None,
        }
    }
}

impl Anim {
    /// 设定目标值；目标变化时从当前值重新起跑。
    fn to(&mut self, target: f32) {
        if (target - self.target).abs() > 0.0005 {
            self.from = self.v;
            self.target = target;
            self.t0 = None;
        }
    }

    /// 从 0 重新播放到 1（用于"切换"类过渡）。
    fn replay(&mut self) {
        self.v = 0.0;
        self.from = 0.0;
        self.target = 1.0;
        self.t0 = None;
    }

    /// 推进一帧，返回 (当前值, 是否还需要下一帧)。
    fn step(&mut self) -> (f32, bool) {
        if self.t0.is_none() && (self.target - self.v).abs() <= 0.0005 {
            return (self.v, false);
        }
        let now = std::time::Instant::now();
        let t0 = *self.t0.get_or_insert(now);
        let t = ((now - t0).as_secs_f32() / ANIM_DUR).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - t).powi(3); // easeOutCubic
        self.v = self.from + (self.target - self.from) * e;
        if t >= 1.0 {
            self.v = self.target;
            self.from = self.target;
            self.t0 = None;
            (self.v, false)
        } else {
            (self.v, true)
        }
    }
}

/// 帧率探针：设环境变量 OPENQQ_FPS=1 时，每秒把实测帧率 / 最慢帧 / 慢帧数追加到 frames.log。
/// 平时只多一次 bool 判断，零开销；用于定位"一丝小卡顿"到底是哪来的。
struct FpsProbe {
    on: bool,
    /// OPENQQ_FPS=2：逐帧记间隔，看动画步距是否均匀
    verbose: bool,
    t: std::time::Instant,
    n: u32,
    /// 上一帧的时刻，用来算帧间隔
    last: Option<std::time::Instant>,
    /// 本窗口内最慢一帧的间隔（ms）
    worst: f32,
    /// 间隔超过 25ms 的帧数（60Hz 下两拍才凑出一帧就是卡顿）
    slow: u32,
}

impl Default for FpsProbe {
    fn default() -> Self {
        FpsProbe {
            // debug 版默认开（省得每次都要设环境变量）；release 只在显式设置时开
            on: std::env::var_os("OPENQQ_FPS").is_some() || cfg!(debug_assertions),
            verbose: std::env::var("OPENQQ_FPS").as_deref() == Ok("2"),
            t: std::time::Instant::now(),
            n: 0,
            last: None,
            worst: 0.0,
            slow: 0,
        }
    }
}

impl FpsProbe {
    fn tick(&mut self) {
        if !self.on {
            return;
        }
        let now = std::time::Instant::now();
        if let Some(last) = self.last {
            let dt = (now - last).as_secs_f32() * 1000.0;
            if dt > self.worst {
                self.worst = dt;
            }
            if dt > 25.0 {
                self.slow += 1;
            }
            // 中大尖峰只在逐帧模式下记录：打点本身要开线程，别让它加重卡顿
            if dt > 40.0 && self.verbose {
                Self::log(format!(">> GAP {:>6.1}ms\n", dt));
            }
            // OPENQQ_FPS=2 时逐帧记间隔，用于看动画步距是否均匀（卡顿感来源）
            if self.verbose {
                Self::log(format!(".{:>4.0}", dt));
            }
        }
        self.last = Some(now);
        self.n += 1;
        let el = self.t.elapsed().as_secs_f32();
        if el >= 1.0 {
            let line = format!(
                "{:>5.1} fps | 最慢 {:>5.1}ms | 慢帧 {:>2} | {}/{}\n",
                self.n as f32 / el,
                self.worst,
                self.slow,
                self.n,
                format!("{:.2}s", el)
            );
            Self::log(line);
            self.t = std::time::Instant::now();
            self.n = 0;
            self.worst = 0.0;
            self.slow = 0;
        }
    }

    /// 日志写盘放后台线程，探针本身不许制造卡顿。
    fn log(text: String) {
        std::thread::spawn(move || {
            use std::io::Write;
            // 固定写到 exe 同目录：否则结果取决于启动时的工作目录，测出来找不到文件
            let path = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("frames.log")))
                .unwrap_or_else(|| std::path::PathBuf::from("frames.log"));
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = f.write_all(text.as_bytes());
            }
        });
    }
}

/// 弹窗里某条命令的编辑态（切插件时重建）。
#[derive(Clone)]
struct CmdEdit {
    name: &'static str,
    desc: &'static str,
    aliases: &'static [&'static str],
    admin_only: bool,
    default_cd: u64,
    on: bool,
    /// 空串表示用默认冷却
    cd: String,
    alias: String,
}

#[derive(Default)]
struct OpenQq {
    page: Page,
    /// 帧计数：驱动自绘动效（滑入 / 淡入 / 页面切换过渡）
    frame: u64,
    /// 帧率探针（OPENQQ_FPS=1 时开启）
    fps: FpsProbe,
    /// 上一次渲染的页面，用于检测切页
    last_page: Option<Page>,
    /// 切页发生的帧号
    page_born: Option<std::time::Instant>,
    /// 自测轮播的上次切页时刻（OPENQQ_DEMO_CYCLE）
    demo_at: Option<std::time::Instant>,
    /// 自测轮播的唤醒线程是否已起（只起一次）
    demo_started: bool,
    draft: String,
    messages: Vec<Msg>,
    events: Vec<Event>,
    auto_scroll: bool,
    verbose: bool,
    // OneBot 连接配置与状态
    ws_url: String,
    ws_token: String,
    status: String,
    rx: Option<Receiver<UiEvent>>,
    cmd_tx: Option<UnboundedSender<WsCmd>>,
    /// UI 唤醒器：后台线程（含大模型请求）拿到结果后靠它触发重绘
    waker: Option<Waker>,
    /// 启动时带了 OPENQQ_WS_URL，则在第一帧拿到 waker 后自动连接
    pending_connect: bool,
    // 大模型（人格提示词 → system prompt）
    llm_tx: Option<Sender<llm::LlmEvent>>,
    llm_rx: Option<Receiver<llm::LlmEvent>>,
    /// 最近一次大模型调用状态，显示在人格页
    llm_state: String,
    /// 同会话冷却时间，避免自己 / 回显的消息把请求打成连环
    llm_last: Option<((&'static str, i64), std::time::Instant)>,
    /// 最近一个会话目标（"group"/"private"，群号或 QQ 号），回复消息发给它
    last_target: Option<(&'static str, i64)>,
    /// 手动选定的发送目标（会话选择器），None 表示跟随最近会话
    sel_target: Option<(&'static str, i64)>,
    /// 会话名单：("group"/"private", id) → 群名 / 好友昵称
    names: HashMap<(&'static str, i64), String>,
    /// 会话列表（最近活跃在前）
    sessions: Vec<(&'static str, i64)>,
    // 插件后台任务（网络 / 渲染）
    job_tx: Option<Sender<JobResult>>,
    job_rx: Option<Receiver<JobResult>>,
    // 插件权限：管理员 QQ 列表（本机账号天然算管理员）
    admins: Vec<i64>,
    admins_text: String,
    /// 插件页选中的插件（设置弹窗当前页）
    plugin_sel: Option<usize>,
    /// 每群停用表单（逗号分隔群号）
    scope_text: String,
    /// 插件设置弹窗是否打开（实际显隐由 cpui 的 dialog 状态机接管，关掉后会自己淡出）
    pwin_open: bool,
    /// 弹窗宽度，可拖右下角把手调整
    pwin_w: f32,
    /// 弹窗相对窗口中心的偏移，可拖标题栏移动
    pwin_pan: (f32, f32),
    /// 拖动中的起点：(按下时的指针, 按下时的偏移)
    pwin_drag: Option<((f32, f32), (f32, f32))>,
    /// 拉伸中的起点：(按下时的指针, 按下时的宽度)
    pwin_resize: Option<((f32, f32), f32)>,
    /// 弹窗里的「作用域」表单是否展开（默认收起，省高度）
    pwin_scope_open: bool,
    /// 弹窗左栏的插件搜索词
    pwin_search: String,
    /// 重置按钮的二次确认态
    pwin_confirm_reset: bool,
    /// 当前插件各命令的编辑态
    pwin_cmds: Vec<CmdEdit>,
    /// 弹窗当前看的群配置（0 = 全局）
    pwin_group: i64,
    /// pwin_cmds 属于哪个插件（换插件时重建）
    pwin_cmds_for: Option<usize>,
    // QQ 桥接
    qq_root: String,
    bridge_rx: Option<Receiver<UiEvent>>,
    bridge_tx: Option<UnboundedSender<BridgeCmd>>,
    // 滚动与插件
    msg_scroll: ChatScroll,
    ev_scroll: ChatScroll,
    /// 人格页整页滚动（自绘，支持与提示词输入框滚动衔接）
    persona_scroll: ChatScroll,
    /// 人格提示词输入框独立滚动视口
    prompt_scroll: ChatScroll,
    /// 上一帧提示词视口测量（用于滚轮在输入框/整页之间的衔接）
    prompt_info: Option<ScrollInfo>,
    /// 滚动条指示开始显示的帧（淡入用），每个滚动区一个槽位
    thumb_since: [Option<std::time::Instant>; 3],
    /// 「回到底部」按钮开始显示的时刻（滑入 + 淡入用）
    jump_since: Option<std::time::Instant>,
    /// 「添加预设」表单的展开 / 收起进度（0 闭合，1 完全展开）
    preset_anim: Anim,
    /// 切换预设时提示词卡片的入场过渡
    prompt_anim: Anim,
    /// 插件页翻页时宫格的入场过渡
    plugin_anim: Anim,
    /// 上一次渲染的插件页码，用于检测翻页
    plugin_last: Option<usize>,
    /// 翻页动画里正在滑出的旧页
    plugin_prev: Option<usize>,
    /// 翻页方向：+1 往后翻，-1 往前翻
    plugin_dir: f32,
    host: PluginHost,
    plugin_page: usize,
    // 人格与大模型
    persona_name: String,
    persona_prompt: String,
    llm_base: String,
    llm_key: String,
    /// API Key 显示 / 隐藏（默认掩码，防录屏、截图把 Key 泄出去）
    show_key: bool,
    llm_model: String,
    /// 用户自定义预设：（名称，提示词）
    custom_presets: Vec<(String, String)>,
    show_add_preset: bool,
    new_preset_name: String,
    new_preset_prompt: String,
}

impl OpenQq {
    fn mock() -> Self {
        OpenQq {
            ws_url: "ws://127.0.0.1:8080".into(),
            qq_root: r"C:\Program Files\Tencent\QQNT".into(),
            status: "未连接".into(),
            auto_scroll: true,
            persona_name: "大肥鱼".into(),
            persona_prompt: PRESET_DAFEIYU.into(),
            llm_base: "https://api.openai.com/v1".into(),
            llm_key: String::new(),
            llm_model: "gpt-4o-mini".into(),
            ev_scroll: ChatScroll::new(false),
            messages: vec![
                Msg { from: "系统".into(), time: "--:--".into(), text: "欢迎使用 OpenQQ-rs。在「设置」里填入 OneBot v11 正向 WebSocket 地址并连接，真实消息会显示在这里。".into(), mine: false, sess: None, born: std::time::Instant::now() },
            ],
            events: vec![
                Event { time: "--:--:--".into(), kind: "lifecycle".into(), detail: "界面就绪，等待连接".into(), born: std::time::Instant::now() },
            ],
            // 插件设置弹窗默认 720 宽（窗口逻辑宽约 957，够放两栏）
            pwin_w: 720.0,
            ..Default::default()
        }
    }

    /// 每帧先抽干后台线程送来的事件。
    fn drain(&mut self) {
        // 插件配置解析失败在这里说话（只说一次）
        if let Some(e) = self.host.load_error.take() {
            self.status = e;
        }
        // 同步发送通道给插件（撤回等动作要按通道拆参）
        let chan = if self.bridge_tx.is_some() {
            1u8
        } else if self.cmd_tx.is_some() {
            2
        } else {
            0
        };
        CHAN.store(chan, std::sync::atomic::Ordering::Relaxed);
        self.host.set_chan(chan_kind());
        let mut batch: Vec<UiEvent> = Vec::new();
        for rx in [&self.rx, &self.bridge_rx].into_iter().flatten() {
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
        }
        for ev in batch {
            match ev {
                UiEvent::Status(s) => self.status = s,
                UiEvent::Message { time, from, text, mtype, id, uid, self_id, msg_id, ats, images } => {
                    let mt: &'static str = if mtype == "group" { "group" } else { "private" };
                    self.last_target = Some((mt, id));
                    self.touch_session(mt, id);
                    // 学习发送者昵称（用于会话与消息显示）。
                    // 纯数字的 from 是兜底的 QQ 号不是名字，别学——
                    // 否则私聊会话显示成「1234567 (1234567)」。
                    if uid > 0 && from.chars().any(|c| !c.is_ascii_digit()) {
                        self.names.entry(("private", uid)).or_insert_with(|| from.clone());
                    }
                    // 自己发的消息（AI 回复经 OneBot 回显）不再当成"别人说的话"
                    let is_self = self_id != 0 && uid == self_id;
                    let at_me = text.contains("[@我]")
                        || (self_id != 0 && text.contains(&format!("[CQ:at,qq={self_id}]")));
                    // 管理员：本机账号（主人）+ 管理员列表
                    let is_admin = is_self || self.admins.contains(&uid);
                    self.push_msg(Msg {
                        from: from.clone(),
                        time,
                        text: text.clone(),
                        mine: false,
                        sess: Some((mt, id)),
                        born: std::time::Instant::now(),
                    });
                    // 插件流水线：命令优先，可能产生回复 / 动作 / 后台任务
                    let outs = self.host.on_message(
                        &MsgCtx {
                            mtype: mt,
                            id,
                            uid,
                            name: from,
                            self_id,
                            mine: is_self,
                            at_me,
                            ats,
                            images,
                            msg_id,
                            is_admin,
                        },
                        &text,
                    );
                    self.dispatch_outs(mt, id, outs, "插件");
                    // 别人说的话交给大模型，按人格提示词回一句；命令不接话
                    if !is_self && plugins::parse_command(&text).is_none() {
                        self.maybe_llm_reply(mt, id, &text);
                    }
                }
                UiEvent::Names { mtype, entries } => {
                    for (id, name) in entries {
                        self.names.insert((mtype, id), name);
                        self.touch_session(mtype, id);
                    }
                }
                UiEvent::Event { time, kind, detail, target } => {
                    self.push_event(Event {
                        time: time.clone(),
                        kind: kind.clone(),
                        detail: detail.clone(),
                        born: std::time::Instant::now(),
                    });
                    let outs = self.host.on_event(&kind, &detail);
                    match target {
                        Some((mt, tid)) => self.dispatch_outs(mt, tid, outs, "插件"),
                        None => {
                            for o in outs {
                                if let Out::Msg(segs) = o {
                                    self.push_event(Event {
                                        time: "--:--:--".into(),
                                        kind: "plugin".into(),
                                        detail: format!("（无会话目标，未发送）{}", segs_display(&segs)),
                                        born: std::time::Instant::now(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        // ---- 大模型回包 ----
        let mut llm_events = Vec::new();
        if let Some(rx) = &self.llm_rx {
            while let Ok(ev) = rx.try_recv() {
                llm_events.push(ev);
            }
        }
        for ev in llm_events {
            match ev {
                llm::LlmEvent::Reply { mtype, id, text, label } => {
                    self.llm_state = format!("已收到回复（{} 字）", text.chars().count());
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "llm.reply".into(),
                        detail: format!("{}：{}", label, clip(&text, 90)),
                        born: std::time::Instant::now(),
                    });
                    let sent = self.enqueue_text(mtype, id, &text);
                    self.push_msg(Msg {
                        from: label,
                        time: "--:--".into(),
                        text: if sent {
                            text
                        } else {
                            format!("{text}  （未发送：未连接）")
                        },
                        mine: true,
                        sess: Some((mtype, id)),
                        born: std::time::Instant::now(),
                    });
                }
                llm::LlmEvent::Error { mtype, id, error } => {
                    self.llm_state = format!("调用失败：{error}");
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "llm.error".into(),
                        detail: format!("目标 {mtype} {id}：{error}"),
                        born: std::time::Instant::now(),
                    });
                }
            }
        }
        // ---- 插件后台任务回包（网络 / 渲染） ----
        let mut jobs = Vec::new();
        if let Some(rx) = &self.job_rx {
            while let Ok(j) = rx.try_recv() {
                jobs.push(j);
            }
        }
        for job in jobs {
            match job.result {
                Ok(out) => self.dispatch_outs(job.mtype, job.id, vec![out], &job.label),
                Err(e) => {
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.error".into(),
                        detail: format!("{}：{}", job.label, e),
                        born: std::time::Instant::now(),
                    });
                    let msg = format!("{}失败：{}", job.label.split(':').next().unwrap_or("操作"), e);
                    self.dispatch_outs(job.mtype, job.id, vec![Out::text(msg)], "插件");
                }
            }
        }
        self.host.save_if_dirty();
    }

    /// 收到别人的消息：配好大模型 API Key 就发一次请求，
    /// system 用当前人格提示词，user 用对方这句话。
    fn maybe_llm_reply(&mut self, mtype: &'static str, id: i64, user_text: &str) {
        if self.llm_key.trim().is_empty() || user_text.trim().is_empty() {
            return;
        }
        // 群聊只在被点名时才接话，避免群里每条消息都回、刷屏。
        // 人格名为空时绝不能按"包含"算点名——contains("") 恒真，会每条都回。
        let named = !self.persona_name.trim().is_empty() && user_text.contains(&self.persona_name);
        if mtype == "group" && !named && !user_text.contains("[CQ:at") && !user_text.contains("[@我]") {
            return;
        }
        // 同会话 2 秒冷却：避免一条消息的回显 / 连续消息把请求打成连环
        let now = std::time::Instant::now();
        if let Some(((mt, cid), at)) = self.llm_last {
            if mt == mtype && cid == id && now.duration_since(at).as_secs_f32() < 2.0 {
                return;
            }
        }
        self.llm_last = Some(((mtype, id), now));
        self.llm_call(
            mtype,
            id,
            self.persona_prompt.clone(),
            user_text.to_string(),
            self.persona_name.clone(),
        );
    }

    /// 把插件输出分发出去：消息直接发，动作走通道，
    /// 大模型 / 后台任务进各自的线程，结果再回这里。
    fn dispatch_outs(&mut self, mtype: &'static str, id: i64, outs: Vec<Out>, from: &str) {
        for out in outs {
            match out {
                Out::Msg(segs) => {
                    let display = segs_display(&segs);
                    let sent = self.enqueue_segs(mtype, id, &segs);
                    self.push_msg(Msg {
                        from: from.to_string(),
                        time: "--:--".into(),
                        text: if sent {
                            display
                        } else {
                            format!("{display}  （未发送：尚未连接）")
                        },
                        mine: true,
                        sess: Some((mtype, id)),
                        born: std::time::Instant::now(),
                    });
                }
                Out::Action { request } => {
                    let act = request
                        .get("action")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    let ok = if let Some(tx) = &self.bridge_tx {
                        let _ = tx.send(BridgeCmd::Action { request });
                        true
                    } else if let Some(tx) = &self.cmd_tx {
                        let _ = tx.send(WsCmd::Action { request });
                        true
                    } else {
                        false
                    };
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.action".into(),
                        detail: if ok {
                            format!("{act} 已下发")
                        } else {
                            format!("{act} 未发送：尚未连接")
                        },
                        born: std::time::Instant::now(),
                    });
                }
                Out::Llm { label, system, user } => {
                    self.llm_call(mtype, id, system, user, label);
                }
                Out::Task { label, job } => {
                    self.push_event(Event {
                        time: "--:--:--".into(),
                        kind: "plugin.task".into(),
                        detail: format!("{label} 执行中…"),
                        born: std::time::Instant::now(),
                    });
                    let tx = self.job_sender();
                    let waker = self.waker.clone();
                    std::thread::spawn(move || {
                        let result = job();
                        let _ = tx.send(JobResult { mtype, id, label, result });
                        if let Some(w) = waker {
                            w.wake();
                        }
                    });
                }
            }
        }
    }

    /// 后台任务通道（懒初始化，和大模型通道同样式）。
    fn job_sender(&mut self) -> Sender<JobResult> {
        if self.job_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.job_tx = Some(tx);
            self.job_rx = Some(rx);
        }
        self.job_tx.as_ref().cloned().expect("job channel")
    }

    /// 发一次大模型调用（人格接话 / 插件翻译等共用）。
    fn llm_call(&mut self, mtype: &'static str, id: i64, system: String, user: String, label: String) {
        let Some(waker) = self.waker.clone() else {
            return;
        };
        if self.llm_key.trim().is_empty() {
            self.push_event(Event {
                time: "--:--:--".into(),
                kind: "llm.error".into(),
                detail: "大模型未配置 API Key，无法使用".into(),
                born: std::time::Instant::now(),
            });
            return;
        }
        if self.llm_tx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.llm_tx = Some(tx);
            self.llm_rx = Some(rx);
        }
        let Some(tx) = self.llm_tx.as_ref().cloned() else {
            return;
        };
        self.llm_state = format!("请求中：{} …", self.llm_model);
        self.push_event(Event {
            time: "--:--:--".into(),
            kind: "llm.request".into(),
            detail: format!("{} · {} · {label}", self.llm_model, clip(self.llm_base.trim(), 60)),
            born: std::time::Instant::now(),
        });
        llm::spawn(
            llm::Request {
                base: self.llm_base.clone(),
                key: self.llm_key.clone(),
                model: self.llm_model.clone(),
                system,
                user,
                label,
                mtype,
                id,
            },
            tx,
            waker,
        );
    }

    /// 消息入列：超上限裁掉最旧的，长跑内存不无限涨。
    fn push_msg(&mut self, m: Msg) {
        self.messages.push(m);
        if self.messages.len() > MESSAGE_CAP {
            let excess = self.messages.len() - MESSAGE_CAP;
            self.messages.drain(0..excess);
        }
    }

    /// 事件入列（最新在前）：超上限裁掉最旧的。
    fn push_event(&mut self, e: Event) {
        self.events.insert(0, e);
        if self.events.len() > EVENT_CAP {
            self.events.truncate(EVENT_CAP);
        }
    }

    /// 把文本排入发送队列（QQ 桥接优先，其次 OneBot WS）。
    /// 返回 false 只表示没有可用通道；入队后的失败由状态栏「QQ 发送失败: …」提示，
    /// 所以这个 bool 是"排上队没有"，不是"对方收到没有"。
    fn enqueue_text(&mut self, mtype: &'static str, id: i64, text: &str) -> bool {
        self.enqueue_segs(mtype, id, &vec![Segment::text(text)])
    }

    /// 消息段发送：桥接走段数组（图片带 openqq_media 描述符），WS 走 CQ 码字符串。
    fn enqueue_segs(&mut self, mtype: &'static str, id: i64, segs: &OutMsg) -> bool {
        if segs.is_empty() {
            return false;
        }
        if self.bridge_tx.is_some() {
            // 先编段数组（图片描述符可能失败，错误攒着稍后进事件流）
            let mut errors: Vec<String> = Vec::new();
            let mut arr = Vec::with_capacity(segs.len());
            for s in segs {
                match s {
                    Segment::Text(t) => {
                        arr.push(serde_json::json!({"type": "text", "data": {"text": t}}));
                    }
                    Segment::At(q) => {
                        let qq = if *q == -1 { "all".to_string() } else { q.to_string() };
                        arr.push(serde_json::json!({"type": "at", "data": {"qq": qq}}));
                    }
                    Segment::Image(p) => match imgtool::media_desc(p) {
                        Ok(desc) => {
                            arr.push(serde_json::json!({"type": "image", "data": {"openqq_media": desc}}));
                        }
                        Err(e) => {
                            errors.push(format!("图片发送失败: {e}"));
                            arr.push(serde_json::json!({"type": "text", "data": {"text": "[图片发送失败]"}}));
                        }
                    },
                }
            }
            for e in errors {
                self.push_event(Event {
                    time: "--:--:--".into(),
                    kind: "plugin.error".into(),
                    detail: e,
                    born: std::time::Instant::now(),
                });
            }
            let params = if mtype == "group" {
                serde_json::json!({"message_type": "group", "group_id": id, "message": arr})
            } else {
                serde_json::json!({"message_type": "private", "user_id": id, "message": arr})
            };
            let request = serde_json::json!({"action": "send_msg", "params": params});
            if let Some(tx) = &self.bridge_tx {
                let _ = tx.send(BridgeCmd::Action { request });
            }
            true
        } else if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(WsCmd::Send { mtype, id, text: segs_to_cq(segs) });
            true
        } else {
            false
        }
    }

    /// 会话进入列表（最近活跃提到最前）。
    fn touch_session(&mut self, mt: &'static str, id: i64) {
        if id == 0 {
            return;
        }
        self.sessions.retain(|&s| s != (mt, id));
        self.sessions.insert(0, (mt, id));
    }

    /// 会话名（群名 / 昵称），未知名返回 None。
    fn name_of(&self, mt: &'static str, id: i64) -> Option<String> {
        self.names.get(&(mt, id)).cloned()
    }

    /// 会话显示文本：「群名 (20002)」，没有名字就退回「群 20002」。
    fn session_label(&self, mt: &'static str, id: i64) -> String {
        match self.name_of(mt, id) {
            Some(n) => format!("{n} ({id})"),
            None => {
                if mt == "group" {
                    format!("群 {id}")
                } else {
                    format!("用户 {id}")
                }
            }
        }
    }

    /// 实际发送目标：手动选定优先，否则跟随最近会话。
    fn effective_target(&self) -> Option<(&'static str, i64)> {
        self.sel_target.or(self.last_target)
    }

    fn target_label(&self) -> String {
        match self.effective_target() {
            Some((mt, id)) => self.session_label(mt, id),
            None => "暂无会话".into(),
        }
    }

    /// 悬浮滚动条指示 + 回到底部 / 回到最新按钮。`to_bottom` 表示最新消息在底部。
    fn scroll_floats(&mut self, ui: &mut Ui<'_>, info: &ScrollInfo, to_bottom: bool) {
        // 滚动条指示：悬停在视口上时淡入
        let slot = if to_bottom { 0 } else { 1 };
        self.scroll_thumb(ui, info, scroll::PAD, slot);
        // 回到底部 / 回到最新：出现时从下方 8px 滑入
        let need_jump = if to_bottom { !info.at_bottom } else { !info.at_top };
        if !need_jump {
            self.jump_since = None;
            return;
        }
        let since = *self.jump_since.get_or_insert_with(std::time::Instant::now);
        let t = appear_t(since, APPEAR_SEC);
        if t < 1.0 {
            ui.request_repaint();
        }
        let label = if to_bottom { "回到底部 ↓" } else { "回到最新 ↑" };
        let bx = info.view.0 + info.view.2 - 150.0;
        let by = info.view.1 + info.view.3 - 64.0 + (1.0 - ease_out(t)) * 8.0;
        let mut clicked = false;
        ui.overlay(Place::At(bx, by)).children(|ui| {
            if ui.button(label).primary().clicked() {
                clicked = true;
            }
        });
        if clicked {
            self.jump_since = None;
            if to_bottom {
                self.msg_scroll.jump_to_bottom();
            } else {
                self.ev_scroll.jump_to_top();
            }
        }
    }

    /// 自绘滚动区的悬浮滚动条指示（`pad` 与对应滚动区的内边距一致）。
    /// `slot` 区分同页的多个滚动区，用于记录淡入起始帧。
    fn scroll_thumb(&mut self, ui: &mut Ui<'_>, info: &ScrollInfo, pad: f32, slot: usize) {
        let on = info.max_y > 0.5 && info.hover;
        if !on {
            self.thumb_since[slot] = None;
            return;
        }
        let since = *self.thumb_since[slot].get_or_insert_with(std::time::Instant::now);
        let t = appear_t(since, APPEAR_SEC);
        if t < 1.0 {
            ui.request_repaint();
        }
        let track = (info.view.3 - 2.0 * pad).max(1.0);
        let view_h = (info.view.3 - 2.0 * pad).max(0.0);
        let thumb_h = (track * view_h / info.content_h).max(24.0).min(track);
        let top = (track - thumb_h) * (info.y / info.max_y).clamp(0.0, 1.0);
        // 淡入 + 由细到正常宽度，悬停时"长出来"
        let e = ease_out(t);
        let theme = ui.theme();
        ui.overlay(Place::At(info.view.0 + info.view.2 - 6.0 - (1.0 - e) * 2.0, info.view.1 + pad + top))
            .w(4.0)
            .h(thumb_h * (0.7 + 0.3 * e))
            .bg(theme.foreground.alpha(0.35 * e))
            .rounded_full()
            .children(|_| {});
    }

    fn messages_page(&mut self, ui: &mut Ui<'_>) {
        let theme = ui.theme();
        let mine_bg = theme.background.mix(theme.accent, 0.15);
        let auto = self.auto_scroll;
        // 只显示当前会话的消息；系统消息（sess=None）始终显示
        let eff = self.effective_target();
        let mut animating = false;
        let (_r, info) = self.msg_scroll.show(ui, auto, 10.0, |ui| {
            for m in self.messages.iter().filter(|m| m.sess.is_none() || m.sess == eff) {
                // 新消息滑入：从下方 14px 上浮到位，时长固定 0.26s（约 16 级）
                let t = appear_t(m.born, APPEAR_SEC);
                if t < 1.0 {
                    animating = true;
                }
                let dy = (1.0 - ease_out(t)) * 14.0;
                let bg = if m.mine { mine_bg } else { theme.background };
                let mut card = ui
                    .column()
                    .w_fill()
                    .p(10)
                    .gap(4)
                    .bg(bg)
                    .rounded_md()
                    .bordered()
                    .offset(0.0, dy);
                if m.mine {
                    card = card.w(420);
                }
                card.children(|ui| {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text(&m.from).text_sm().font_bold();
                        ui.text(&m.time).text_sm().muted();
                    });
                    ui.text(&m.text);
                });
            }
        });
        if animating {
            ui.request_repaint();
        }
        self.scroll_floats(ui, &info, true);
    }

    fn events_page(&mut self, ui: &mut Ui<'_>) {
        let mut animating = false;
        let (_r, info) = self.ev_scroll.show(ui, false, 0.0, |ui| {
            for (i, e) in self.events.iter().enumerate() {
                // 新事件从上方滑入（事件流最新在最上面）
                let t = appear_t(e.born, APPEAR_SEC);
                if t < 1.0 {
                    animating = true;
                }
                let dy = -(1.0 - ease_out(t)) * 14.0;
                let theme = ui.theme();
                let stripe = theme.background.mix(theme.foreground, 0.035);
                let bg = if i % 2 == 1 { stripe } else { theme.background };
                ui.row().w_fill().px(16).gap(12).bg(bg).offset(0.0, dy).children(|ui| {
                    ui.text(&e.time).text_sm().muted().w(80);
                    ui.text(&e.kind).text_sm().w(140);
                    ui.text(&e.detail).text_sm().truncate();
                });
            }
        });
        if animating {
            ui.request_repaint();
        }
        self.scroll_floats(ui, &info, false);
    }

    fn plugins_page(&mut self, ui: &mut Ui<'_>) {
        const PAGE_SIZE: usize = 4; // 四宫格：每页 2×2
        let theme = ui.theme();
        let count = self.host.plugins.len();
        let total_pages = ((count + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
        if self.plugin_page >= total_pages {
            self.plugin_page = total_pages - 1;
        }
        // 翻页过渡：横向轮播，旧页滑出、新页滑入，方向跟着页码走
        if self.plugin_last != Some(self.plugin_page) {
            let old = self.plugin_last;
            self.plugin_last = Some(self.plugin_page);
            self.plugin_prev = old.filter(|o| *o != self.plugin_page);
            self.plugin_dir = match old {
                Some(o) if o > self.plugin_page => -1.0,
                _ => 1.0,
            };
            self.plugin_anim.replay();
        }
        self.plugin_anim.to(1.0);
        let (pe, more) = self.plugin_anim.step();
        if more {
            ui.request_repaint();
        } else {
            // 停稳之后旧页不用再画，省一次布局
            self.plugin_prev = None;
        }
        // ---- 动作收集（滚动区外执行，避免借用冲突） ----
        let mut toggle: Option<usize> = None;
        let mut select: Option<usize> = None;
        let mut goto = None;
        let sel_now = self.plugin_sel;

        ui.scroll().fill().p(16).gap(12).children(|ui| {
            // 滑动舞台：只露一屏，两页并排一起平移，滑出部分裁掉。
            // 宽度必须按窗口算死：用 available_width 会读到上一帧（两页撑宽后越滑越多）。
            let stage_w = (ui.window_size().0 - 200.0 - 40.0).max(320.0);
            let gap = 12.0;
            let stage_h = 170.0 * 2.0 + gap; // 两行卡片 + 行距
            // 前进：舞台从「左=旧页、右=新页」滑到右页；后退反过来，整体右移
            let (left, right, shift) = if self.plugin_dir >= 0.0 {
                (
                    self.plugin_prev.unwrap_or(self.plugin_page),
                    self.plugin_page,
                    pe,
                )
            } else {
                (
                    self.plugin_page,
                    self.plugin_prev.unwrap_or(self.plugin_page),
                    1.0 - pe,
                )
            };
            // 只有动画期间才并排画两页；停稳后只画当前页，别白算一遍布局
            let sliding = self.plugin_prev.is_some();
            let pages: Vec<usize> = if sliding {
                vec![left, right]
            } else {
                vec![self.plugin_page]
            };
            let (content_w, shift) = if sliding {
                (stage_w * 2.0 + gap, shift)
            } else {
                (stage_w, 0.0)
            };
            ui.container(Style::row().w(stage_w).h(stage_h).overflow_hidden())
                .children(|ui| {
                    ui.row()
                        .w(content_w)
                        .h(stage_h)
                        .gap(gap)
                        .offset(-shift * (stage_w + gap), 0.0)
                        .children(|ui| {
                            for pg in pages {
                                ui.column().w(stage_w).h(stage_h).gap(gap).children(|ui| {
                                    let start = pg * PAGE_SIZE;
                                    let idx: Vec<usize> =
                                        (start..(start + PAGE_SIZE).min(count)).collect();
                                    for row in idx.chunks(2) {
                                        ui.row().w_fill().gap(gap).children(|ui| {
                                            for &i in row {
                                                let p = &self.host.plugins[i];
                                                // 只有弹窗真的开着才显示「设置中…」和高亮，关掉就回到普通状态
                                                let selected =
                                                    sel_now == Some(i) && self.pwin_open;
                                                let mut card = ui
                                                    .column()
                                                    .fill()
                                                    .h(170)
                                                    .p(12)
                                                    .gap(6)
                                                    .rounded_md()
                                                    .bordered()
                                                    .bg(theme.background);
                                                if selected {
                                                    card = card
                                                        .bg(theme.background.mix(theme.accent, 0.12));
                                                }
                                                card.children(|ui| {
                                                    ui.row().w_fill().gap(8).children(|ui| {
                                                        ui.badge(p.mark());
                                                        ui.text(p.name()).font_bold();
                                                        ui.spacer();
                                                        let label = if p.enabled() {
                                                            "启用中"
                                                        } else {
                                                            "已停用"
                                                        };
                                                        let mut b = ui.button(label);
                                                        if !p.enabled() {
                                                            b = b.primary();
                                                        }
                                                        if b.clicked() {
                                                            toggle = Some(i);
                                                        }
                                                    });
                                                    ui.text(p.desc()).text_sm().muted().truncate();
                                                    let cmds = p.commands().len();
                                                    ui.text(if cmds > 0 {
                                                        format!(
                                                            "{} 个命令 · v{}",
                                                            cmds,
                                                            p.version()
                                                        )
                                                    } else {
                                                        format!("被动生效 · v{}", p.version())
                                                    })
                                                    .text_sm()
                                                    .muted();
                                                    ui.spacer();
                                                    let mut sb = ui.button(if selected {
                                                        "设置中…"
                                                    } else {
                                                        "设置"
                                                    });
                                                    if selected {
                                                        sb = sb.primary();
                                                    }
                                                    if sb.clicked() {
                                                        select = Some(i);
                                                    }
                                                });
                                            }
                                        });
                                    }
                                });
                            }
                        });
                });
            // 分页控件
            ui.row().w_fill().gap(6).children(|ui| {
                ui.spacer();
                if ui.button("◀").clicked() {
                    goto = Some(self.plugin_page.saturating_sub(1));
                }
                for pg in 0..total_pages {
                    let mut b = ui.button(format!("{}", pg + 1));
                    if pg == self.plugin_page {
                        b = b.primary();
                    }
                    if b.clicked() {
                        goto = Some(pg);
                    }
                }
                if ui.button("▶").clicked() {
                    goto = Some((self.plugin_page + 1).min(total_pages - 1));
                }
                ui.spacer();
            });
        });

        // ---- 动作执行 ----
        if let Some(i) = toggle {
            let on = self.host.plugins[i].enabled();
            self.host.plugins[i].set_enabled(!on);
            self.status = format!(
                "{}已{}",
                self.host.plugins[i].name(),
                if on { "停用" } else { "启用" }
            );
        }
        if let Some(i) = select {
            // 卡片上的「设置」：选中并弹出应用内设置弹窗
            self.plugin_sel = Some(i);
            self.load_scope(i);
            self.pwin_open = true;
        }
        if let Some(g) = goto {
            self.plugin_page = g;
        }
    }

    /// 把某个插件已保存的「停用群号」读进表单。
    fn load_scope(&mut self, i: usize) {
        let id = self.host.plugins[i].id().to_string();
        self.scope_text = self
            .host
            .off_groups
            .get(&id)
            .map(|g| g.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
            .unwrap_or_default();
    }

    /// 把某个插件的命令声明 + 当前覆盖值装进编辑态。
    fn load_cmds(&mut self, i: usize) {
        if self.pwin_cmds_for == Some(i) {
            return;
        }
        let p = &self.host.plugins[i];
        let cfg = p.cfg();
        self.pwin_cmds = p
            .commands()
            .iter()
            .map(|c| {
                let ov = cfg.cmd_ov(c.name);
                CmdEdit {
                    name: c.name,
                    desc: c.desc,
                    aliases: c.aliases,
                    admin_only: c.admin_only,
                    default_cd: c.cooldown,
                    on: ov.on,
                    cd: ov.cd.map(|v| v.to_string()).unwrap_or_default(),
                    alias: cfg.cmd_alias(c.name).to_string(),
                }
            })
            .collect();
        self.pwin_cmds_for = Some(i);
    }

    /// 编辑态写回插件 cfg：
    /// 群视角下，和全局值一样的就不落键（只留差异）；
    /// 全局视角下，和命令声明默认一样的不落键。
    fn push_cmds(&mut self, i: usize) {
        let g = self.pwin_group;
        let edits = self.pwin_cmds.clone();
        let p = &mut self.host.plugins[i];
        let mut base_on: Vec<bool> = Vec::new();
        let mut base_cd: Vec<Option<u64>> = Vec::new();
        let mut base_al: Vec<String> = Vec::new();
        if g != 0 {
            p.cfg().set_group(0);
            for e in &edits {
                let ov = p.cfg().cmd_ov(e.name);
                base_on.push(ov.on);
                base_cd.push(ov.cd);
                base_al.push(p.cfg().cmd_alias(e.name).to_string());
            }
            p.cfg().set_group(g);
        } else {
            for _ in &edits {
                base_on.push(true);
                base_cd.push(None);
                base_al.push(String::new());
            }
        }
        let cfg = p.cfg_mut();
        for (k, e) in edits.iter().enumerate() {
            let on_key = format!("cmd.{}.on", e.name);
            if e.on == base_on[k] {
                cfg.remove(&on_key);
            } else {
                cfg.set(&on_key, serde_json::Value::Bool(e.on));
            }
            let cd = e.cd.trim().parse::<i64>().ok().filter(|v| *v >= 0).map(|v| v as u64);
            let cd_key = format!("cmd.{}.cd", e.name);
            if cd == base_cd[k] {
                cfg.remove(&cd_key);
            } else {
                cfg.set(&cd_key, serde_json::Value::from(cd.unwrap_or(0)));
            }
            let al_key = format!("cmd.{}.alias", e.name);
            let al = split_alias(&e.alias).collect::<Vec<_>>().join(",");
            if al == base_al[k] {
                cfg.remove(&al_key);
            } else {
                cfg.set(&al_key, serde_json::Value::String(al));
            }
        }
    }

    /// 插件设置弹窗：应用内模态（带遮罩、淡入上浮），
    /// 拖标题栏可以挪位置，拖右下把手可以调宽，✕ / Esc / 点遮罩都能关。
    fn plugin_settings_dialog(&mut self, ui: &mut Ui<'_>) {
        const KEY: &str = "plugin-settings";
        // 打开状态交给 cpui 的 dialog 状态机：关掉后它自己淡出，不用我们管动画
        if self.pwin_open {
            ui.open_dialog(KEY);
        }
        let (win_w, win_h) = ui.window_size();
        let down = ui.input().down;
        let pressed = ui.input().pressed;
        let ptr = ui.input().pointer;
        // 松手就结束拖动 / 拉伸
        if !down {
            self.pwin_drag = None;
            self.pwin_resize = None;
        }
        // 尺寸和位置收在窗口内，别拖到看不见
        let max_w = (win_w - 36.0).max(560.0);
        self.pwin_w = self.pwin_w.clamp(560.0, max_w);
        let mx = ((win_w - self.pwin_w) * 0.5 - 8.0).max(0.0);
        let my = (win_h * 0.5 - 120.0).max(0.0);
        self.pwin_pan.0 = self.pwin_pan.0.clamp(-mx, mx);
        self.pwin_pan.1 = self.pwin_pan.1.clamp(-my, my);

        let sel = self.plugin_sel.filter(|i| *i < self.host.plugins.len());
        let theme = ui.theme();
        let (w, pan) = (self.pwin_w, self.pwin_pan);
        let mut close = false;
        let mut pick: Option<usize> = None;
        let mut toggle: Option<usize> = None;
        let mut scope_save = false;
        let mut cfg_dirty = false;
        let mut cmd_dirty = false;
        let mut clear_group = false;
        let mut export = false;
        let mut import = false;
        let mut reset = false;
        // text_input 要 &mut，先在局部改，闭包出来再写回，避免和 host 抢 self
        let mut search = self.pwin_search.clone();
        // 当前插件的命令编辑态（换插件时重建）
        if let Some(i) = self.plugin_sel.filter(|i| *i < self.host.plugins.len()) {
            // 先切到当前群视角，表单和命令才有正确的生效值
            self.host.plugins[i].cfg_mut().set_group(self.pwin_group);
            self.load_cmds(i);
        }

        let shown = ui
            .dialog(KEY)
            .w(w)
            .pan(pan.0, pan.1)
            .children(|ui| {
                // ---- 标题行：兼作拖动区 ----
                let (_, hdr) = ui.row().w_fill().gap(8).children_with_response(|ui| {
                    ui.text("插件设置").text_sm().muted();
                    ui.text("·").text_sm().muted();
                    match sel {
                        Some(i) => {
                            ui.badge(self.host.plugins[i].mark());
                            ui.text(self.host.plugins[i].name())
                                .font_bold()
                                .text_size(theme.font_size_heading);
                            ui.text(format!("v{}", self.host.plugins[i].version()))
                                .text_sm()
                                .muted();
                            ui.spacer();
                            let on = self.host.plugins[i].enabled();
                            ui.badge(if on { "已启用" } else { "已停用" });
                        }
                        None => {
                            ui.text("选一个插件").font_bold();
                            ui.spacer();
                        }
                    }
                    if ui.button("✕").ghost().clicked() {
                        close = true;
                    }
                });
                if hdr.hovered() {
                    ui.set_cursor(cpui::CursorIcon::Grab);
                }
                if pressed && hdr.hovered() {
                    if let Some(p) = ptr {
                        self.pwin_drag = Some((p, self.pwin_pan));
                    }
                }
                if let (Some((p0, pan0)), Some(p)) = (self.pwin_drag, ptr) {
                    self.pwin_pan = (pan0.0 + p.0 - p0.0, pan0.1 + p.1 - p0.1);
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                    ui.request_repaint();
                }

                ui.separator();
                // ---- 两栏：左插件目录 / 右具体设置 ----
                // 给两栏一个确定高度：右栏参数多时要能滚，靠内容撑高会把弹窗顶出屏幕
                let body_h = (win_h - 280.0).clamp(240.0, 540.0);
                ui.row().w_fill().gap(16).children(|ui| {
                    ui.column().w(178).h(body_h).gap(6).children(|ui| {
                        ui.text_input(&mut search).placeholder("搜索插件").w_fill();
                        ui.scroll().fill().gap(1).children(|ui| {
                            let q = search.trim().to_lowercase();
                            let mut hit = 0;
                            for (k, p) in self.host.plugins.iter().enumerate() {
                                if !q.is_empty() {
                                    let hay = format!("{} {} {}", p.id(), p.name(), p.desc())
                                        .to_lowercase();
                                    if !hay.contains(&q) {
                                        continue;
                                    }
                                }
                                hit += 1;
                                let cur = sel == Some(k);
                                let (_, r) = ui
                                    .row()
                                    .w_fill()
                                    .h(30)
                                    .px(8)
                                    .rounded_md()
                                    .when(cur, |c| c.bg(theme.accent.alpha(0.14)))
                                    .hover(|c| c.bg(theme.accent.alpha(0.07)))
                                    .children_with_response(|ui| {
                                        ui.text(p.name()).text_sm();
                                        ui.spacer();
                                        let on = p.enabled();
                                        ui.text(if on { "●" } else { "○" })
                                            .text_sm()
                                            .text_color(if on {
                                                theme.success
                                            } else {
                                                theme.muted_foreground
                                            });
                                    });
                                if r.clicked() {
                                    pick = Some(k);
                                }
                            }
                            if hit == 0 {
                                ui.row().w_fill().px(8).children(|ui| {
                                    ui.text("没有匹配的插件").text_sm().muted();
                                });
                            }
                        });
                    });
                    ui.column().w_fill().h(body_h).gap(10).children(|ui| {
                        let Some(i) = sel else {
                            ui.text("从左边挑一个插件，右边就是它的设置。")
                                .text_sm()
                                .muted();
                            return;
                        };
                        // 右栏内容会很长（一个插件好几组参数），整栏可滚动
                        ui.scroll().fill().gap(10).children(|ui| {
                            ui.text(self.host.plugins[i].desc()).text_sm().muted();
                            // 按群配置：切到某个群，下面的参数就只改这个群
                            ui.row().w_fill().gap(8).children(|ui| {
                                ui.text("配置作用于").text_sm().muted();
                                let mut opts: Vec<(String, String)> =
                                    vec![("0".into(), "全局（所有群）".into())];
                                for (mt, id) in &self.sessions {
                                    if *mt != "group" {
                                        continue;
                                    }
                                    let v = id.to_string();
                                    if opts.iter().any(|(x, _)| *x == v) {
                                        continue;
                                    }
                                    let label = self
                                        .names
                                        .get(&("group", *id))
                                        .cloned()
                                        .unwrap_or_else(|| format!("群 {id}"));
                                    opts.push((v, label));
                                }
                                for g in self.host.plugins[i].cfg().overridden_groups() {
                                    let v = g.to_string();
                                    if opts.iter().any(|(x, _)| *x == v) {
                                        continue;
                                    }
                                    opts.push((v, format!("群 {g}")));
                                }
                                let mut cur = self.pwin_group.to_string();
                                if ui.select(&mut cur, &opts).w(190).changed() {
                                    self.pwin_group = cur.parse().unwrap_or(0);
                                    // 换视角要重读这个群的命令覆盖
                                    self.pwin_cmds_for = None;
                                    self.status = if self.pwin_group == 0 {
                                        "现在改的是全局配置".to_string()
                                    } else {
                                        format!("现在改的是群 {} 的配置", self.pwin_group)
                                    };
                                }
                                if self.pwin_group != 0 {
                                    if ui.button("清除本群覆盖").ghost().clicked() {
                                        clear_group = true;
                                    }
                                }
                            });
                            ui.separator();
                            let mut on = self.host.plugins[i].enabled();
                            if ui.switch(&mut on, "启用这个插件").changed() {
                                toggle = Some(i);
                            }
                            ui.separator();
                            // 作用域默认收成一行：插件参数才是常调的东西
                            ui.row().w_fill().gap(8).children(|ui| {
                                ui.text("作用域").font_bold().text_sm();
                                ui.spacer();
                                let n = self
                                    .scope_text
                                    .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
                                    .filter(|t| !t.trim().is_empty())
                                    .count();
                                ui.text(if n == 0 {
                                    "全部群启用".to_string()
                                } else {
                                    format!("{n} 个群停用")
                                })
                                .text_sm()
                                .muted();
                                if ui
                                    .button(if self.pwin_scope_open { "收起" } else { "设置" })
                                    .ghost()
                                    .clicked()
                                {
                                    self.pwin_scope_open = !self.pwin_scope_open;
                                }
                            });
                            if self.pwin_scope_open {
                                ui.text("停用的群号，逗号分隔；留空表示所有群都启用。")
                                    .text_sm()
                                    .muted();
                                ui.row().w_fill().gap(8).children(|ui| {
                                    ui.text_input(&mut self.scope_text).placeholder("例如 20002,20003");
                                    if ui.button("保存").primary().clicked() {
                                        scope_save = true;
                                    }
                                });
                            }
                            ui.separator();
                            let ptitle = if self.pwin_group == 0 {
                                "插件参数".to_string()
                            } else {
                                format!("插件参数 · 群 {}", self.pwin_group)
                            };
                            ui.text(ptitle).font_bold().text_sm();
                            // schema 驱动的通用表单：字段声明在插件里，这里只管画
                            let p = &mut self.host.plugins[i];
                            let fields = p.fields();
                            if fields.is_empty() {
                                ui.text("这个插件没有可调参数。").text_sm().muted();
                            }
                            {
                                let cfg: &mut Cfg = p.cfg_mut();
                                if form(ui, cfg, fields) {
                                    cfg_dirty = true;
                                }
                            }
                            p.extra_ui(ui);
                            // 命令级设置：逐条开关 / 冷却覆盖 / 自定义别名
                            if cmd_section(ui, &mut self.pwin_cmds) {
                                cmd_dirty = true;
                            }
                        });
                    });
                });

                ui.separator();
                // ---- 底栏：统计 + 关窗 + 右下拉伸把手 ----
                ui.row().w_fill().gap(8).children(|ui| {
                    let total = self.host.plugins.len();
                    let live = self.host.plugins.iter().filter(|p| p.enabled()).count();
                    ui.text(format!("{total} 个插件 · {live} 个启用中"))
                        .text_sm()
                        .muted();
                    ui.spacer();
                    if sel.is_some() {
                        if ui.button("导出").ghost().clicked() {
                            export = true;
                        }
                        if ui.button("导入").ghost().clicked() {
                            import = true;
                        }
                        if self.pwin_confirm_reset {
                            if ui.button("确认重置").primary().clicked() {
                                reset = true;
                                self.pwin_confirm_reset = false;
                            }
                        } else if ui.button("重置").ghost().clicked() {
                            self.pwin_confirm_reset = true;
                            self.status = "再点一次「确认重置」清空这个插件的配置".into();
                        }
                    }
                    // 右下角把手：三道斜线，鼠标悬停时底下浮一层淡蓝，22×22 都能抓
                    let (_, grip) = ui
                        .row()
                        .p(1)
                        .rounded_sm()
                        .hover(|c| c.bg(theme.accent.alpha(0.12)))
                        .children_with_response(|ui| {
                            ui.canvas(22.0, 22.0).paint(|p| {
                                let (gw, gh) = p.size();
                                let c = p.theme().muted_foreground.alpha(0.55);
                                for k in 0..3 {
                                    let o = 4.0 + k as f32 * 4.0;
                                    p.line((gw - o, gh - 3.0), (gw - 3.0, gh - o), 1.4, c);
                                }
                            });
                        });
                    if grip.hovered() {
                        ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                    }
                    if pressed && grip.hovered() {
                        if let Some(p) = ptr {
                            self.pwin_resize = Some((p, self.pwin_w));
                        }
                    }
                    if let (Some((p0, w0)), Some(p)) = (self.pwin_resize, ptr) {
                        self.pwin_w = (w0 + (p.0 - p0.0)).clamp(560.0, max_w);
                        ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                        ui.request_repaint();
                    }
                    if ui.button("关闭").clicked() {
                        close = true;
                    }
                });
            });

        // ---- 动作执行（出了闭包再动 self，避开借用冲突）----
        if shown.is_none() {
            // Esc / 点遮罩 / ✕ 都会让 dialog 关掉，这里同步我们自己的开关
            self.pwin_open = false;
            self.pwin_search.clear();
            self.pwin_confirm_reset = false;
        }
        if let Some(k) = pick {
            self.plugin_sel = Some(k);
            self.pwin_scope_open = false;
            self.pwin_confirm_reset = false;
            self.load_scope(k);
            self.pwin_open = true;
        }
        if let Some(i) = toggle {
            let on = self.host.plugins[i].enabled();
            self.host.plugins[i].set_enabled(!on);
            self.status = format!(
                "{}已{}",
                self.host.plugins[i].name(),
                if on { "停用" } else { "启用" }
            );
        }
        if scope_save {
            if let Some(i) = self.plugin_sel.filter(|i| *i < self.host.plugins.len()) {
                let groups: Vec<i64> = self
                    .scope_text
                    .split(|c: char| c == ',' || c == '，' || c.is_whitespace())
                    .filter_map(|t| t.trim().parse().ok())
                    .collect();
                let id = self.host.plugins[i].id().to_string();
                self.host.off_groups.insert(id, groups);
                self.host.mark_dirty();
                self.status = "插件作用域已保存".into();
            }
        }
        if cfg_dirty {
            self.host.mark_cfg_dirty();
            self.status = "插件参数已保存".into();
        }
        if cmd_dirty {
            if let Some(i) = sel {
                self.push_cmds(i);
                self.host.mark_cfg_dirty();
                self.status = "命令设置已保存".into();
            }
        }
        if clear_group {
            if let Some(i) = sel {
                let g = self.pwin_group;
                self.host.plugins[i].cfg_mut().clear_group(g);
                self.host.mark_cfg_dirty();
                self.pwin_cmds_for = None;
                self.status = format!("群 {g} 的覆盖已清除，改回用全局配置");
            }
        }
        if export {
            if let Some(i) = sel {
                let v = self.host.plugins[i].save();
                let text = serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                let n = text.chars().count();
                let name = self.host.plugins[i].name().to_string();
                ui.copy_text(&text);
                self.status = format!("{name}的配置已复制到剪贴板（{n} 字符）");
            }
        }
        if import {
            if let Some(i) = sel {
                let name = self.host.plugins[i].name().to_string();
                let parsed = ui
                    .paste_text()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
                match parsed {
                    Some(v) if v.is_object() => {
                        self.host.plugins[i].load(&v);
                        let fields = self.host.plugins[i].fields();
                        self.host.plugins[i].cfg_mut().ensure(fields);
                        self.host.mark_cfg_dirty();
                        self.pwin_cmds_for = None;
                        self.status = format!("已导入{name}的配置");
                    }
                    _ => self.status = "剪贴板里没有配置 JSON".into(),
                }
            }
        }
        if reset {
            if let Some(i) = sel {
                let name = self.host.plugins[i].name().to_string();
                self.host.plugins[i].reset();
                self.host.mark_cfg_dirty();
                self.pwin_cmds_for = None;
                self.status = format!("{name}已恢复默认");
            }
        }
        if close {
            self.pwin_open = false;
            self.pwin_search.clear();
            self.pwin_confirm_reset = false;
            ui.close_dialog(KEY);
        }
        // 搜索词写回
        self.pwin_search = search;
    }

    fn persona_page(&mut self, ui: &mut Ui<'_>) {
        // ---- 滚轮路由（按上一帧测量）：指针在提示词输入框上时先滚输入框，
        //      到顶 / 到底后余量继续滚动整页（滚动衔接） ----
        let raw = ui.input().scroll;
        let (inner_wheel, page_wheel) = match &self.prompt_info {
            Some(info) if info.hover => {
                let room_down = (info.max_y - info.y).max(0.0);
                let room_up = info.y.max(0.0);
                let consumed = if raw > 0.0 { raw.min(room_down) } else { raw.max(-room_up) };
                (consumed, raw - consumed)
            }
            _ => (raw, raw),
        };

        // ---- 动作收集（在滚动区外执行，避免借用冲突） ----
        let mut pick: Option<String> = None;
        let mut add_clicked = false;
        let mut del_clicked = false;
        let mut save_preset = false;
        let mut cancel_add = false;
        let mut save_config = false;
        let mut prompt_info_new: Option<ScrollInfo> = None;
        // 预设名列表（只克隆名字，避免每帧克隆整段提示词）
        let preset_names: Vec<String> = self.custom_presets.iter().map(|(n, _)| n.clone()).collect();

        let (_r, page_info) = self.persona_scroll.show_with(
            ui,
            ScrollOpts {
                wheel: Some(page_wheel),
                keys: false,
                auto: false,
                gap: 14.0,
                pad: 16.0,
                align_end: false,
                height: None,
            },
            |ui| {
                // 预装人格选择
                ui.card().w_fill().p(14).gap(10).children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::User);
                        ui.text("预装人格").font_bold();
                        ui.spacer();
                        ui.badge(format!("当前：{}", self.persona_name));
                    });
                    ui.text("点击切换预设，切换后可在下方微调；也可以把当前提示词存为新的预设。").text_sm().muted();
                    ui.row().w_fill().gap(8).children(|ui| {
                        let mut b = ui.button("大肥鱼");
                        if self.persona_name == "大肥鱼" {
                            b = b.primary();
                        }
                        if b.clicked() {
                            pick = Some("大肥鱼".into());
                        }
                        for name in &preset_names {
                            let mut b = ui.button(name.as_str());
                            if self.persona_name == *name {
                                b = b.primary();
                            }
                            if b.clicked() {
                                pick = Some(name.clone());
                            }
                        }
                        if ui.button("＋ 添加预设").clicked() {
                            add_clicked = true;
                        }
                    });
                    // 删除当前选中的自定义预设（内置的大肥鱼不可删）
                    if self.custom_presets.iter().any(|(n, _)| *n == self.persona_name)
                        && ui.button("删除该预设").clicked()
                    {
                        del_clicked = true;
                    }
                    // 添加预设：展开 / 收起过渡（高度按进度卷出，内容轻微跟进）
                    self.preset_anim.to(if self.show_add_preset { 1.0 } else { 0.0 });
                    let (e, more) = self.preset_anim.step();
                    if more {
                        ui.request_repaint();
                    }
                    if e > 0.001 {
                        ui.container(Style {
                            clip: true,
                            ..Style::column().w_fill().h(PRESET_FORM_H * e)
                        })
                        .children(|ui| {
                            ui.column()
                                .w_fill()
                                .gap(8)
                                .offset(0.0, -(1.0 - e) * 16.0)
                                .children(|ui| {
                                    ui.text("名称").text_sm().muted();
                                    ui.text_input(&mut self.new_preset_name).placeholder("预设名称");
                                    ui.text("提示词").text_sm().muted();
                                    ui.textarea(&mut self.new_preset_prompt)
                                        .multiline(6)
                                        .placeholder("这个预设的人格提示词…");
                                    ui.row().gap(8).children(|ui| {
                                        if ui.button("保存预设").primary().clicked() {
                                            save_preset = true;
                                        }
                                        if ui.button("取消").clicked() {
                                            cancel_add = true;
                                        }
                                    });
                                });
                        });
                    }
                });
                // 人格提示词编辑（切换预设时卡片轻微入场，形成切换过渡）
                self.prompt_anim.to(1.0);
                let (pe, more_prompt) = self.prompt_anim.step();
                if more_prompt {
                    ui.request_repaint();
                }
                ui.card()
                    .w_fill()
                    .p(14)
                    .gap(8)
                    .offset(0.0, (1.0 - pe) * 10.0)
                    .children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::Edit);
                        ui.text("人格提示词").font_bold();
                    });
                    ui.text("将作为系统提示词发送给大模型，决定 AI 的人设与说话方式。").text_sm().muted();
                    // 输入框独立滚动区：行数按视口宽度折算换行行数，
                    // 贴近实际内容高度，滚到底就是文本末尾，随后衔接整页滚动
                    let units_per_line = self
                        .prompt_info
                        .as_ref()
                        .map(|i| ((i.view.2 - 16.0) / 8.2).max(16.0))
                        .unwrap_or(92.0);
                    let rows = self
                        .persona_prompt
                        .split('\n')
                        .map(|l| {
                            let units: f32 = l
                                .chars()
                                .map(|c| if (c as u32) >= 0x2E80 { 2.0 } else { 1.0 })
                                .sum();
                            ((units / units_per_line).ceil() as u32).max(1)
                        })
                        .sum::<u32>()
                        .max(8)
                        + 1;
                    let (_r, info) = self.prompt_scroll.show_with(
                        ui,
                        ScrollOpts {
                            wheel: Some(inner_wheel),
                            keys: false,
                            auto: false,
                            gap: 0.0,
                            pad: 0.0,
                            align_end: false,
                            height: Some(300.0),
                        },
                        |ui| {
                            ui.textarea(&mut self.persona_prompt)
                                .multiline(rows)
                                .placeholder("在这里填写人格提示词…");
                        },
                    );
                    prompt_info_new = Some(info);
                });
                // 大模型 API 接入
                ui.card().w_fill().p(14).gap(8).children(|ui| {
                    ui.row().w_fill().gap(10).children(|ui| {
                        ui.icon(IconName::Cloud);
                        ui.text("大模型 API").font_bold();
                        ui.badge("接入入口");
                    });
                    ui.text("填入 API Key 即可接入大模型，AI 回复会使用上方的人格提示词。").text_sm().muted();
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("接口地址").text_sm().muted();
                        ui.text_input(&mut self.llm_base).placeholder("https://api.openai.com/v1");
                    });
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("API Key").text_sm().muted();
                        if ui
                            .button(if self.show_key { "隐藏 Key" } else { "显示 Key" })
                            .clicked()
                        {
                            self.show_key = !self.show_key;
                        }
                        if self.show_key {
                            ui.text_input(&mut self.llm_key).placeholder("sk-…");
                        } else {
                            ui.text(mask_key(&self.llm_key)).text_sm().muted();
                        }
                    });
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text("模型名").text_sm().muted();
                        ui.text_input(&mut self.llm_model).placeholder("gpt-4o-mini");
                    });
                    if !self.llm_state.is_empty() {
                        ui.text(format!("最近状态：{}", self.llm_state))
                            .text_sm()
                            .muted();
                    }
                    if ui.button("保存配置").primary().clicked() {
                        save_config = true;
                    }
                });
            },
        );

        // ---- 自绘滚动条指示（悬停时淡入） ----
        self.scroll_thumb(ui, &page_info, 16.0, 0);
        if let Some(info) = &prompt_info_new {
            self.scroll_thumb(ui, info, 0.0, 2);
        }

        // ---- 动作执行 ----
        if add_clicked {
            self.show_add_preset = !self.show_add_preset;
        }
        if del_clicked {
            self.custom_presets.retain(|(n, _)| *n != self.persona_name);
            self.persona_name = "大肥鱼".into();
            self.persona_prompt = PRESET_DAFEIYU.into();
            self.status = match save_settings(self) {
                Ok(()) => "预设已删除".into(),
                Err(e) => format!("保存失败: {e}"),
            };
        }
        if save_preset {
            let name = self.new_preset_name.trim().to_string();
            if !name.is_empty() {
                let prompt = self.new_preset_prompt.clone();
                self.custom_presets.push((name.clone(), prompt.clone()));
                self.persona_name = name;
                self.persona_prompt = prompt;
                self.new_preset_name.clear();
                self.new_preset_prompt.clear();
                self.show_add_preset = false;
                self.status = match save_settings(self) {
                    Ok(()) => "预设已保存并选中".into(),
                    Err(e) => format!("保存失败: {e}"),
                };
            }
        }
        if cancel_add {
            self.show_add_preset = false;
        }
        if save_config {
            self.status = match save_settings(self) {
                Ok(()) => "人格与大模型配置已保存".into(),
                Err(e) => format!("保存失败: {e}"),
            };
        }
        if let Some(name) = pick {
            self.persona_name = name.clone();
            if name == "大肥鱼" {
                self.persona_prompt = PRESET_DAFEIYU.into();
            } else if let Some((_, p)) = self.custom_presets.iter().find(|(n, _)| *n == name) {
                self.persona_prompt = p.clone();
            }
            // 提示词整体换掉：卡片重新入场，切换不至于是"啪"地一跳
            self.prompt_anim.replay();
        }
        self.prompt_info = prompt_info_new;
    }

    fn connections_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().p(16).gap(12).children(|ui| {
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.icon(IconName::Link);
                    ui.text("OneBot v11 正向 WebSocket").font_bold();
                    ui.spacer();
                    if self.cmd_tx.is_some() {
                        ui.badge("已连接").icon(IconName::Circle);
                    } else {
                        ui.badge("未连接");
                    }
                });
                ui.text(&self.ws_url).text_sm().muted();
                ui.text(format!("状态：{}", self.status)).text_sm().muted();
                ui.text(format!("回复目标：{}", self.target_label())).text_sm().muted();
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("QQ 桥接（直接挂接 QQ NT）").font_bold();
                if self.bridge_tx.is_some() {
                    ui.badge("运行中").icon(IconName::Circle);
                    ui.text(&self.qq_root).text_sm().muted();
                } else {
                    ui.badge("未启动");
                    ui.text("在「设置」里填入 QQ 安装目录并挂接").text_sm().muted();
                }
            });
            ui.card().w_fill().p(14).gap(6).children(|ui| {
                ui.icon(IconName::Server);
                ui.text("反向 WebSocket / HTTP API").font_bold();
                ui.text("尚未实现（规划中）").text_sm().muted();
            });
        });
    }

    fn settings_page(&mut self, ui: &mut Ui<'_>) {
        ui.scroll().fill().p(16).gap(14).children(|ui| {
            ui.heading("OneBot 连接");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("正向 WebSocket 地址").text_sm().muted();
                ui.text_input(&mut self.ws_url).placeholder("ws://127.0.0.1:8080");
            });
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("access_token（留空则不鉴权）").text_sm().muted();
                ui.text_input(&mut self.ws_token).placeholder("可选");
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("连接").primary().clicked() {
                    let (rx, tx) = ws::start(self.ws_url.clone(), self.ws_token.clone(), ui.waker());
                    self.rx = Some(rx);
                    self.cmd_tx = Some(tx);
                }
                if ui.button("断开").clicked() {
                    if let Some(tx) = self.cmd_tx.take() {
                        let _ = tx.send(WsCmd::Disconnect);
                    }
                    self.rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("QQ 桥接（直接挂接 QQ NT）");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("QQ 安装目录").text_sm().muted();
                ui.text_input(&mut self.qq_root).placeholder(r"C:\Program Files\Tencent\QQNT");
            });
            ui.text("启动前请先完全退出 QQ，由本程序拉起并挂接。").text_sm().muted();
            ui.row().gap(8).children(|ui| {
                if ui.button("挂接 QQ").primary().clicked() {
                    // 旧桥接先停掉：否则反复点会不断起注入器子进程
                    if let Some(old) = self.bridge_tx.take() {
                        let _ = old.send(BridgeCmd::Shutdown);
                    }
                    // 注入器资源按运行期路径找（exe 旁 native/ 等），不烧编译期源码路径
                    match util::native_paths() {
                        Ok((launch, bootstrap, payload)) => {
                            let (rx, tx) = bridge::start(
                                self.qq_root.clone(),
                                launch,
                                bootstrap,
                                payload,
                                ui.waker(),
                            );
                            self.bridge_rx = Some(rx);
                            self.bridge_tx = Some(tx);
                        }
                        Err(e) => self.status = e,
                    }
                }
                if ui.button("停止桥接").clicked() {
                    if let Some(tx) = self.bridge_tx.take() {
                        let _ = tx.send(BridgeCmd::Shutdown);
                    }
                    self.bridge_rx = None;
                    self.status = "未连接".into();
                }
            });
            ui.separator();
            ui.heading("插件权限");
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("管理员 QQ 号（逗号分隔；本机账号始终是管理员）").text_sm().muted();
                ui.text_input(&mut self.admins_text).placeholder("例如 123456789");
            });
            ui.text("只有管理员能用群管等管理命令；每群开关在「插件」页的插件设置里。")
                .text_sm()
                .muted();
            ui.separator();
            ui.heading("其他");
            ui.checkbox(&mut self.auto_scroll, "消息自动滚动到底部（吸底跟随）");
            ui.checkbox(&mut self.verbose, "记录原始收发报文（调试用）");
            ui.text("滚动操作：滚轮 / PageUp / PageDown / Home / End，或点右下角按钮回到最新。")
                .text_sm()
                .muted();
        });
    }
}

impl App for OpenQq {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        // 帧计数：自绘动效（滑入 / 淡入 / 切页过渡）的时间轴
        self.frame = self.frame.wrapping_add(1);
        self.fps.tick();
        // 自测用：OPENQQ_DEMO_CYCLE=1 时每 700ms 自动翻一页，
        // 让过渡动画连续跑，方便不用鼠标也能量帧率（自动化测帧只认这个）。
        if std::env::var_os("OPENQQ_DEMO_CYCLE").is_some() {
            let now = std::time::Instant::now();
            if self.demo_at.is_none_or(|t| now.duration_since(t).as_millis() >= 700) {
                self.demo_at = Some(now);
                self.page = self.page.next();
            }
        }
        // 每帧记住唤醒器：大模型线程拿到回复后用它触发重绘
        self.waker = Some(ui.waker());
        // 自测用：OPENQQ_DEMO_CYCLE=1 时另起线程每 16ms 唤醒一次，
        // 否则「靠帧驱动帧」会自我熄火（没有帧就没人调 ui()，切页也就停了）。
        if std::env::var_os("OPENQQ_DEMO_CYCLE").is_some() && !self.demo_started {
            self.demo_started = true;
            let w = ui.waker();
            std::thread::spawn(move || {
                for _ in 0..900 {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    w.wake();
                }
            });
        }
        if self.pending_connect {
            self.pending_connect = false;
            let (rx, tx) = ws::start(self.ws_url.clone(), self.ws_token.clone(), ui.waker());
            self.rx = Some(rx);
            self.cmd_tx = Some(tx);
        }
        self.drain();
        ui.row().fill().children(|ui| {
            // 侧边栏
            ui.column().w(200).h_fill().p(8).gap(2).children(|ui| {
                ui.sidebar_label("OpenQQ-rs");
                ui.sidebar_item(&mut self.page, Page::Messages, "消息").icon(IconName::MessageSquare);
                ui.sidebar_item(&mut self.page, Page::Events, "事件流").icon(IconName::Zap);
                ui.sidebar_item(&mut self.page, Page::Plugins, "插件").icon(IconName::Braces);
                ui.sidebar_item(&mut self.page, Page::Persona, "人格").icon(IconName::User);
                ui.sidebar_item(&mut self.page, Page::Connections, "连接").icon(IconName::Link);
                ui.sidebar_item(&mut self.page, Page::Settings, "设置").icon(IconName::Settings);
                ui.spacer();
                ui.sidebar_label(format!("状态：{}", self.status));
            });
            // 主区域
            ui.column().fill().children(|ui| {
                ui.row().w_fill().px(16).py(10).gap(10).children(|ui| {
                    let title = match self.page {
                        Page::Messages => "消息",
                        Page::Events => "事件流",
                        Page::Plugins => "插件",
                        Page::Persona => "人格",
                        Page::Connections => "连接",
                        Page::Settings => "设置",
                    };
                    ui.heading(title);
                    if self.cmd_tx.is_some() || self.bridge_tx.is_some() {
                        ui.badge("已连接").icon(IconName::Circle);
                    } else {
                        ui.badge("未连接");
                    }
                });
                ui.separator();
                // 页面切换过渡：新页面从下方 14px 上浮到位（首帧不算）
                if self.last_page != Some(self.page) {
                    self.last_page = Some(self.page);
                    self.page_born = Some(std::time::Instant::now());
                }
                let pt = self
                    .page_born
                    .map_or(1.0, |t| appear_t(t, APPEAR_SEC * 1.3));
                if pt < 1.0 {
                    ui.request_repaint();
                }
                let pdy = (1.0 - ease_out(pt)) * 14.0;
                let page = self.page;
                ui.column().fill().offset(0.0, pdy).children(|ui| {
                    match page {
                        Page::Messages => self.messages_page(ui),
                        Page::Events => self.events_page(ui),
                        Page::Plugins => self.plugins_page(ui),
                        Page::Persona => self.persona_page(ui),
                        Page::Connections => self.connections_page(ui),
                        Page::Settings => self.settings_page(ui),
                    }
                });
                ui.separator();
                // 消息输入栏（仅消息页）
                if self.page == Page::Messages {
                    // 会话选择器：点选发送目标（群名优先显示）
                    if !self.sessions.is_empty() {
                        let sessions = self.sessions.clone();
                        let eff = self.effective_target();
                        let mut pick = None;
                        ui.row().w_fill().px(16).py(6).gap(6).children(|ui| {
                            ui.text("会话：").text_sm().muted();
                            // 会话多了放不下时横向滚动：滚轮悬停即可左右翻，
                            // 最近活跃的排最左，不撑爆窗口
                            ui.scroll().flex_row().w_fill().gap(6).children(|ui| {
                                for (mt, id) in sessions {
                                    let label = self.session_label(mt, id);
                                    let mut btn = ui.button(label);
                                    if eff == Some((mt, id)) {
                                        btn = btn.primary();
                                    }
                                    if btn.clicked() {
                                        pick = Some((mt, id));
                                    }
                                }
                            });
                        });
                        if let Some(p) = pick {
                            // 切换会话：整列消息重新入场（一起从下方滑入），
                            // 而不是内容"啪"地换掉
                            if self.sel_target != Some(p) {
                                let now = std::time::Instant::now();
                                for m in &mut self.messages {
                                    m.born = now;
                                }
                                self.msg_scroll.jump_to_bottom();
                            }
                            self.sel_target = Some(p);
                        }
                    }
                    ui.row().w_fill().px(16).py(10).gap(8).children(|ui| {
                        ui.text(format!("→ {}", self.target_label())).text_sm().muted();
                        let submitted = ui
                            .text_input(&mut self.draft)
                            .placeholder("输入消息，回车发送…")
                            .submitted();
                        if ui.button("发送").primary().clicked() || submitted {
                            let text = self.draft.trim().to_string();
                            if text.is_empty() {
                                return;
                            }
                            let sent = match self.effective_target() {
                                Some((mtype, id)) => {
                                    let ok = self.enqueue_text(mtype, id, &text);
                                    // 自己发出的消息也走插件流水线（命令 / 统计等）
                                    let outs = self.host.on_message(
                                        &MsgCtx {
                                            mtype,
                                            id,
                                            uid: 0,
                                            name: "我".into(),
                                            self_id: 0,
                                            mine: true,
                                            at_me: false,
                                            ats: vec![],
                                            images: vec![],
                                            msg_id: String::new(),
                                            is_admin: true,
                                        },
                                        &text,
                                    );
                                    self.dispatch_outs(mtype, id, outs, "插件");
                                    ok
                                }
                                None => false,
                            };
                            self.push_msg(Msg {
                                from: "我".into(),
                                time: "现在".into(),
                                text: if sent {
                                    text
                                } else {
                                    format!("{text}  （未发送：尚未连接或没有会话目标）")
                                },
                                mine: true,
                                sess: self.effective_target(),
                                born: std::time::Instant::now(),
                            });
                            self.draft.clear();
                        }
                    });
                }
            });
        });
        // 插件设置弹窗：应用内模态，浮在所有页面之上
        self.plugin_settings_dialog(ui);
    }
}

/// 弹窗右栏的「命令」区：逐条开关 / 冷却覆盖 / 自定义别名。返回是否有改动。
fn cmd_section(ui: &mut Ui<'_>, cmds: &mut [CmdEdit]) -> bool {
    if cmds.is_empty() {
        return false;
    }
    let mut changed = false;
    ui.separator();
    ui.row().w_fill().children(|ui| {
        ui.text("命令").font_bold().text_sm();
        ui.spacer();
        ui.text(format!("{} 条", cmds.len())).text_sm().muted();
    });
    ui.text("关掉后这条命令不响应；冷却留空用默认值；别名用逗号分隔。")
        .text_sm()
        .muted();
    for e in cmds.iter_mut() {
        let tip = if e.default_cd == 0 {
            "秒（默认不限）".to_string()
        } else {
            format!("秒（默认 {}）", e.default_cd)
        };
        // 内置别名放进占位符：输入框空着也能看见已经认哪些叫法
        let ph = if e.aliases.is_empty() {
            "额外别名".to_string()
        } else {
            format!("内置 {}", e.aliases.join(","))
        };
        ui.column().w_fill().gap(5).children(|ui| {
            ui.row().w_fill().gap(8).children(|ui| {
                ui.text(format!("/{}", e.name)).text_sm().font_bold();
                ui.text(e.desc).text_sm().muted();
                if e.admin_only {
                    let c = ui.theme().accent.alpha(0.85);
                    ui.text("仅管理员").text_sm().text_color(c);
                }
                ui.spacer();
                if ui.switch(&mut e.on, "").changed() {
                    changed = true;
                }
            });
            ui.row().w_fill().gap(6).children(|ui| {
                ui.text("冷却").text_sm().muted();
                if ui.text_input(&mut e.cd).w(64).changed() {
                    changed = true;
                }
                ui.text(tip.as_str()).text_sm().muted();
                ui.spacer();
                ui.text("别名").text_sm().muted();
                if ui
                    .text_input(&mut e.alias)
                    .placeholder(ph.as_str())
                    .w(150)
                    .changed()
                {
                    changed = true;
                }
            });
        });
    }
    changed
}

fn main() -> Result<(), cpui::Error> {
    let mut app = OpenQq::mock();
    if let Err(e) = load_settings(&mut app) {
        app.status = e;
    }
    // 测试入口：设置 OPENQQ_WS_URL 时启动即自动连接
    if let Ok(url) = std::env::var("OPENQQ_WS_URL") {
        app.ws_url = url;
        app.ws_token = std::env::var("OPENQQ_WS_TOKEN").unwrap_or_default();
        app.pending_connect = true;
    }
    // 测试入口：OPENQQ_PAGE 指定启动页面（messages / events / plugins / …）
    match std::env::var("OPENQQ_PAGE").as_deref() {
        Ok("events") => app.page = Page::Events,
        Ok("plugins") => app.page = Page::Plugins,
        Ok("persona") => app.page = Page::Persona,
        Ok("connections") => app.page = Page::Connections,
        Ok("settings") => app.page = Page::Settings,
        _ => {}
    }
    // 测试入口：OPENQQ_DEMO_SETTINGS=1 启动即打开第一个插件的设置弹窗（截图/回归用）
    if std::env::var_os("OPENQQ_DEMO_SETTINGS").is_some() && !app.host.plugins.is_empty() {
        app.page = Page::Plugins;
        app.plugin_sel = Some(0);
        app.load_scope(0);
        app.pwin_open = true;
        // 演示用假群：真实启动时会话列表由收到的消息填充，这里补两个方便看按群配置
        if app.sessions.is_empty() {
            app.sessions = vec![("group", 20002), ("group", 20003)];
            app.names.insert(("group", 20002), "测试群".into());
            app.names.insert(("group", 20003), "开发群".into());
        }
    }
    // 窗口图标（标题栏/任务栏）：256x256 RGBA 由 tools/make-icon.ps1 从源图生成
    let icon = cpui::Bitmap::from_rgba(
        256,
        256,
        include_bytes!("../assets/icon-256.rgba").as_slice(),
    )
    .expect("icon rgba");
    let options = Options::new("OpenQQ-rs").size(960, 640).icon(icon);
    cpui::run(options, app)
}
