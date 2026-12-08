//! 官方机器人告警插件：把“主机器人异常”翻译成 QQ 官方 bot 的群消息。
//!
//! 监控线程独立于 UI 帧；即使设置页没开，只要插件启用就会跑。官方 bot 的
//! Gateway 与 RustQQ 主链路完全分开，避免主链路掉线时把告警也一起带走。

use super::config::{Cfg, Field, boolean, int, secret, slider, text};
use super::official_bot::{self, AlertConfig, Runtime, Shared};
use super::{Out, Plugin};
use cpui::Ui;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const ID: &str = "qq-official-alert";

const FIELDS: &[Field] = &[
    text(
        "app_id",
        "AppID",
        "QQ 开放平台 → 开发设置里的机器人 AppID",
        "",
    ),
    secret(
        "client_secret",
        "ClientSecret",
        "只在本机保存（DPAPI 加密）；不要发到群里或截图里",
    ),
    text(
        "group_openid",
        "告警群 openid",
        "不是群号；点下方「填入最近群」",
        "",
    ),
    slider(
        "offline_after",
        "离线多久后告警",
        "链路异常持续超过该时长才发",
        60,
        5,
        600,
        5,
        "秒",
    ),
    slider(
        "startup_grace",
        "启动宽限",
        "刚启动时不误报",
        180,
        10,
        900,
        10,
        "秒",
    ),
    slider(
        "main_stall",
        "主循环卡死阈值",
        "主界面多久没刷新算卡死",
        45,
        5,
        300,
        5,
        "秒",
    ),
    slider(
        "repeat_min",
        "重复告警间隔",
        "0 = 同一次故障只告警一次",
        0,
        0,
        180,
        5,
        "分钟",
    ),
    boolean(
        "recover_notice",
        "恢复时也发一条",
        "会再消耗一条主动额度；默认关闭，省额度",
        false,
    ),
    int(
        "monthly_limit",
        "每月主动消息上限",
        "官方群主动消息每群每月最多 4 条；被动回复不占这个额度",
        4,
        0,
        4,
        "条",
    ),
    text(
        "test_text",
        "测试消息文本",
        "点「发送测试」时用；留空使用默认文本",
        "【RustQQ】官方机器人告警测试",
    ),
];

pub struct OfficialAlert {
    cfg: Cfg,
    enabled: bool,
    shared: Arc<Shared>,
    runtime: Option<Runtime>,
    note: String,
    dirty: bool,
    saved_quota: Mutex<(String, u32)>,
    saved_groups: Mutex<Vec<String>>,
}

impl Default for OfficialAlert {
    fn default() -> Self {
        Self {
            cfg: Cfg::default(),
            enabled: false,
            shared: Shared::new(),
            runtime: None,
            note: String::new(),
            dirty: false,
            saved_quota: Mutex::new((official_bot::china_month(), 0)),
            saved_groups: Mutex::new(Vec::new()),
        }
    }
}

impl OfficialAlert {
    fn sync(&self) {
        // 官方告警是进程级全局配置；但设置页可能正停在某个群视角，
        // 这里只临时切到全局读值，读完恢复，别把 UI 的群视角带跑。
        let group_view = self.cfg.group();
        self.cfg.set_group(0);
        let c = AlertConfig {
            enabled: self.enabled,
            app_id: self.cfg.s("app_id").trim().to_string(),
            secret: self.cfg.s("client_secret").trim().to_string(),
            group_openid: self.cfg.s("group_openid").trim().to_string(),
            offline_after: self.cfg.i("offline_after").max(5) as u64,
            startup_grace: self.cfg.i("startup_grace").max(10) as u64,
            main_stall: self.cfg.i("main_stall").max(5) as u64,
            repeat_min: self.cfg.i("repeat_min").max(0) as u64,
            recover_notice: self.cfg.b("recover_notice"),
            monthly_limit: self.cfg.i("monthly_limit").clamp(0, 4) as u32,
            test_text: self.cfg.s("test_text").to_string(),
        };
        self.cfg.set_group(group_view);
        self.shared.set_cfg(c);
    }

    fn ready(&self) -> bool {
        !self.cfg.s("app_id").trim().is_empty()
            && !self.cfg.s("client_secret").trim().is_empty()
            && !self.cfg.s("group_openid").trim().is_empty()
    }

    /// 只要凭证够，官方 Gateway 就先连上；群 openid 只影响发送，不影响收群事件。
    fn has_credentials(&self) -> bool {
        !self.cfg.s("app_id").trim().is_empty() && !self.cfg.s("client_secret").trim().is_empty()
    }

