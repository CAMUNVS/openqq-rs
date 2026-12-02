//! 插件栏目：消息 / 事件流水线插件框架、内置插件与 JSON 配置持久化。
//!
//! 每条收到的消息和事件按顺序经过已启用的插件，插件返回的文本
//! 会作为自动回复发往对应会话。配置保存在程序目录的 plugins.json。

use cpui::Ui;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// 流经插件流水线的消息上下文。
pub struct MsgCtx {
    /// "group" 或 "private"
    pub mtype: &'static str,
    /// 群号或 QQ 号
    pub id: i64,
    /// 是否是自己发出的消息
    pub mine: bool,
}

/// 插件协议。`icon/name/version/desc/set_enabled/settings_ui` 供插件页 UI 使用
/// （当前插件页是预留宫格，尚未接入卡片，先放行告警）。
#[allow(dead_code)]
pub trait Plugin {
    fn id(&self) -> &'static str;
    /// 插件卡片上的图标（emoji）
    fn icon(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn desc(&self) -> &'static str;
    fn enabled(&self) -> bool;
    fn set_enabled(&mut self, on: bool);
    /// 消息经过插件；返回自动回复文本。
    fn on_message(&mut self, _ctx: &MsgCtx, _text: &str) -> Vec<String> {
        Vec::new()
    }
    /// 事件经过插件；返回自动回复文本（发往事件对应会话）。
    fn on_event(&mut self, _kind: &str, _detail: &str) -> Vec<String> {
        Vec::new()
    }
    /// 插件卡片里的设置面板。
    fn settings_ui(&mut self, _ui: &mut Ui<'_>) {}
    /// 配置是否改动过（宿主据此落盘，读后自动清零）。
    fn take_dirty(&mut self) -> bool {
        false
    }
    fn save(&self) -> Value;
    fn load(&mut self, v: &Value);
}

// ---------------- 内置插件 1：关键词自动回复 ----------------

pub struct KeywordReply {
    pub enabled: bool,
    /// (关键词, 回复) 规则
    pub rules: Vec<(String, String)>,
    /// 每条消息只触发第一条命中的规则
    pub reply_once: bool,
    dirty: bool,
}

impl Default for KeywordReply {
    fn default() -> Self {
        KeywordReply {
            enabled: true,
            rules: vec![],
            reply_once: true,
            dirty: false,
        }
    }
}

impl Plugin for KeywordReply {
    fn id(&self) -> &'static str {
        "keyword-reply"
    }
    fn icon(&self) -> &'static str {
        "💬"
    }
    fn name(&self) -> &'static str {
        "关键词自动回复"
    }
    fn version(&self) -> &'static str {
        "0.1"
    }
    fn desc(&self) -> &'static str {
        "收到的消息包含关键词时自动回复，规则可自定义。"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        self.dirty = true;
    }
    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<String> {
        if ctx.mine {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (kw, reply) in &self.rules {
            if !kw.is_empty() && text.contains(kw.as_str()) {
                out.push(reply.clone());
                if self.reply_once {
                    break;
                }
            }
        }
        out
    }
    fn settings_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("规则：消息包含关键词时自动回复").text_sm().muted();
        let mut remove: Option<usize> = None;
        for (i, rule) in self.rules.iter_mut().enumerate() {
            ui.row().w_fill().gap(8).children(|ui| {
                if ui.text_input(&mut rule.0).placeholder("关键词").changed() {
                    self.dirty = true;
                }
                if ui.text_input(&mut rule.1).placeholder("回复内容").changed() {
                    self.dirty = true;
                }
                if ui.button("删除").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.rules.remove(i);
            self.dirty = true;
        }
        if ui.checkbox(&mut self.reply_once, "每条消息只触发一条规则").changed() {
            self.dirty = true;
        }
        if ui.button("＋ 添加规则").clicked() {
            self.rules.push((String::new(), String::new()));
            self.dirty = true;
        }
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn save(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "reply_once": self.reply_once,
            "rules": self.rules.iter().map(|(k, r)| json!([k, r])).collect::<Vec<_>>(),
        })
    }
    fn load(&mut self, v: &Value) {
        if let Some(b) = v.get("enabled").and_then(Value::as_bool) {
            self.enabled = b;
        }
        if let Some(b) = v.get("reply_once").and_then(Value::as_bool) {
            self.reply_once = b;
        }
        if let Some(arr) = v.get("rules").and_then(Value::as_array) {
            self.rules = arr
                .iter()
                .filter_map(|pair| {
                    let a = pair.as_array()?;
                    Some((
                        a.first()?.as_str()?.to_string(),
                        a.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect();
        }
    }
}

// ---------------- 内置插件 2：入群欢迎 ----------------

pub struct Welcome {
    pub enabled: bool,
    /// 欢迎语，{user} 会替换为入群者 QQ 号
    pub text: String,
    dirty: bool,
}

impl Default for Welcome {
    fn default() -> Self {
        Welcome {
            enabled: true,
            text: "欢迎新朋友入群！🎉".into(),
            dirty: false,
        }
    }
}

impl Plugin for Welcome {
    fn id(&self) -> &'static str {
        "welcome"
    }
    fn icon(&self) -> &'static str {
        "🎉"
    }
    fn name(&self) -> &'static str {
        "入群欢迎"
    }
    fn version(&self) -> &'static str {
        "0.1"
    }
    fn desc(&self) -> &'static str {
        "群里有新成员加入时自动发送欢迎语。"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        self.dirty = true;
    }
    fn on_event(&mut self, kind: &str, detail: &str) -> Vec<String> {
        // 精确匹配 OneBot 入群事件，不用 contains —— "group_upload" 之类的
        // 名字里也含 "join"，模糊匹配会误触。
        // 目前仅 OneBot WS 通道会触发；QQ 桥接尚未映射入群事件。
        if kind == "notice.group_increase" || kind == "group_increase" {
            let who = serde_json::from_str::<Value>(detail)
                .ok()
                .and_then(|v| v.pointer("/user_id").and_then(Value::as_i64))
                .map(|u| u.to_string())
                .unwrap_or_else(|| "新朋友".into());
            vec![self.text.replace("{user}", &who)]
        } else {
            Vec::new()
        }
    }
    fn settings_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("欢迎语").text_sm().muted();
        if ui.text_input(&mut self.text).placeholder("欢迎新朋友入群！").changed() {
            self.dirty = true;
        }
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn save(&self) -> Value {
        json!({ "enabled": self.enabled, "text": self.text })
    }
    fn load(&mut self, v: &Value) {
        if let Some(b) = v.get("enabled").and_then(Value::as_bool) {
            self.enabled = b;
        }
        if let Some(s) = v.get("text").and_then(Value::as_str) {
            self.text = s.to_string();
        }
    }
}

