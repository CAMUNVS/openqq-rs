//! 内部事件 → OneBot v11 事件 JSON。
//!
//! 目前只做 `message`：notice / request 要等桥接把元素类型补齐（R2）。
//! 原始 `message` 字段拿得到就用原始段（不丢 @ 和图片的位置）；
//! 桥接通道只有渲染好的文本，退化成单个 text 段，别假装还原了原消息。

use crate::message::{
    cq,
    segment::{self, Segment},
};
use serde_json::{Value, json};

pub struct Message<'a> {
    pub time: u64,
    pub self_id: i64,
    /// "group" / "private"
    pub message_type: &'a str,
    /// "normal" / "friend"
    pub sub_type: &'a str,
    /// 群号或对方 QQ 号
    pub target_id: i64,
    pub user_id: i64,
    pub nickname: &'a str,
    pub message_id: i64,
    /// 自己发的消息（QQ 回显）：发 `message_sent`，别发 `message`，
    /// 否则外部 bot 会被自己的回复再触发一次，直接死循环。
    pub self_sent: bool,
    /// 原始 `message` 字段（数组或 CQ 串）；拿不到传 Null
    pub raw: &'a Value,
    /// 原始字段缺失时的兜底文本
    pub fallback_text: &'a str,
}

pub fn message(ev: &Message<'_>) -> Value {
    let segs = segments(ev.raw, ev.fallback_text);
    let mut v = json!({
        "post_type": if ev.self_sent { "message_sent" } else { "message" },
        "message_type": ev.message_type,
        "sub_type": ev.sub_type,
        "time": ev.time,
        "self_id": ev.self_id,
        "message_id": ev.message_id,
        "user_id": ev.user_id,
        "message": segment::to_array(&segs),
        "raw_message": cq::encode(&segs),
        "font": 0,
        "sender": {
            "user_id": ev.user_id,
            "nickname": ev.nickname,
        },
    });
    if ev.message_type == "group" {
        v["group_id"] = json!(ev.target_id);
    }
    v
}

fn segments(raw: &Value, fallback: &str) -> Vec<Segment> {
    if !raw.is_null()
        && let Ok(segs) = segment::from_array(raw)
    {
        return segs;
    }
    if fallback.is_empty() {
        Vec::new()
    } else {
        vec![Segment::text(fallback)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_message_with_raw_array() {
        let raw = json!([
            {"type": "text", "data": {"text": "在吗 "}},
            {"type": "at", "data": {"qq": "10001"}},
        ]);
        let ev = Message {
            time: 1_700_000_000,
            self_id: 999,
            message_type: "group",
            sub_type: "normal",
            target_id: 20000002,
            user_id: 10001,
            nickname: "群友",
            message_id: 12,
            self_sent: false,
            raw: &raw,
            fallback_text: "不该用兜底",
        };
        let v = message(&ev);
        assert_eq!(v["post_type"], "message");
        assert_eq!(v["message_type"], "group");
        assert_eq!(v["group_id"], 20000002);
        assert_eq!(v["user_id"], 10001);
        assert_eq!(v["message"].as_array().unwrap().len(), 2);
        assert_eq!(v["raw_message"], "在吗 [CQ:at,qq=10001]");
        assert_eq!(v["sender"]["nickname"], "群友");
    }

    #[test]
    fn private_message_with_cq_string() {
        let raw = json!("hi[CQ:face,id=14]");
        let ev = Message {
            time: 0,
            self_id: 999,
            message_type: "private",
            sub_type: "friend",
            target_id: 10001,
            user_id: 10001,
            nickname: "好友",
            message_id: 13,
            self_sent: false,
            raw: &raw,
            fallback_text: "",
        };
        let v = message(&ev);
        assert!(v.get("group_id").is_none());
        assert_eq!(v["message"][1]["type"], "face");
        assert_eq!(v["raw_message"], "hi[CQ:face,id=14]");
    }

    #[test]
    fn bridge_fallback_text() {
        let raw = Value::Null;
        let ev = Message {
            time: 0,
            self_id: 999,
            message_type: "group",
            sub_type: "normal",
            target_id: 1,
            user_id: 2,
            nickname: "某人",
            message_id: 0,
            self_sent: false,
            raw: &raw,
            fallback_text: "看图 [图片]",
        };
        let v = message(&ev);
        assert_eq!(v["message"].as_array().unwrap().len(), 1);
        assert_eq!(v["message"][0]["type"], "text");
        assert_eq!(v["message"][0]["data"]["text"], "看图 [图片]");
        assert_eq!(v["raw_message"], "看图 &#91;图片&#93;");
    }

    #[test]
    fn self_sent_uses_message_sent() {
        let raw = json!("回一句");
        let ev = Message {
            time: 0,
            self_id: 999,
            message_type: "group",
            sub_type: "normal",
            target_id: 1,
            user_id: 999,
            nickname: "我",
            message_id: 14,
            self_sent: true,
            raw: &raw,
            fallback_text: "",
        };
        let v = message(&ev);
        assert_eq!(v["post_type"], "message_sent");
        assert_eq!(v["message_type"], "group");
    }

    #[test]
    fn empty_raw_stays_empty() {
        let raw = json!([]);
        let ev = Message {
            time: 0,
            self_id: 0,
            message_type: "private",
            sub_type: "friend",
            target_id: 1,
            user_id: 1,
            nickname: "",
            message_id: 0,
            self_sent: false,
            raw: &raw,
            fallback_text: "不该用兜底",
        };
        let v = message(&ev);
        assert_eq!(v["message"].as_array().unwrap().len(), 0);
        assert_eq!(v["raw_message"], "");
    }
}