    fn ensure_started(&mut self) {
        self.sync();
        if !self.enabled {
            self.runtime = None;
            return;
        }
        if self.runtime.is_none() {
            match official_bot::start(self.shared.clone()) {
                Ok(rt) => self.runtime = Some(rt),
                Err(e) => {
                    self.runtime = None;
                    self.note = format!("官方监控线程启动失败：{e}");
                    crate::logs::log(format!("[官方告警] {e}"));
                }
            }
        }
    }

    fn refresh_note(&mut self) {
        // 停用 / 缺凭证时不能再用 shared.ui.note 覆盖，否则会显示上一次运行留下的
        // “监控中”或“Gateway 断开”，看起来像插件还在工作。
        if !self.enabled {
            self.note = "已停用".into();
            return;
        }
        if !self.has_credentials() {
            self.note = "还差 AppID / ClientSecret".into();
            return;
        }
        let ui = self.shared.ui();
        if self.cfg.s("group_openid").trim().is_empty() {
            self.note = if ui.gateway_online {
                "官方通道在线；还差 group_openid：群里 @ 一次机器人，收到事件后会自动填入".into()
            } else {
                "官方通道重连中；群里 @ 一次机器人可自动填入 group_openid".into()
            };
        } else if ui.gateway_online {
            self.note = "官方通道在线，监控中".into();
        } else {
            self.note = "官方通道重连中".into();
        }
        if !ui.note.is_empty() {
            self.note = ui.note;
        }
    }
}

