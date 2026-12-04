//! 声明式插件：从 JSON 文件导入，不写 Rust 也能加命令。
//!
//! 包格式（`.oqplugin.json`，UTF-8）：
//!
//! ```json
//! {
//!   "id": "hello",
//!   "name": "问好",
//!   "version": "1.0.0",
//!   "desc": "有人发 /问好 就回一句",
//!   "mark": "问",
//!   "commands": [
//!     {
//!       "name": "问好",
//!       "aliases": ["hi", "打招呼"],
//!       "desc": "回一句问候",
//!       "usage": "/问好",
//!       "admin_only": false,
//!       "cooldown": 3,
//!       "reply": "你好，{name}！"
//!     }
//!   ],
//!   "keywords": [
//!     { "match": "早上好", "reply": "早啊 {name}" }
//!   ]
//! }
//! ```
//!
//! 回复模板占位符：`{name}` 昵称、`{uid}` QQ 号、`{group}` 会话号、`{self}` 本机号。
//!
//! 为什么用 `Box::leak`：框架的 `Cmd` 全是 `&'static str`（编译期常量），
//! 这里的命令却来自运行时文件。插件导入后不会卸载，泄漏这点字符串是可控的。

use super::*;
use serde_json::Value;

pub struct DeclPlugin {
    id: &'static str,
    name: &'static str,
    version: &'static str,
    desc: &'static str,
    mark: &'static str,
    cmds: &'static [Cmd],
    /// 与 cmds 一一对应的回复模板
    replies: Vec<String>,
    /// 关键词规则：(文本里包含即命中, 回复)
    keywords: Vec<(String, String)>,
    enabled: bool,
    cfg: Cfg,
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

impl DeclPlugin {
    pub fn from_json(text: &str) -> Result<DeclPlugin, String> {
        let v: Value =
            serde_json::from_str(text).map_err(|e| format!("JSON 解析失败：{e}"))?;
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };

        let id = s("id");
        if id.is_empty() {
            return Err("缺少 id".into());
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err("id 只能用小写字母、数字、- 和 _".into());
        }

        let name = {
            let n = s("name");
            if n.is_empty() { id.clone() } else { n }
        };
        let version = {
            let x = s("version");
            if x.is_empty() { "1.0.0".into() } else { x }
        };
        let desc = s("desc");
        let mark = {
            let x = s("mark");
            if x.is_empty() {
                name.chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "插".into())
            } else {
                x.chars().take(1).collect()
            }
        };

        let mut cmds: Vec<Cmd> = Vec::new();
        let mut replies: Vec<String> = Vec::new();
        if let Some(arr) = v.get("commands").and_then(|x| x.as_array()) {
            for item in arr {
                let cname = item
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                if cname.is_empty() {
                    continue;
                }
                let reply = item
                    .get("reply")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();

                let aliases: Vec<&'static str> = item
                    .get("aliases")
                    .and_then(|x| x.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str())
                            .map(|x| x.trim())
                            .filter(|x| !x.is_empty())
                            .map(leak)
                            .collect()
                    })
                    .unwrap_or_default();

                let usage = item
                    .get("usage")
                    .and_then(|x| x.as_str())
                    .map(|x| x.trim())
                    .filter(|x| !x.is_empty())
                    .map(leak)
                    .unwrap_or_else(|| leak(&format!("/{cname}")));

                let cdesc = item.get("desc").and_then(|x| x.as_str()).unwrap_or("");

