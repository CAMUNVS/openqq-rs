//! CQ 码 ↔ 消息段。转义规则按 OneBot v11：
//!
//! - 文本里 `&` `[` `]` 转义成 `&amp;` `&#91;` `&#93;`
//! - 参数值再加 `,` → `&#44;`
//!
//! 解码用单遍扫描，不做链式 replace，避免 `&amp;#91;` 被二次解码。

use super::segment::{Segment, TEXT};

pub fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('[', "&#91;")
        .replace(']', "&#93;")
}

pub fn escape_param(s: &str) -> String {
    escape_text(s).replace(',', "&#44;")
}

pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let (repl, len) = if rest.starts_with("&amp;") {
            ("&", 5)
        } else if rest.starts_with("&#91;") {
            ("[", 5)
        } else if rest.starts_with("&#93;") {
            ("]", 5)
        } else if rest.starts_with("&#44;") {
            (",", 5)
        } else {
            ("&", 1)
        };
        out.push_str(repl);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// 消息段 → CQ 串（也就是 OneBot 的 `raw_message`）。
pub fn encode(segs: &[Segment]) -> String {
    let mut out = String::new();
    for seg in segs {
        if seg.kind == TEXT {
            out.push_str(&escape_text(seg.get("text").unwrap_or("")));
            continue;
        }
        out.push_str("[CQ:");
        out.push_str(&seg.kind);
        for key in seg.data.keys() {
            out.push(',');
            out.push_str(key);
            out.push('=');
            out.push_str(&escape_param(&seg.get_scalar(key).unwrap_or_default()));
        }
        out.push(']');
    }
    out
}

/// CQ 串 → 消息段。没闭合的 `[CQ:` 当普通文本，不报错。
pub fn decode(input: &str) -> Result<Vec<Segment>, String> {
    let mut out: Vec<Segment> = Vec::new();
    let mut pending = String::new();
    let mut rest = input;
    loop {
        let Some(pos) = rest.find("[CQ:") else {
            pending.push_str(rest);
            break;
        };
        pending.push_str(&rest[..pos]);
        let after = &rest[pos + 4..];
        let Some(end) = after.find(']') else {
            pending.push_str(&rest[pos..]);
            break;
        };
        let seg = parse_body(&after[..end])?;
        if !pending.is_empty() {
            out.push(Segment::text(unescape(&pending)));
            pending.clear();
        }
        out.push(seg);
        rest = &after[end + 1..];
    }
    if !pending.is_empty() {
        out.push(Segment::text(unescape(&pending)));
    }
    Ok(out)
}

fn parse_body(body: &str) -> Result<Segment, String> {
    let mut it = body.split(',');
    let kind = it.next().unwrap_or("").trim();
    if kind.is_empty() {
        return Err("CQ 码缺类型".into());
    }
    let mut seg = Segment::new(kind);
    for kv in it {
        let Some((k, v)) = kv.split_once('=') else {
            return Err(format!("CQ 参数格式不对：{kv}"));
        };
        seg.data
            .insert(k.trim().to_string(), serde_json::Value::String(unescape(v)));
    }
    Ok(seg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_escape_roundtrip() {
        let raw = "a&b[c],d";
        let segs = vec![Segment::text(raw)];
        let cq = encode(&segs);
        assert_eq!(cq, "a&amp;b&#91;c&#93;,d");
        assert_eq!(decode(&cq).unwrap(), segs);
    }

    #[test]
    fn param_escape_roundtrip() {
        let url = "https://x/a,b&c[1].png";
        let segs = vec![Segment::text("看图 "), Segment::image(url)];
        let cq = encode(&segs);
        assert!(cq.contains("&#44;"), "参数里的逗号必须转义：{cq}");
        assert_eq!(decode(&cq).unwrap(), segs);
    }

    #[test]
    fn at_and_face() {
        let cq = "[CQ:at,qq=all][CQ:face,id=14]在吗";
        let segs = decode(cq).unwrap();
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].kind, "at");
        assert_eq!(segs[0].get("qq"), Some("all"));
        assert_eq!(segs[1].get("id"), Some("14"));
        assert_eq!(segs[2].get("text"), Some("在吗"));
        assert_eq!(encode(&segs), cq);
    }

    #[test]
    fn literal_entity_not_double_decoded() {
        let segs = vec![Segment::text("&amp;")];
        let cq = encode(&segs);
        assert_eq!(cq, "&amp;amp;");
        assert_eq!(decode(&cq).unwrap()[0].get("text"), Some("&amp;"));
    }

    #[test]
    fn unclosed_code_is_text() {
        let segs = decode("前[CQ:at,qq=1").unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].get("text"), Some("前[CQ:at,qq=1"));
    }

    #[test]
    fn unknown_type_roundtrip() {
        let segs = vec![Segment::new("market_face").with("id", "abc").with("n", "3")];
        let cq = encode(&segs);
        assert_eq!(decode(&cq).unwrap(), segs);
    }

    #[test]
    fn numeric_param_stringified() {
        // CQ 码没有类型，数字过去再回来只能是字符串；别自作聪明转回数字
        let segs = vec![Segment::new("image").with("sub_type", 1)];
        let back = decode(&encode(&segs)).unwrap();
        assert_eq!(back[0].get("sub_type"), Some("1"));
    }

    #[test]
    fn json_segment_roundtrip() {
        let payload = r#"{"app":"com.tencent.miniapp","meta":{"n":1}}"#;
        let segs = vec![Segment::new("json").with("data", payload)];
        let cq = encode(&segs);
        let back = decode(&cq).unwrap();
        assert_eq!(back, segs);
        assert_eq!(back[0].get("data"), Some(payload));
    }

    #[test]
    fn malformed_param_rejected() {
        assert!(decode("[CQ:at,qq]").is_err());
        assert!(decode("[CQ:]").is_err());
    }

    #[test]
    fn empty_input() {
        assert!(decode("").unwrap().is_empty());
        assert_eq!(encode(&[]), "");
    }

    #[test]
    fn json_and_cq_agree() {
        // 同一个消息两种表示，解出来必须一致
        let arr = json!([
            {"type": "text", "data": {"text": "hi "}},
            {"type": "at", "data": {"qq": "1"}},
        ]);
        let from_json = super::super::segment::from_array(&arr).unwrap();
        let from_cq = decode(&encode(&from_json)).unwrap();
        assert_eq!(from_json, from_cq);
    }
}
