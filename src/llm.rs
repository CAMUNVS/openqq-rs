//! 大模型调用（OpenAI 兼容 `POST {base}/chat/completions`）。
//!
//! 人格提示词在这里作为 **system message** 发送；历史轮次按 user/assistant 交替，
//! 当前这句作为最后一条 user；回复取 `choices[0].message.content`。
//! 请求跑在独立线程里，结果用 mpsc 交回 UI。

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
    /// 历史轮次：(是否用户发言, 文本)，按时间先后。空 = 单轮
    pub history: Vec<(bool, String)>,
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
        "messages": build_messages(req),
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

/// system → 历史轮次 → 当前 user。抽出来单独测，不用真发请求。
fn build_messages(req: &Request) -> serde_json::Value {
    let mut arr = Vec::with_capacity(req.history.len() + 2);
    arr.push(serde_json::json!({ "role": "system", "content": req.system }));
    for (is_user, text) in &req.history {
        arr.push(serde_json::json!({
            "role": if *is_user { "user" } else { "assistant" },
            "content": text,
        }));
    }
    arr.push(serde_json::json!({ "role": "user", "content": req.user }));
    serde_json::Value::Array(arr)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn req(history: Vec<(bool, String)>) -> Request {
        Request {
            base: "http://127.0.0.1:1".into(),
            key: "k".into(),
            model: "m".into(),
            system: "人设".into(),
            history,
            user: "在吗".into(),
            label: "大肥鱼".into(),
            mtype: "private",
            id: 1,
        }
    }

    #[test]
    fn no_history_is_system_plus_user() {
        let m = build_messages(&req(vec![]));
        let arr = m.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["role"], "system");
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[1]["content"], "在吗");
    }

    #[test]
    fn history_keeps_order_and_role() {
        let m = build_messages(&req(vec![
            (true, "早上好".into()),
            (false, "早上好呀".into()),
            (true, "今天几号".into()),
            (false, "12 月 3 号".into()),
        ]));
        let arr = m.as_array().unwrap();
        assert_eq!(arr.len(), 6);
        assert_eq!(arr[1]["role"], "user");
        assert_eq!(arr[2]["role"], "assistant");
        assert_eq!(arr[5]["role"], "user");
        assert_eq!(arr[5]["content"], "在吗");
    }
}
