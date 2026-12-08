//! OneBot v11 消息段：JSON 数组 ↔ 内部结构。
//!
//! 未知段（比如客户端私有扩展）原样保留，不静默丢；
//! 只做结构校验，不猜语义。

use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub const TEXT: &str = "text";

/// 一个消息段：`{"type":"text","data":{"text":"hi"}}`。
/// `data` 用 BTreeMap，序列化顺序稳定，方便测试和日志比对。
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub kind: String,
    pub data: BTreeMap<String, Value>,
}

impl Segment {
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            data: BTreeMap::new(),
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.data.insert(key.to_string(), value.into());
        self
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::new(TEXT).with("text", text.into())
    }

    pub fn at(qq: impl Into<String>) -> Self {
        Self::new("at").with("qq", qq.into())
    }

    pub fn image(file: impl Into<String>) -> Self {
        Self::new("image").with("file", file.into())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.data.get(key).and_then(Value::as_str)
    }

    /// 取参数并转成字符串：数字 / 布尔按原样，对象按紧凑 JSON。
    /// CQ 码和 `raw_message` 都靠它，别在别处再写一遍。
    pub(crate) fn get_scalar(&self, key: &str) -> Option<String> {
        self.data.get(key).map(scalar)
    }
}

pub(crate) fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// 解析 `message` 字段：数组按段解，字符串按 CQ 码解。
pub fn from_array(v: &Value) -> Result<Vec<Segment>, String> {
    match v {
        Value::Array(items) => items.iter().map(from_value).collect(),
        Value::String(s) => crate::message::cq::decode(s),
        Value::Null => Ok(Vec::new()),
        _ => Err("message 只能是消息段数组或 CQ 字符串".into()),
    }
}

pub fn from_value(v: &Value) -> Result<Segment, String> {
    let obj = v.as_object().ok_or("消息段必须是对象")?;
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("消息段缺 type")?
        .to_string();
    let mut data = BTreeMap::new();
    match obj.get("data") {
        Some(Value::Object(m)) => {
            for (k, val) in m {
                data.insert(k.clone(), val.clone());
            }
        }
        None | Some(Value::Null) => {}
        _ => return Err(format!("消息段 {kind} 的 data 必须是对象")),
    }
    Ok(Segment { kind, data })
}

pub fn to_value(seg: &Segment) -> Value {
    let mut m = Map::new();
    for (k, v) in &seg.data {
        m.insert(k.clone(), v.clone());
    }
    serde_json::json!({ "type": seg.kind, "data": Value::Object(m) })
}

pub fn to_array(segs: &[Segment]) -> Value {
    Value::Array(segs.iter().map(to_value).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_roundtrip_mixed() {
        let src = json!([
            {"type": "text", "data": {"text": "你好 "}},
            {"type": "at", "data": {"qq": "10001"}},
            {"type": "image", "data": {"file": "https://x/y.png", "sub_type": 1}},
            {"type": "reply", "data": {"id": "42"}},
        ]);
        let segs = from_array(&src).unwrap();
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[1].get("qq"), Some("10001"));
        assert_eq!(to_array(&segs), src);
    }

    #[test]
    fn unknown_segment_kept() {
        let src = json!([{"type": "market_face", "data": {"id": "abc", "n": 3}}]);
        let segs = from_array(&src).unwrap();
        assert_eq!(segs[0].kind, "market_face");
        assert_eq!(to_array(&segs), src);
    }

    #[test]
    fn string_message_decodes_as_cq() {
        let segs = from_array(&json!("hi[CQ:at,qq=all]")).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].get("text"), Some("hi"));
        assert_eq!(segs[1].get("qq"), Some("all"));
    }

    #[test]
    fn bad_shapes_rejected() {
        assert!(from_value(&json!("x")).is_err());
        assert!(from_value(&json!({"data": {}})).is_err());
        assert!(from_value(&json!({"type": "text", "data": []})).is_err());
        assert!(from_array(&json!(42)).is_err());
    }

    #[test]
    fn scalar_types() {
        let seg = Segment::new("image")
            .with("file", "a.png")
            .with("size", 1024);
        assert_eq!(seg.get_scalar("file").as_deref(), Some("a.png"));
        assert_eq!(seg.get_scalar("size").as_deref(), Some("1024"));
        assert_eq!(seg.get_scalar("missing"), None);
    }
}
