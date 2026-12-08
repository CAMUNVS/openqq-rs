//! OneBot action 层：参数校验 → 统一请求形状 → 交给宿主真发。
//!
//! 宿主（UI 线程）每帧从 outbox 取请求，走 transport 下发，回包从 oneshot
//! 交回；`data.message_id` 会换成本进程的整数 id，和事件里的 id 对齐。
//! 没挂 outbox（纯测试 / 未启动 UI）时退化为 dry-run，方便契约测试。

use super::State;
use crate::logs;
use crate::message::{
    cq,
    segment::{self, Segment},
};
use serde_json::{Value, json};

/// 业务错误：retcode + 人话。OneBot 里 1400 是参数错，1404 是能力不存在。
#[derive(Debug)]
pub struct ActionError {
    pub code: i64,
    pub message: String,
}

impl ActionError {
    fn bad(message: impl Into<String>) -> Self {
        Self {
            code: 1400,
            message: message.into(),
        }
    }
}

/// 一条待发送消息的规范化结果。
#[derive(Debug)]
pub struct SendPlan {
    /// 透传给通道的 action 名（send_msg / send_private_msg / send_group_msg）
    pub action: &'static str,
    pub mtype: &'static str,
    pub target: i64,
    pub segments: Vec<Segment>,
    /// 给通道的 params（message 用消息段数组，图片等描述符后面再加）
    pub params: Value,
}