impl Plugin for OfficialAlert {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "官方机器人告警"
    }

    fn version(&self) -> &'static str {
        env!("RUSTQQ_VERSION_STR")
    }

    fn desc(&self) -> &'static str {
        "主机器人掉线或主循环卡死时，用 QQ 官方机器人往群里发告警；被动回复优先，省主动额度。"
    }

    fn mark(&self) -> &'static str {
        "警"
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if on {
            self.ensure_started();
        } else {
            self.runtime = None;
            self.sync();
        }
    }

    fn on_heartbeat(&mut self) {
        self.ensure_started();
        if let Some(group) = self.shared.take_pending_group() {
            if self.cfg.s("group_openid").trim().is_empty() {
                self.cfg.set("group_openid", json!(group));
                self.sync();
                self.dirty = true;
                crate::logs::log(format!("[官方告警] 已自动填入群 openid：{group}"));
            }
        }
        self.refresh_note();
    }

    fn on_event(&mut self, kind: &str, detail: &str) -> Vec<Out> {
        // 只用于设置页提示，不把官方 bot 事件混进主链路。
        if kind.contains("official") {
            self.note = detail.to_string();
        }
        vec![]
    }

    fn fields(&self) -> &'static [Field] {
        FIELDS
    }

    fn cfg(&self) -> &Cfg {
        &self.cfg
    }

    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }

    fn extra_ui(&mut self, ui: &mut Ui<'_>) {
        self.ensure_started();
        self.refresh_note();
        let ui_state = self.shared.ui();

        ui.text("监控放在 RustQQ 进程内：主链路一异常，插件线程会直接调用官方 bot 发群消息。")
            .text_sm()
            .muted();
        ui.text("边界：RustQQ 自身崩溃 / 被强杀 / 整机断网或断电时，进程内监控也发不出消息。")
            .text_sm()
            .muted();
        ui.text("发群前先确认：群主已在群设置打开「机器人主动在群聊内发言」；否则告警时没有被动窗口，消息发不出去。")
            .text_sm()
            .muted();

        ui.text(format!(
            "官方通道：{}　本月主动消息：{}/{}　被动窗口：{}",
            if ui_state.gateway_online {
                "在线"
            } else {
                "离线"
            },
            ui_state.quota_used,
            ui_state.quota_limit,
            ui_state
                .passive_left
                .map(|s| format!("{} 秒内可用", s))
                .unwrap_or_else(|| "无（等群里有人说话）".into())
        ))
        .text_sm();

        if !self.note.is_empty() {
            ui.text(self.note.clone()).text_sm().muted();
        }

        let groups = self.shared.recent_groups();
        ui.row().w_fill().gap(8).children(|ui| {
            if ui.button("发送测试").primary().clicked() {
                if !self.enabled {
                    self.note = "插件已停用；先打开右上角「启用这个插件」再测试".into();
                } else if !self.ready() {
                    self.note = "先把 AppID / ClientSecret / group_openid 填全".into();
                } else {
                    official_bot::spawn_test(self.shared.clone());
                    self.note = "测试消息已排队…".into();
                }
            }
            if ui.button("清空被动窗口").ghost().clicked() {
                self.shared.clear_passive();
                self.note = "已清空被动回复上下文".into();
            }
            if ui.button("填入最近群").ghost().clicked() {
                if let Some(g) = groups.first() {
                    self.cfg.set("group_openid", json!(g));
                    self.dirty = true;
                    self.sync();
                    self.note = format!("已填入群 openid：{g}");
                } else {
                    self.note =
                        "还没收到群事件：先把机器人拉进群，在群里 @它 发一句话，再回来点这里"
                            .into();
                }
            }
        });

        if groups.is_empty() {
            ui.text("官方没有“列出我加入了哪些群”的接口，group_openid 只能从群事件里拿。")
                .text_sm()
                .muted();
            ui.text("步骤：群主把机器人拉进群 → 在群里 @机器人 发任意一句话 → 收到事件后会自动填入；也可以点「填入最近群」手动选。")
                .text_sm()
                .muted();
        } else {
            let preview = groups
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            let suffix = if groups.len() > 4 {
                format!(" …共 {} 个", groups.len())
            } else {
                String::new()
            };
            ui.text(format!(
                "最近从 Gateway 看到的群 openid（最后 @ 的排最前）：{preview}{suffix}"
            ))
            .text_sm()
            .muted();
        }
        ui.text("group_openid 不是群号；官方 bot 必须先被拉进告警群，并让群主打开「机器人主动在群聊内发言」。")
            .text_sm()
            .muted();
        ui.text("有群消息后 5 分钟内优先走被动回复（不占每月 4 条主动额度）；没有被动窗口才用主动消息。")
            .text_sm()
            .muted();
    }

    fn take_dirty(&mut self) -> bool {
        let (month, sent) = self.shared.quota();
        let changed = self
            .saved_quota
            .lock()
            .map(|s| s.0 != month || s.1 != sent)
            .unwrap_or(false);
        let groups = self.shared.recent_groups();
        let groups_changed = self
            .saved_groups
            .lock()
            .map(|s| *s != groups)
            .unwrap_or(false);
        std::mem::take(&mut self.dirty) || changed || groups_changed
    }

    fn save(&self) -> Value {
        let (month, sent) = self.shared.quota();
        let ui = self.shared.ui();
        let groups = self.shared.recent_groups();
        let mut v = json!({
            "quota_month": month,
            "quota_active": sent,
            "last_alert": ui.last_alert,
            "last_sent": ui.last_sent,
            "recent_groups": groups.clone(),
        });
        self.cfg.merge_into(&mut v);
        if let Some(obj) = v.as_object_mut() {
            // 明文 secret 永不落盘；旧版本留下的 client_secret_dpapi 也先移除再重写。
            obj.remove("client_secret");
            obj.remove("client_secret_dpapi");
            obj.remove("secret_error");
            let secret = self.cfg.s("client_secret").trim();
            if !secret.is_empty() {
                match dpapi_protect(secret) {
                    Ok(enc) => {
                        obj.insert("client_secret_dpapi".into(), json!(enc));
                    }
                    Err(e) => {
                        obj.insert("secret_error".into(), json!(format!("密钥加密失败：{e}")));
                    }
                }
            }
        }
        if let Ok(mut s) = self.saved_quota.lock() {
            *s = (month, sent);
        }
        if let Ok(mut s) = self.saved_groups.lock() {
            s.clone_from(&groups);
        }
        v
    }

    fn load(&mut self, v: &Value) {
        self.cfg.absorb(v);
        // 旧版本可能把明文 secret 留在文件里：读进来后由 save() 改成 DPAPI 密文。
        if self.cfg.s("client_secret").is_empty() {
            if let Some(enc) = v.get("client_secret_dpapi").and_then(Value::as_str) {
                match dpapi_unprotect(enc) {
                    Ok(secret) => self.cfg.set("client_secret", json!(secret)),
                    Err(e) => self.note = format!("ClientSecret 解密失败：{e}"),
                }
            }
        }
        self.cfg.remove("client_secret_dpapi");
        for k in [
            "quota_month",
            "quota_active",
            "last_alert",
            "last_sent",
            "recent_groups",
        ] {
            self.cfg.remove(k);
        }
        let recent: Vec<String> = v
            .get("recent_groups")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        self.shared.restore_groups(&recent);
        if let Ok(mut s) = self.saved_groups.lock() {
            s.clone_from(&recent);
        }
        let month = v
            .get("quota_month")
            .and_then(Value::as_str)
            .unwrap_or_else(|| "")
            .to_string();
        let sent = v
            .get("quota_active")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as u32;
        if !month.is_empty() {
            self.shared.set_quota(month, sent);
        }
        if let Ok(mut s) = self.saved_quota.lock() {
            *s = self.shared.quota();
        }
        if let Some(t) = v.get("last_alert").and_then(Value::as_str) {
            if let Ok(mut u) = self.shared.ui.write() {
                u.last_alert = t.to_string();
            }
        }
        if let Some(t) = v.get("last_sent").and_then(Value::as_str) {
            if let Ok(mut u) = self.shared.ui.write() {
                u.last_sent = t.to_string();
            }
        }
    }

    fn reset(&mut self) {
        let fields = self.fields();
        self.cfg.reset(fields);
        self.shared.clear_passive();
        self.dirty = true;
    }

    fn status_text(&self) -> String {
        if !self.enabled {
            return "已停用".into();
        }
        if !self.has_credentials() {
            return "待配置".into();
        }
        if self.cfg.s("group_openid").trim().is_empty() {
            return if self.shared.ui().gateway_online {
                "待填群 openid · 通道在线".into()
            } else {
                "待填群 openid".into()
            };
        }
        if self.shared.ui().gateway_online {
            "监控中 · 官方通道在线".into()
        } else {
            "监控中 · 官方通道重连中".into()
        }
    }
}