                cmds.push(Cmd {
                    name: leak(cname),
                    aliases: Box::leak(aliases.into_boxed_slice()),
                    usage,
                    desc: leak(cdesc.trim()),
                    admin_only: item
                        .get("admin_only")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false),
                    cooldown: item.get("cooldown").and_then(|x| x.as_u64()).unwrap_or(0),
                });
                replies.push(reply);
            }
        }

        let mut keywords: Vec<(String, String)> = Vec::new();
        if let Some(arr) = v.get("keywords").and_then(|x| x.as_array()) {
            for item in arr {
                let k = item
                    .get("match")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                let r = item.get("reply").and_then(|x| x.as_str()).unwrap_or("");
                if !k.is_empty() {
                    keywords.push((k.to_string(), r.to_string()));
                }
            }
        }

        if cmds.is_empty() && keywords.is_empty() {
            return Err("插件里没有任何 commands 或 keywords".into());
        }

        Ok(DeclPlugin {
            id: leak(&id),
            name: leak(&name),
            version: leak(&version),
            desc: leak(&desc),
            mark: leak(&mark),
            cmds: Box::leak(cmds.into_boxed_slice()),
            replies,
            keywords,
            enabled: true,
            cfg: Cfg::default(),
        })
    }

    fn render(&self, tpl: &str, ctx: &MsgCtx) -> String {
        tpl.replace("{name}", &ctx.name)
            .replace("{uid}", &ctx.uid.to_string())
            .replace("{group}", &ctx.id.to_string())
            .replace("{self}", &ctx.self_id.to_string())
    }
}

impl Plugin for DeclPlugin {
    fn id(&self) -> &'static str {
        self.id
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn version(&self) -> &'static str {
        self.version
    }
    fn desc(&self) -> &'static str {
        self.desc
    }
    fn mark(&self) -> &'static str {
        self.mark
    }
    fn enabled(&self) -> bool {
        self.enabled
    }
    fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }
    fn commands(&self) -> &'static [Cmd] {
        self.cmds
    }
    fn on_command(&mut self, ctx: &MsgCtx, cmd: &str, _args: &str, _view: &HostView) -> Vec<Out> {
        let Some(i) = self.cmds.iter().position(|c| c.matches(cmd)) else {
            return vec![];
        };
        let tpl = self.replies.get(i).cloned().unwrap_or_default();
        if tpl.is_empty() {
            return vec![];
        }
        vec![Out::text(self.render(&tpl, ctx))]
    }
    fn on_message(&mut self, ctx: &MsgCtx, text: &str) -> Vec<Out> {
        for (k, r) in &self.keywords {
            if text.contains(k.as_str()) {
                let tpl = r.clone();
                return vec![Out::text(self.render(&tpl, ctx))];
            }
        }
        vec![]
    }
    fn cfg(&self) -> &Cfg {
        &self.cfg
    }
    fn cfg_mut(&mut self) -> &mut Cfg {
        &mut self.cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> MsgCtx {
        MsgCtx {
            mtype: "group",
            id: 123,
            uid: 456,
            name: "小明".into(),
            self_id: 639177056,
            mine: false,
            at_me: false,
            ats: vec![],
            images: vec![],
            card: String::new(),
            msg_id: "1".into(),
            is_admin: false,
        }
    }

    #[test]
    fn 解析命令与占位符() {
        let text = r#"{
            "id": "hello",
            "name": "问好",
            "commands": [{"name": "问好", "aliases": ["hi"], "reply": "你好，{name}（{uid}）"}]
        }"#;
        let mut p = DeclPlugin::from_json(text).unwrap();
        assert_eq!(p.id(), "hello");
        assert_eq!(p.commands().len(), 1);
        assert!(p.commands()[0].matches("hi"));
        let outs = p.on_command(&ctx(), "问好", "", &HostView { cmds: &[], last_image: None, chan: "" });
        match &outs[0] {
            Out::Msg(segs) => match &segs[0] {
                Segment::Text(t) => assert_eq!(t, "你好，小明（456）"),
                _ => panic!("应该是文本"),
            },
            _ => panic!("应该是消息"),
        }
    }

    #[test]
    fn 关键词命中() {
        let text = r#"{"id":"k","name":"K","keywords":[{"match":"早上好","reply":"早"}]}"#;
        let mut p = DeclPlugin::from_json(text).unwrap();
        assert_eq!(p.on_message(&ctx(), "大家早上好呀").len(), 1);
        assert_eq!(p.on_message(&ctx(), "晚安").len(), 0);
    }

    #[test]
    fn 坏包要报错() {
        assert!(DeclPlugin::from_json("{}").is_err());
        assert!(DeclPlugin::from_json(r#"{"id":"Bad Id"}"#).is_err());
        assert!(DeclPlugin::from_json(r#"{"id":"x"}"#).is_err());
    }
}
