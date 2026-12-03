//! 大模型调用（OpenAI 兼容 `POST {base}/chat/completions`）。
//!
//! 人格提示词在这里作为 **system message** 发送，用户消息作为 user message，
//! 回复取 `choices[0].message.content`。请求跑在独立线程里，结果用 mpsc 交回 UI。

use cpui::Waker;
use std::sync::mpsc::Sender;

/// 一次对话请求。
pub struct Request {
    /// 接口地址，如 https://api.openai.com/v1
    pub base: String,
    /// 大模型 API Key
    pub key: String,
    /// 模型名
    pub model: String,
    /// 人格提示词（system）
    pub system: String,
    /// 用户消息（user）
    pub user: String,
    /// 回复显示名（人格名 / "翻译" 等）
    pub label: String,
    /// 回给哪个会话
    pub mtype: &'static str,
    pub id: i64,
}

/// 回传给 UI 的结果。
pub enum LlmEvent {
    Reply {
        mtype: &'static str,
        id: i64,
        text: String,
        label: String,
    },
    Error {
        mtype: &'static str,
        id: i64,
        error: String,
    },
}

/// 起一个线程发请求；结果送回 `tx` 并唤醒 UI。
pub fn spawn(req: Request, tx: Sender<LlmEvent>, waker: Waker) {
    std::thread::spawn(move || {
        let ev = match ask(&req) {
            Ok(text) => LlmEvent::Reply {
                mtype: req.mtype,
                id: req.id,
                text,
                label: req.label,
            },
            Err(error) => LlmEvent::Error {
                mtype: req.mtype,
                id: req.id,
                error,
            },
        };
        let _ = tx.send(ev);
        waker.wake();
    });
}

fn ask(req: &Request) -> Result<String, String> {
    let url = format!("{}/chat/completions", req.base.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": req.model,
        "messages": [
            { "role": "system", "content": req.system },
            { "role": "user", "content": req.user },
        ],
    });
    let resp = ureq::post(&url)
        .set("Content-Type", "application/json")
        .set("Authorization", &format!("Bearer {}", req.key))
        .timeout(std::time::Duration::from_secs(90))
        .send_string(&body.to_string());
    match resp {
        Ok(r) => {
            let text = r.into_string().map_err(|e| format!("读取回包失败: {e}"))?;
            parse_reply(&text)
        }
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            Err(format!("HTTP {code}：{}", short(&text)))
        }
        Err(e) => Err(format!("请求失败: {e}")),
    }
}

fn parse_reply(body: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("回包不是合法 JSON: {e}"))?;
    v.pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("回包里没有 content：{}", short(body)))
}

fn short(s: &str) -> String {
    let mut out: String = s.chars().take(180).collect();
    if s.chars().count() > 180 {
        out.push('…');
    }
    out
}