// ---------------- 内置插件 3：消息统计 ----------------

pub struct Stats {
    pub enabled: bool,
    pub recv: u32,
    pub sent: u32,
    /// 群号 → 收到的消息数
    pub groups: BTreeMap<i64, u32>,
    dirty: bool,
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            enabled: true,
            recv: 0,
            sent: 0,
            groups: BTreeMap::new(),
            dirty: false,
        }
    }
}

impl Plugin for Stats {
    fn id(&self) -> &'static str {
        "stats"
    }
    fn icon(&self) -> &'static str {
        "📊"
    }
    fn name(&self) -> &'static str {
        "消息统计"
    }
    fn version(&self) -> &'static str {
        "0.1"
    }
    fn desc(&self) -> &'static str {
        "统计收到 / 发出的消息数与最活跃的群。"
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        self.dirty = true;
    }
    fn on_message(&mut self, ctx: &MsgCtx, _text: &str) -> Vec<String> {
        if ctx.mine {
            self.sent += 1;
        } else {
            self.recv += 1;
            if ctx.mtype == "group" {
                *self.groups.entry(ctx.id).or_default() += 1;
            }
        }
        self.dirty = true;
        Vec::new()
    }
    fn settings_ui(&mut self, ui: &mut Ui<'_>) {
        ui.text(format!("累计收到 {} 条，发出 {} 条", self.recv, self.sent))
            .text_sm()
            .muted();
        let top = self
            .groups
            .iter()
            .max_by_key(|(_, n)| **n)
            .map(|(gid, n)| format!("最活跃的群：{gid}（{n} 条）"))
            .unwrap_or_else(|| "暂无群消息".into());
        ui.text(top).text_sm().muted();
    }
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }
    fn save(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "recv": self.recv,
            "sent": self.sent,
            "groups": self.groups.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        })
    }
    fn load(&mut self, v: &Value) {
        if let Some(b) = v.get("enabled").and_then(Value::as_bool) {
            self.enabled = b;
        }
        if let Some(n) = v.get("recv").and_then(Value::as_u64) {
            self.recv = n as u32;
        }
        if let Some(n) = v.get("sent").and_then(Value::as_u64) {
            self.sent = n as u32;
        }
        if let Some(arr) = v.get("groups").and_then(Value::as_array) {
            self.groups = arr
                .iter()
                .filter_map(|pair| {
                    let a = pair.as_array()?;
                    Some((a.first()?.as_i64()?, a.get(1)?.as_u64()? as u32))
                })
                .collect();
        }
    }
}