/// action 总入口：发送类要先校验消息段，其余是透传动作（查询 / 群管理）。
pub async fn dispatch(st: &State, action: &str, params: &Value) -> Value {
    match action {
        "get_login_info" => ok(json!({
            "user_id": st.account_id(),
            "nickname": st.nickname(),
        })),
        "get_status" => ok(st.status_data()),
        "get_version_info" | "get_version" => ok(json!({
            "app_name": "rustqq",
            "app_version": env!("CARGO_PKG_VERSION"),
            "protocol_version": super::PROTOCOL_VERSION,
        })),
        "send_msg" | "send_private_msg" | "send_group_msg" => send(st, action, params).await,
        "delete_msg" => delete_msg(st, params).await,
        "get_group_list" => call(st, "get_group_list", json!({})).await,
        "get_friend_list" => {
            let mut resp = call(st, "get_friend_list", json!({})).await;
            // 原生好友回包有时把本号也带进来；OneBot 好友列表不应包含自己。
            let self_id = st.account_id();
            if self_id > 0 {
                if let Some(list) = resp.get_mut("data").and_then(Value::as_array_mut) {
                    list.retain(|v| {
                        v.get("user_id").and_then(loose_i64) != Some(self_id)
                    });
                }
            }
            resp
        }
        "get_group_member_list" => match want_id(params, "group_id") {
            Ok(gid) => call(st, "get_group_member_list", json!({ "group_id": gid })).await,
            Err(e) => fail(e.code, e.message),
        },
        "get_group_info" => match want_id(params, "group_id") {
            Ok(gid) => {
                call(
                    st,
                    "get_group_info",
                    json!({
                        "group_id": gid,
                        "no_cache": params.get("no_cache").map(truthy).unwrap_or(false),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "get_stranger_info" => match want_id(params, "user_id") {
            Ok(uid) => {
                call(
                    st,
                    "get_stranger_info",
                    json!({
                        "user_id": uid,
                        "no_cache": params.get("no_cache").map(truthy).unwrap_or(false),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "get_msg" => match params.get("message_id").and_then(loose_i64) {
            Some(id) => {
                let Some(raw) = st.resolve_msg_id(id) else {
                    return fail(1404, format!("未知 message_id：{id}"));
                };
                let Some((mtype, peer)) = st.msg_ref(id) else {
                    return fail(1404, "这条消息没有会话上下文，不能回查");
                };
                let peer_uid = st.peer_uid(id).unwrap_or_else(|| peer.to_string());
                call(
                    st,
                    "get_msg",
                    json!({
                        "openqq_ref": {
                            "chatType": if mtype == "group" { 2 } else { 1 },
                            "peerUid": peer_uid,
                            "msgId": raw,
                        },
                    }),
                )
                .await
            }
            None => fail(1400, "get_msg 缺 message_id"),
        },
        "get_forward_msg" => match forward_ref(st, params) {
            Ok(reference) => call(st, "get_forward_msg", json!({ "openqq_ref": reference })).await,
            Err(e) => fail(e.code, e.message),
        },
        "get_image" => {
            let file = params
                .get("file")
                .or_else(|| params.get("file_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match file {
                Some(f) => call(st, "get_image", json!({ "file": f })).await,
                None => fail(1400, "get_image 需要 file 或 file_id"),
            }
        }
        // 图片桥接已能自己探描述符；语音段还需要单独的媒体描述，先如实回 no。
        "can_send_image" => ok(json!({ "yes": true })),
        "can_send_record" => ok(json!({ "yes": false })),
        "set_input_status" => match (want_id(params, "user_id"), params.get("event_type").and_then(loose_i64)) {
            (Ok(uid), Some(t)) if (0..=0x7fffffff).contains(&t) => {
                call(st, "set_input_status", json!({ "user_id": uid, "event_type": t })).await
            }
            (Err(e), _) => fail(e.code, e.message),
            _ => fail(1400, "set_input_status 需要非负 int32 的 event_type"),
        },
        "get_group_member_info" => {
            match (want_id(params, "group_id"), want_id(params, "user_id")) {
                (Ok(gid), Ok(uid)) => {
                    call(
                        st,
                        "get_group_member_info",
                        json!({
                            "group_id": gid,
                            "user_id": uid,
                            "no_cache": params.get("no_cache").and_then(Value::as_bool).unwrap_or(false),
                        }),
                    )
                    .await
                }
                (Err(e), _) | (_, Err(e)) => fail(e.code, e.message),
            }
        }
        "set_group_ban" => match (want_id(params, "group_id"), want_id(params, "user_id")) {
            (Ok(gid), Ok(uid)) => {
                let duration = params.get("duration").and_then(loose_i64).unwrap_or(1800);
                if duration < 0 {
                    return fail(1400, "duration 不能是负数（0 = 解禁）");
                }
                call(
                    st,
                    "set_group_ban",
                    json!({ "group_id": gid, "user_id": uid, "duration": duration }),
                )
                .await
            }
            (Err(e), _) | (_, Err(e)) => fail(e.code, e.message),
        },
        "set_group_whole_ban" => match want_id(params, "group_id") {
            Ok(gid) => {
                call(
                    st,
                    "set_group_whole_ban",
                    json!({
                        "group_id": gid,
                        "enable": params.get("enable").map(truthy).unwrap_or(true),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "set_group_kick" => match (want_id(params, "group_id"), want_id(params, "user_id")) {
            (Ok(gid), Ok(uid)) => {
                call(
                    st,
                    "set_group_kick",
                    json!({
                        "group_id": gid,
                        "user_id": uid,
                        "reject_add_request": params.get("reject_add_request").map(truthy).unwrap_or(false),
                    }),
                )
                .await
            }
            (Err(e), _) | (_, Err(e)) => fail(e.code, e.message),
        },
        "set_group_leave" => match want_id(params, "group_id") {
            Ok(gid) => {
                call(
                    st,
                    "set_group_leave",
                    json!({
                        "group_id": gid,
                        "is_dismiss": params.get("is_dismiss").map(truthy).unwrap_or(false),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "set_group_name" => match (want_id(params, "group_id"), want_text(params, "group_name", false)) {
            (Ok(gid), Ok(name)) => {
                call(st, "set_group_name", json!({ "group_id": gid, "group_name": name })).await
            }
            (Err(e), _) | (_, Err(e)) => fail(e.code, e.message),
        },
        "set_group_card" => {
            match (want_id(params, "group_id"), want_id(params, "user_id"), want_text(params, "card", true)) {
                (Ok(gid), Ok(uid), Ok(card)) => {
                    call(
                        st,
                        "set_group_card",
                        json!({ "group_id": gid, "user_id": uid, "card": card }),
                    )
                    .await
                }
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => fail(e.code, e.message),
            }
        }
        "set_group_admin" => match (want_id(params, "group_id"), want_id(params, "user_id")) {
            (Ok(gid), Ok(uid)) => {
                call(
                    st,
                    "set_group_admin",
                    json!({
                        "group_id": gid,
                        "user_id": uid,
                        "enable": params.get("enable").map(truthy).unwrap_or(true),
                    }),
                )
                .await
            }
            (Err(e), _) | (_, Err(e)) => fail(e.code, e.message),
        },
        "set_group_add_request" => match want_text(params, "flag", false) {
            Ok(flag) => {
                call(
                    st,
                    "set_group_add_request",
                    json!({
                        "flag": flag,
                        "approve": params.get("approve").map(truthy).unwrap_or(true),
                        "reason": params.get("reason").and_then(Value::as_str).unwrap_or(""),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "set_friend_add_request" => match want_text(params, "flag", false) {
            Ok(flag) => {
                call(
                    st,
                    "set_friend_add_request",
                    json!({
                        "flag": flag,
                        "approve": params.get("approve").map(truthy).unwrap_or(true),
                        "remark": params.get("remark").and_then(Value::as_str).unwrap_or(""),
                    }),
                )
                .await
            }
            Err(e) => fail(e.code, e.message),
        },
        "send_like" => match want_id(params, "user_id") {
            Ok(uid) => {
                let times = params.get("times").and_then(loose_i64).unwrap_or(1);
                if !(1..=20).contains(&times) {
                    return fail(1400, "times 必须在 1..20");
                }
                call(st, "send_like", json!({ "user_id": uid, "times": times })).await
            }
            Err(e) => fail(e.code, e.message),
        },
        "set_msg_emoji_like" => emoji_like(st, params).await,
        other => fail(1404, format!("不支持的 action：{other}")),
    }
}

/// 发送类：校验 → 真发，成功时把 QQ 原始 id 映射成本进程整数 id，
/// 并记住会话上下文（撤回时桥接要 chatType / peerUid）。
async fn send(st: &State, action: &str, params: &Value) -> Value {
    let mut plan = match plan_send(action, params) {
        Ok(p) => p,
        Err(e) => return fail(e.code, e.message),
    };

    let Some(outbox) = st.outbox() else {
        return dry_run(st, &plan);
    };

    // QQ 桥接的 image 段必须先变成 openqq_media 描述符（hook 侧要按它上传）；
    // reply 段要把本进程整数 id 还原成 QQ 原始 id + 会话上下文。
    // WS 通道由 Node 侧自己处理，不在这里做文件 IO。
    if st.chan() == crate::transport::Chan::QqBridge {
        if let Err(e) = attach_image_media(&mut plan).and_then(|_| attach_reply_refs(st, &mut plan))
        {
            return fail(e.code, e.message);
        }
    }

    let out = normalize(
        st,
        roundtrip(outbox, plan.action, plan.params.clone(), 8).await,
    );
    let mut sent_id = None;
    let peer_uid = out
        .pointer("/data/message/peerUid")
        .and_then(Value::as_str)
        .map(str::to_string);
    if out.get("retcode").and_then(Value::as_i64) == Some(0) {
        if let Some(id) = out.pointer("/data/message_id").and_then(Value::as_i64) {
            st.remember_ref(id, plan.mtype, plan.target);
            if let Some(peer_uid) = peer_uid.as_deref() {
                st.remember_peer_uid(id, peer_uid);
            }
            sent_id = Some(id);
        }
    }
    // QQ 桥接不会把 API 主动发的消息回显成 message 帧；这里补一条 message_sent，
    // 否则外部 bot 只能看到自己发出去、看不到发送结果事件。
    if st.chan() == crate::transport::Chan::QqBridge {
        if let Some(id) = sent_id {
            publish_sent(st, &plan, id);
        }
    }
    out
}

fn publish_sent(st: &State, plan: &SendPlan, id: i64) {
    let (self_id, nickname) = st.login();
    let raw = plan.params.get("message").cloned().unwrap_or(Value::Null);
    let ev = super::event::message(&super::event::Message {
        time: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        self_id,
        message_type: plan.mtype,
        sub_type: if plan.mtype == "group" {
            "normal"
        } else {
            "friend"
        },
        target_id: plan.target,
        user_id: self_id,
        nickname: &nickname,
        message_id: id,
        self_sent: true,
        raw: &raw,
        fallback_text: "",
    });
    st.publish(ev);
}

/// 给 image 段补 `openqq_media`：路径、文件名、字节数、宽高、格式一次探明。
/// 已有描述符（调用方自己准备的）原样保留；失败直接 1400，别发出去等 hook 报错。
fn attach_image_media(plan: &mut SendPlan) -> Result<(), ActionError> {
    for seg in &mut plan.segments {
        if seg.kind != "image" || seg.data.contains_key("openqq_media") {
            continue;
        }
        let raw = seg
            .get("file")
            .ok_or_else(|| ActionError::bad("image 段缺 data.file"))?;
        let path = local_path(raw);
        let desc = crate::imgtool::media_desc_source(&path).map_err(|e| {
            ActionError::bad(format!("image 段的文件没有经过处理，或描述无效（{e}）"))
        })?;
        seg.data.insert("openqq_media".into(), desc);
    }
    plan.params["message"] = segment::to_array(&plan.segments);
    Ok(())
}

/// OneBot 客户端常写 `file:///C:/x.jpg`；桥接只认本地路径，先剥掉 file 协议。
fn local_path(raw: &str) -> String {
    let s = raw.strip_prefix("file://").unwrap_or(raw);
    if s.len() > 3 && s.as_bytes()[0] == b'/' && s.as_bytes()[2] == b':' {
        s[1..].to_string()
    } else {
        s.to_string()
    }
}

/// `reply` 段在 OneBot 里只带 `id`，hook 要的是 `openqq_ref`：
/// 用本进程的 id 映射回 QQ msgId，再补上引用消息所在会话。
fn attach_reply_refs(st: &State, plan: &mut SendPlan) -> Result<(), ActionError> {
    let mut touched = false;
    for seg in &mut plan.segments {
        if seg.kind != "reply" || seg.data.contains_key("openqq_ref") {
            continue;
        }
        let id = seg
            .data
            .get("id")
            .and_then(loose_i64)
            .ok_or_else(|| ActionError::bad("reply 段缺 data.id"))?;
        let raw = st.resolve_msg_id(id).ok_or_else(|| ActionError {
            code: 1404,
            message: format!("reply 引用的消息已过期：{id}"),
        })?;
        if raw.starts_with("dry:") {
            return Err(ActionError::bad("dry-run 的 message_id 不能作为引用"));
        }
        let (mtype, peer) = st.msg_ref(id).ok_or_else(|| ActionError {
            code: 1404,
            message: format!("reply 缺少会话上下文：{id}"),
        })?;
        seg.data.insert(
            "openqq_ref".into(),
            json!({
                "chatType": if mtype == "group" { 2 } else { 1 },
                "peerUid": peer.to_string(),
                "msgId": raw,
            }),
        );
        touched = true;
    }
    if touched {
        plan.params["message"] = segment::to_array(&plan.segments);
    }
    Ok(())
}

/// 只转发、不改造的动作（查询 / 群管理）：回包原样透传。
async fn call(st: &State, action: &str, params: Value) -> Value {
    let Some(outbox) = st.outbox() else {
        return fail(100, "尚未连接 QQ（OneBot 没有发送通道）");
    };
    normalize(st, roundtrip(outbox, action, params, 10).await)
}

async fn roundtrip(
    outbox: std::sync::mpsc::Sender<super::Outbound>,
    action: &str,
    params: Value,
    secs: u64,
) -> Value {
    let (reply, rx) = tokio::sync::oneshot::channel();
    let request = json!({ "action": action, "params": params });
    if outbox.send(super::Outbound { request, reply }).is_err() {
        return fail(100, "宿主发送通道已断开");
    }
    match tokio::time::timeout(std::time::Duration::from_secs(secs), rx).await {
        Ok(Ok(resp)) => resp,
        Ok(Err(_)) => fail(100, "发送通道断开，没有拿到回包"),
        Err(_) => fail(100, format!("上游 {secs} 秒没有回包")),
    }
}

/// 撤回：整数 id → QQ 原始 id；桥接通道还要会话上下文（openqq_ref）。
async fn delete_msg(st: &State, params: &Value) -> Value {
    let Some(id) = params.get("message_id").and_then(loose_i64) else {
        return fail(1400, "delete_msg 缺 message_id");
    };
    let Some(raw) = st.resolve_msg_id(id) else {
        return fail(1400, format!("未知 message_id：{id}"));
    };
    if raw.starts_with("dry:") {
        return fail(1400, "这是 dry-run 的 message_id，不能撤回");
    }
    let mut p = serde_json::Map::new();
    match raw.parse::<i64>() {
        Ok(n) => p.insert("message_id".into(), json!(n)),
        Err(_) => p.insert("message_id".into(), json!(raw)),
    };
    if let Some((mtype, peer)) = st.msg_ref(id) {
        p.insert(
            "openqq_ref".into(),
            json!({
                "chatType": if mtype == "group" { 2 } else { 1 },
                "peerUid": peer.to_string(),
                "msgId": raw,
            }),
        );
    }
    call(st, "delete_msg", Value::Object(p)).await
}

/// 群消息表情回应：整数 id → 原始 id + 会话上下文。
async fn emoji_like(st: &State, params: &Value) -> Value {
    let Some(id) = params.get("message_id").and_then(loose_i64) else {
        return fail(1400, "set_msg_emoji_like 缺 message_id");
    };
    let Some(raw) = st.resolve_msg_id(id) else {
        return fail(1404, format!("未知 message_id：{id}"));
    };
    let Some((mtype, peer)) = st.msg_ref(id) else {
        return fail(1404, "这条消息没有会话上下文，不能加表情回应");
    };
    if mtype != "group" {
        return fail(1400, "只有群消息可以添加表情回应");
    }
    let emoji = match params.get("emoji_id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return fail(1400, "set_msg_emoji_like 缺 emoji_id"),
    };
    call(
        st,
        "set_msg_emoji_like",
        json!({
            "message_id": raw.clone(),
            "openqq_ref": {
                "chatType": 2,
                "peerUid": peer.to_string(),
                "msgId": raw,
            },
            "emoji_id": emoji,
            "set": params.get("set").map(truthy).unwrap_or(true),
        }),
    )
    .await
}

fn want_text(params: &Value, key: &str, allow_empty: bool) -> Result<String, ActionError> {
    let s = params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ActionError::bad(format!("缺 {key}（或不是字符串）")))?;
    if !allow_empty && s.trim().is_empty() {
        return Err(ActionError::bad(format!("{key} 不能为空")));
    }
    Ok(s)
}

/// 合并转发回查：优先用扩展字段 `openqq_ref`，否则按事件里 forward 段的 id 查缓存。
fn forward_ref(st: &State, params: &Value) -> Result<Value, ActionError> {
    if let Some(reference) = params.get("openqq_ref").filter(|v| v.is_object()) {
        return Ok(reference.clone());
    }
    let id = params
        .get("id")
        .or_else(|| params.get("message_id"))
        .map(|v| v.to_string().trim_matches('"').to_string())
        .filter(|s| !s.is_empty() && s != "0");
    match id.and_then(|id| st.forward_ref(&id)) {
        Some(reference) => Ok(reference),
        None => Err(ActionError {
            code: 1404,
            message: "合并转发 id 无效或已过期（仅支持本次运行期间收到的消息）".into(),
        }),
    }
}

fn ok(data: Value) -> Value {
    json!({ "status": "ok", "retcode": 0, "data": data })
}

fn want_id(params: &Value, key: &str) -> Result<i64, ActionError> {
    params
        .get(key)
        .and_then(loose_i64)
        .filter(|v| *v > 0)
        .ok_or_else(|| ActionError::bad(format!("缺 {key}（或不是正整数）")))
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        Value::String(s) => matches!(s.as_str(), "1" | "true" | "yes" | "on"),
        _ => false,
    }
}

fn dry_run(st: &State, plan: &SendPlan) -> Value {
    let id = st.dry_message_id();
    logs::log(format!(
        "onebot: dry-run {} {} {}（{} 段），message_id={id}",
        plan.action,
        plan.mtype,
        plan.target,
        plan.segments.len()
    ));
    json!({
        "status": "ok",
        "retcode": 0,
        "data": { "message_id": id, "dry_run": true },
    })
}

/// 把上游回包收拾成 OneBot 形状；成功的 `message_id` 进同一张映射表，
/// 这样 action 回包和随后的 `message_sent` 事件里是同一个整数 id。
fn normalize(st: &State, mut resp: Value) -> Value {
    if !resp.is_object() {
        return fail(100, "上游回包不是 JSON 对象");
    }
    let ok = resp.get("status").and_then(Value::as_str) == Some("ok")
        || resp.get("retcode").and_then(Value::as_i64) == Some(0);
    if resp.get("retcode").is_none() {
        resp["retcode"] = json!(if ok { 0 } else { -1 });
    }
    if resp.get("status").is_none() {
        resp["status"] = json!(if ok { "ok" } else { "failed" });
    }
    if ok {
        // 上游两种形状：OneBot 风格 data.message_id，或 QQ 原生
        // data.message.msgId（真机 send_group_msg 就是后者）。
        let raw = resp
            .pointer("/data/message_id")
            .and_then(raw_id)
            .or_else(|| resp.pointer("/data/message/msgId").and_then(raw_id));
        if let Some(raw) = raw {
            let id = st.intern_msg_id(&raw);
            resp["data"]["message_id"] = json!(id);
        }
    }
    resp
}

/// message_id 在上游可能是数字或字符串，统一成字符串再进映射表。
fn raw_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn fail(code: i64, message: impl Into<String>) -> Value {
    json!({
        "status": "failed",
        "retcode": code,
        "data": Value::Null,
        "message": message.into(),
    })
}

pub fn plan_send(action: &str, params: &Value) -> Result<SendPlan, ActionError> {
    let (mtype, action_name) = match action {
        "send_private_msg" => ("private", "send_private_msg"),
        "send_group_msg" => ("group", "send_group_msg"),
        "send_msg" => match params.get("message_type").and_then(Value::as_str) {
            Some("group") => ("group", "send_msg"),
            Some("private") => ("private", "send_msg"),
            Some(other) => return Err(ActionError::bad(format!("message_type 不认识：{other}"))),
            None => return Err(ActionError::bad("send_msg 缺 message_type")),
        },
        other => return Err(ActionError::bad(format!("不是发送类 action：{other}"))),
    };

    let id_key = if mtype == "group" {
        "group_id"
    } else {
        "user_id"
    };
    let target = params
        .get(id_key)
        .and_then(loose_i64)
        .filter(|v| *v > 0)
        .ok_or_else(|| ActionError::bad(format!("{action} 缺 {id_key}（或不是正整数）")))?;

    let raw = params
        .get("message")
        .ok_or_else(|| ActionError::bad("缺 message"))?;
    let auto_escape = params
        .get("auto_escape")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let segments = if auto_escape && raw.is_string() {
        vec![Segment::text(raw.as_str().unwrap_or(""))]
    } else {
        segment::from_array(raw).map_err(ActionError::bad)?
    };
    if segments.is_empty() {
        return Err(ActionError::bad("message 是空的"));
    }

    let mut p = serde_json::Map::new();
    p.insert("message_type".into(), json!(mtype));
    p.insert(id_key.into(), json!(target));
    p.insert("message".into(), segment::to_array(&segments));
    // raw_message 一起给通道：WS 侧只需要 CQ 串，桥接侧要用段数组
    p.insert("raw_message".into(), json!(cq::encode(&segments)));

    Ok(SendPlan {
        action: action_name,
        mtype,
        target,
        segments,
        params: Value::Object(p),
    })
}

/// OneBot 客户端常把 id 写成字符串，别因为 "123" != 123 就拒掉。
fn loose_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_send_plan() {
        let params = json!({
            "group_id": "20000002",
            "message": [{"type": "text", "data": {"text": "hi"}}]
        });
        let p = plan_send("send_group_msg", &params).unwrap();
        assert_eq!(p.mtype, "group");
        assert_eq!(p.target, 20000002);
        assert_eq!(p.params["raw_message"], "hi");
        assert_eq!(p.segments.len(), 1);
    }

    #[test]
    fn send_msg_requires_type() {
        let params = json!({"user_id": 1, "message": "x"});
        let e = plan_send("send_msg", &params).unwrap_err();
        assert_eq!(e.code, 1400);
        assert!(e.message.contains("message_type"));
    }

    #[test]
    fn send_msg_private_ok() {
        let params = json!({"message_type": "private", "user_id": 42, "message": "hi"});
        let p = plan_send("send_msg", &params).unwrap();
        assert_eq!(p.mtype, "private");
        assert_eq!(p.target, 42);
        assert_eq!(p.action, "send_msg");
    }

    #[test]
    fn auto_escape_keeps_text() {
        let params = json!({
            "user_id": 1,
            "message": "看 [CQ:face,id=1]",
            "auto_escape": true
        });
        let p = plan_send("send_private_msg", &params).unwrap();
        assert_eq!(p.segments.len(), 1);
        assert_eq!(p.segments[0].get("text"), Some("看 [CQ:face,id=1]"));
        assert_eq!(p.params["raw_message"], "看 &#91;CQ:face,id=1&#93;");
    }

    #[test]
    fn missing_target_rejected() {
        assert!(plan_send("send_group_msg", &json!({"message": "x"})).is_err());
        assert!(plan_send("send_private_msg", &json!({"message": "x"})).is_err());
        assert!(plan_send("send_group_msg", &json!({"group_id": 0, "message": "x"})).is_err());
    }

    #[test]
    fn empty_message_rejected() {
        assert!(plan_send("send_group_msg", &json!({"group_id": 1, "message": []})).is_err());
        assert!(plan_send("send_group_msg", &json!({"group_id": 1, "message": ""})).is_err());
    }

    #[test]
    fn image_plan_gets_openqq_media() {
        let path = std::env::temp_dir().join(format!("rustqq-media-{}.png", std::process::id()));
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]));
        image::DynamicImage::ImageRgba8(img)
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let params = json!({
            "group_id": 1,
            "message": [{"type": "image", "data": {"file": path.to_string_lossy()}}]
        });
        let mut plan = plan_send("send_group_msg", &params).unwrap();
        attach_image_media(&mut plan).unwrap();
        let media = &plan.params["message"][0]["data"]["openqq_media"];
        assert_eq!(media["kind"], "image");
        assert_eq!(media["width"], 3);
        assert_eq!(media["height"], 2);
        assert_eq!(media["format"], "png");
        assert!(media["size"].as_u64().unwrap() > 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn image_missing_file_is_1400() {
        let params = json!({
            "group_id": 1,
            "message": [{"type": "image", "data": {"file": "C:\\definitely-missing-openqq.jpg"}}]
        });
        let mut plan = plan_send("send_group_msg", &params).unwrap();
        let e = attach_image_media(&mut plan).unwrap_err();
        assert_eq!(e.code, 1400);
        assert!(e.message.contains("没有经过处理"));
    }

    #[test]
    fn file_scheme_normalized() {
        assert_eq!(local_path("file:///C:/a/b.jpg"), "C:/a/b.jpg");
        assert_eq!(local_path("C:\\a\\b.jpg"), "C:\\a\\b.jpg");
    }

    #[test]
    fn reply_plan_gets_openqq_ref() {
        let st = State::default();
        let id = st.intern_msg_id("7790238058998214647");
        st.remember_ref(id, "group", 20000002);
        let params = json!({
            "group_id": 20000002,
            "message": [{"type": "reply", "data": {"id": id}}, {"type": "text", "data": {"text": "收到"}}]
        });
        let mut plan = plan_send("send_group_msg", &params).unwrap();
        attach_reply_refs(&st, &mut plan).unwrap();
        let r = &plan.params["message"][0]["data"]["openqq_ref"];
        assert_eq!(r["chatType"], 2);
        assert_eq!(r["peerUid"], "20000002");
        assert_eq!(r["msgId"], "7790238058998214647");
    }

    #[test]
    fn reply_unknown_id_is_1404() {
        let st = State::default();
        let params = json!({
            "group_id": 1,
            "message": [{"type": "reply", "data": {"id": 999}}]
        });
        let mut plan = plan_send("send_group_msg", &params).unwrap();
        let e = attach_reply_refs(&st, &mut plan).unwrap_err();
        assert_eq!(e.code, 1404);
    }

    #[test]
    fn bad_message_shape_rejected() {
        assert!(plan_send("send_group_msg", &json!({"group_id": 1, "message": 42})).is_err());
        assert!(
            plan_send(
                "send_group_msg",
                &json!({"group_id": 1, "message": [{"data": {}}]})
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn real_send_returns_upstream_message_id() {
        let st = State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        let worker = std::thread::spawn(move || {
            let out = rx.recv().expect("宿主应收到发送请求");
            assert_eq!(out.request["action"], "send_group_msg");
            assert_eq!(out.request["params"]["group_id"], 1);
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":{"message_id":"777"}}))
                .unwrap();
        });
        let resp = dispatch(
            &st,
            "send_group_msg",
            &json!({"group_id": 1, "message": "hi"}),
        )
        .await;
        worker.join().unwrap();
        assert_eq!(resp["retcode"], 0);
        assert!(resp["data"].get("dry_run").is_none());
        let id = resp["data"]["message_id"].as_i64().unwrap();
        assert_eq!(st.resolve_msg_id(id).as_deref(), Some("777"));
    }

    #[tokio::test]
    async fn bridge_send_publishes_message_sent() {
        use crate::transport::qqbridge::BridgeCmd;
        let st = State::default();
        st.set_account(10000001, "test_user");
        let (btx, mut brx) = tokio::sync::mpsc::unbounded_channel();
        let mut transport = crate::transport::Transport::default();
        transport.attach_bridge(btx);
        let pump_tx = transport.clone();
        st.attach_transport(transport);
        let (otx, orx) = std::sync::mpsc::channel();
        st.attach_outbox(otx);
        std::thread::spawn(move || {
            if let Ok(out) = orx.recv() {
                let _ = pump_tx.send_action_with_data(out.request, None, Some(out.reply));
            }
        });
        tokio::spawn(async move {
            if let Some(BridgeCmd::Action { request, data, .. }) = brx.recv().await {
                assert_eq!(request["params"]["message"][0]["data"]["text"], "hi");
                data.unwrap()
                    .send(json!({"status":"ok","retcode":0,"data":{"message_id":"777"}}))
                    .unwrap();
            }
        });
        let mut events = st.subscribe();
        let resp = dispatch(
            &st,
            "send_group_msg",
            &json!({"group_id": 20000002, "message": "hi"}),
        )
        .await;
        assert_eq!(resp["retcode"], 0);
        let ev = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev["post_type"], "message_sent");
        assert_eq!(ev["message_id"], resp["data"]["message_id"]);
        assert_eq!(ev["group_id"], 20000002);
        assert_eq!(ev["message"][0]["data"]["text"], "hi");
    }

    #[tokio::test]
    async fn real_send_passes_upstream_failure() {
        let st = State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            out.reply
                .send(json!({"status":"failed","retcode":1200,"message":"风控"}))
                .unwrap();
        });
        let resp = dispatch(
            &st,
            "send_private_msg",
            &json!({"user_id": 1, "message": "hi"}),
        )
        .await;
        assert_eq!(resp["status"], "failed");
        assert_eq!(resp["retcode"], 1200);
        assert_eq!(resp["message"], "风控");
    }

    #[tokio::test]
    async fn get_group_list_proxies_to_host() {
        let st = State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "get_group_list");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":[{"group_id":1,"group_name":"测试群"}]}))
                .unwrap();
        });
        let resp = dispatch(&st, "get_group_list", &json!({})).await;
        assert_eq!(resp["retcode"], 0);
        assert_eq!(resp["data"][0]["group_name"], "测试群");
    }

    #[tokio::test]
    async fn get_friend_list_filters_self() {
        let st = State::default();
        st.set_account(10001, "me");
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "get_friend_list");
            out.reply
                .send(json!({
                    "status":"ok",
                    "retcode":0,
                    "data":[
                        {"user_id":10001,"nickname":"me"},
                        {"user_id":10002,"nickname":"friend"}
                    ]
                }))
                .unwrap();
        });
        let resp = dispatch(&st, "get_friend_list", &json!({})).await;
        assert_eq!(resp["retcode"], 0);
        let list = resp["data"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["user_id"], 10002);
    }

    #[tokio::test]
    async fn query_without_host_reports_100() {
        let st = State::default();
        let resp = dispatch(&st, "get_friend_list", &json!({})).await;
        assert_eq!(resp["retcode"], 100);
        assert!(resp["message"].as_str().unwrap().contains("尚未连接"));
    }

    #[tokio::test]
    async fn delete_unknown_id_rejected() {
        let st = State::default();
        let resp = dispatch(&st, "delete_msg", &json!({"message_id": 42})).await;
        assert_eq!(resp["retcode"], 1400);
        assert!(resp["message"].as_str().unwrap().contains("未知"));
    }

    #[tokio::test]
    async fn delete_dry_run_id_rejected() {
        let st = State::default();
        let id = st.dry_message_id();
        let resp = dispatch(&st, "delete_msg", &json!({"message_id": id})).await;
        assert_eq!(resp["retcode"], 1400);
        assert!(resp["message"].as_str().unwrap().contains("dry-run"));
    }

    #[tokio::test]
    async fn delete_real_id_builds_both_channels() {
        let st = State::default();
        let id = st.intern_msg_id("888");
        st.remember_ref(id, "group", 20000002);
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "delete_msg");
            assert_eq!(out.request["params"]["message_id"], 888);
            assert_eq!(out.request["params"]["openqq_ref"]["chatType"], 2);
            assert_eq!(out.request["params"]["openqq_ref"]["peerUid"], "20000002");
            assert_eq!(out.request["params"]["openqq_ref"]["msgId"], "888");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
        });
        let resp = dispatch(&st, "delete_msg", &json!({"message_id": id})).await;
        assert_eq!(resp["retcode"], 0);
    }

    #[tokio::test]
    async fn set_group_ban_forwards_duration() {
        let st = State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "set_group_ban");
            assert_eq!(out.request["params"]["group_id"], 1);
            assert_eq!(out.request["params"]["user_id"], 42);
            assert_eq!(out.request["params"]["duration"], 600);
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
        });
        let resp = dispatch(
            &st,
            "set_group_ban",
            &json!({"group_id": 1, "user_id": 42, "duration": 600}),
        )
        .await;
        assert_eq!(resp["retcode"], 0);
    }

    #[tokio::test]
    async fn set_group_ban_requires_user() {
        let st = State::default();
        let resp = dispatch(&st, "set_group_ban", &json!({"group_id": 1})).await;
        assert_eq!(resp["retcode"], 1400);
        assert!(resp["message"].as_str().unwrap().contains("user_id"));
    }

    #[tokio::test]
    async fn 群名片_群名_入群申请都透传() {
        let st = State::default();
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "set_group_card");
            assert_eq!(out.request["params"]["group_id"], 1);
            assert_eq!(out.request["params"]["user_id"], 42);
            assert_eq!(out.request["params"]["card"], "新名片");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "set_group_name");
            assert_eq!(out.request["params"]["group_name"], "新群名");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "set_group_add_request");
            assert_eq!(out.request["params"]["flag"], "g:1:2:3");
            assert_eq!(out.request["params"]["approve"], false);
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
        });
        let r = dispatch(
            &st,
            "set_group_card",
            &json!({"group_id": 1, "user_id": 42, "card": "新名片"}),
        )
        .await;
        assert_eq!(r["retcode"], 0);
        let r = dispatch(
            &st,
            "set_group_name",
            &json!({"group_id": 1, "group_name": "新群名"}),
        )
        .await;
        assert_eq!(r["retcode"], 0);
        let r = dispatch(
            &st,
            "set_group_add_request",
            &json!({"flag": "g:1:2:3", "approve": false}),
        )
        .await;
        assert_eq!(r["retcode"], 0);
    }

    #[tokio::test]
    async fn 表情回应把整数id还原成openqq_ref() {
        let st = State::default();
        let id = st.intern_msg_id("777");
        st.remember_ref(id, "group", 20000002);
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "set_msg_emoji_like");
            assert_eq!(out.request["params"]["message_id"], "777");
            assert_eq!(out.request["params"]["openqq_ref"]["chatType"], 2);
            assert_eq!(out.request["params"]["openqq_ref"]["peerUid"], "20000002");
            assert_eq!(out.request["params"]["emoji_id"], "128512");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":null}))
                .unwrap();
        });
        let r = dispatch(
            &st,
            "set_msg_emoji_like",
            &json!({"message_id": id, "emoji_id": 128512}),
        )
        .await;
        assert_eq!(r["retcode"], 0);
    }

    #[tokio::test]
    async fn get_msg_和_get_forward_msg还原原生引用() {
        let st = State::default();
        let id = st.intern_msg_id("666");
        st.remember_ref(id, "group", 20000002);
        st.remember_forward(
            "666",
            json!({"chatType":2,"peerUid":"20000002","root":"555","parent":"666"}),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "get_msg");
            assert_eq!(out.request["params"]["openqq_ref"]["msgId"], "666");
            out.reply.send(json!({"status":"ok","retcode":0,"data":{"message_id":"666","raw_message":"hi"}})).unwrap();
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "get_forward_msg");
            assert_eq!(out.request["params"]["openqq_ref"]["root"], "555");
            assert_eq!(out.request["params"]["openqq_ref"]["parent"], "666");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":{"messages":[]}}))
                .unwrap();
        });
        let r = dispatch(&st, "get_msg", &json!({"message_id": id})).await;
        assert_eq!(r["retcode"], 0);
        let r = dispatch(&st, "get_forward_msg", &json!({"id": "666"})).await;
        assert_eq!(r["retcode"], 0);
    }

    #[tokio::test]
    async fn get_msg_uses_native_peer_uid() {
        let st = State::default();
        let id = st.intern_msg_id("777");
        st.remember_ref(id, "private", 10002);
        st.remember_peer_uid(id, "u_peer");
        let (tx, rx) = std::sync::mpsc::channel();
        st.attach_outbox(tx);
        std::thread::spawn(move || {
            let out = rx.recv().unwrap();
            assert_eq!(out.request["action"], "get_msg");
            assert_eq!(out.request["params"]["openqq_ref"]["chatType"], 1);
            assert_eq!(out.request["params"]["openqq_ref"]["peerUid"], "u_peer");
            out.reply
                .send(json!({"status":"ok","retcode":0,"data":{"message_id":"777"}}))
                .unwrap();
        });
        let r = dispatch(&st, "get_msg", &json!({"message_id": id})).await;
        assert_eq!(r["retcode"], 0);
    }

    #[tokio::test]
    async fn can_send_image_直接回_yes() {
        let st = State::default();
        let r = dispatch(&st, "can_send_image", &json!({})).await;
        assert_eq!(r["retcode"], 0);
        assert_eq!(r["data"]["yes"], true);
    }
}