// ---------------- Windows DPAPI ----------------

#[cfg(windows)]
fn dpapi_protect(text: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    if text.is_empty() {
        return Ok(String::new());
    }
    let mut data = text.as_bytes().to_vec();
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
    let hex = hex_encode(bytes);
    unsafe {
        LocalFree(out.pbData as *mut core::ffi::c_void);
    }
    Ok(hex)
}

#[cfg(not(windows))]
fn dpapi_protect(_text: &str) -> Result<String, String> {
    Err("当前平台没有 DPAPI".into())
}

#[cfg(windows)]
fn dpapi_unprotect(hex: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let mut data = hex_decode(hex)?;
    if data.is_empty() {
        return Ok(String::new());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
    let text = String::from_utf8(bytes.to_vec()).map_err(|e| format!("密文不是 UTF-8：{e}"));
    unsafe {
        LocalFree(out.pbData as *mut core::ffi::c_void);
    }
    text
}

#[cfg(not(windows))]
fn dpapi_unprotect(_hex: &str) -> Result<String, String> {
    Err("当前平台没有 DPAPI".into())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("密文长度不是偶数".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = hex_nibble(b[i]).ok_or_else(|| "密文含非十六进制字符".to_string())?;
        let lo = hex_nibble(b[i + 1]).ok_or_else(|| "密文含非十六进制字符".to_string())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 十六进制往返() {
        let raw = b"\x00\x01\xfe\xffhello";
        assert_eq!(hex_decode(&hex_encode(raw)).unwrap(), raw);
    }

    #[test]
    fn 默认字段齐全() {
        let names: Vec<&str> = FIELDS.iter().map(|f| f.key).collect();
        assert!(names.contains(&"app_id"));
        assert!(names.contains(&"client_secret"));
        assert!(names.contains(&"group_openid"));
        assert!(names.contains(&"monthly_limit"));
    }

    #[test]
    fn 密钥落盘不出现明文且能解回() {
        let mut p = OfficialAlert::default();
        p.cfg_mut().set("app_id", json!("10001"));
        p.cfg_mut().set("client_secret", json!("very-secret-value"));
        p.cfg_mut().set("group_openid", json!("GROUP_OPENID"));
        let v = p.save();
        let s = v.to_string();
        assert!(!s.contains("very-secret-value"));
        assert!(
            v.get("client_secret_dpapi")
                .and_then(Value::as_str)
                .is_some()
        );

        let mut q = OfficialAlert::default();
        q.load(&v);
        q.cfg_mut().set_group(0);
        assert_eq!(q.cfg().s("client_secret"), "very-secret-value");
        assert!(q.ready());
    }

    #[test]
    fn 最近群能落盘并恢复() {
        let p = OfficialAlert::default();
        p.shared
            .restore_groups(&["GROUP_A".to_string(), "GROUP_B".to_string()]);
        let v = p.save();
        assert_eq!(v["recent_groups"], json!(["GROUP_A", "GROUP_B"]));

        let mut q = OfficialAlert::default();
        q.load(&v);
        assert_eq!(q.shared.recent_groups(), vec!["GROUP_A", "GROUP_B"]);
    }
}