// ---------------- 插件宿主 ----------------

pub struct PluginHost {
    pub plugins: Vec<Box<dyn Plugin>>,
    path: PathBuf,
    /// 配置解析失败的原因，主界面第一帧展示到状态栏后清空
    pub load_error: Option<String>,
}

impl Default for PluginHost {
    fn default() -> Self {
        PluginHost::new()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        // 配置放程序目录（exe 旁），不写死编译期源码路径
        let path = crate::util::app_dir().join("plugins.json");
        let mut host = PluginHost {
            plugins: vec![
                Box::new(KeywordReply::default()),
                Box::new(Welcome::default()),
                Box::new(Stats::default()),
            ],
            path,
            load_error: None,
        };
        host.load();
        host
    }

    pub fn load(&mut self) {
        let Ok(raw) = std::fs::read_to_string(&self.path) else {
            return; // 首次运行没有配置文件，正常
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(v) => {
                for p in &mut self.plugins {
                    if let Some(cfg) = v.get("plugins").and_then(|all| all.get(p.id())) {
                        p.load(cfg);
                    }
                }
            }
            // 解析失败不能装作无事发生：用默认值跑但要让状态栏说话
            Err(e) => {
                self.load_error = Some(format!("plugins.json 解析失败（已用默认配置）：{e}"));
            }
        }
    }

    pub fn save(&self) {
        let mut all = Map::new();
        for p in &self.plugins {
            all.insert(p.id().to_string(), p.save());
        }
        let v = json!({ "plugins": Value::Object(all) });
        let pretty = serde_json::to_string_pretty(&v).unwrap_or_default();
        // 后台原子写盘：写 tmp 再 rename，快速连存不会写出半截 JSON
        crate::util::write_file_async(self.path.clone(), pretty);
    }

    /// 有插件配置改动时落盘。
    pub fn save_if_dirty(&mut self) {
        let mut dirty = false;
        for p in &mut self.plugins {
            dirty |= p.take_dirty();
        }
        if dirty {
            self.save();
        }
    }

    /// 启用中的插件数（插件页 UI 接入后显示，先放行告警）
    #[allow(dead_code)]
    pub fn enabled_count(&self) -> usize {
        self.plugins.iter().filter(|p| p.enabled()).count()
    }

    /// 消息流水线，返回自动回复。
    pub fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for p in &mut self.plugins {
            if p.enabled() {
                out.extend(p.on_message(ctx, text));
            }
        }
        out
    }

    /// 事件流水线，返回自动回复。
    pub fn on_event(&mut self, kind: &str, detail: &str) -> Vec<String> {
        let mut out = Vec::new();
        for p in &mut self.plugins {
            if p.enabled() {
                out.extend(p.on_event(kind, detail));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_精确匹配入群事件并替换用户名() {
        let mut w = Welcome {
            enabled: true,
            text: "欢迎 {user} 加入！".into(),
            dirty: false,
        };
        assert_eq!(
            w.on_event("notice.group_increase", r#"{"user_id":12345}"#),
            vec!["欢迎 12345 加入！".to_string()]
        );
        // 旧版 contains("join") 会误触 group_upload 之类的名字，现在必须不触发
        assert!(w.on_event("notice.group_upload", "{}").is_empty());
        assert!(w.on_event("message.join", "{}").is_empty());
        // 事件缺 user_id 时用兜底称呼
        assert_eq!(
            w.on_event("group_increase", "{}"),
            vec!["欢迎 新朋友 加入！".to_string()]
        );
    }
}
