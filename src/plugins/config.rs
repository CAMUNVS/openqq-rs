//! 插件配置：字段声明 → 自动表单。
//!
//! 每个插件实现 `fields()` 声明自己有哪些可配置项，`cfg()` 交出值容器；
//! 设置弹窗按 `Kind` 自动出控件，值统一存 JSON 标量，跟插件数据一起落盘
//! （`data/<id>.json` 的顶层键）。这样做的好处是加一个配置项只改一处声明，
//! 界面不用重画；旧配置文件里的同名字段（template / url 之类）能直接读进来。

// Float / Secret 等控件先备着，P1 接敏感项和小数参数时用
#![allow(dead_code)]

use cpui::Ui;
use serde_json::{Map, Value, json};

/// 控件类型。
#[derive(Clone, Copy)]
pub enum Kind {
    /// 单行文本
    Text,
    /// 多行文本（rows 行高）
    Multi { rows: u32 },
    /// 整数（带上下限）
    Int {
        min: i64,
        max: i64,
        unit: &'static str,
    },
    /// 小数
    Float {
        min: f64,
        max: f64,
        step: f64,
        unit: &'static str,
    },
    /// 开关
    Bool,
    /// 下拉（值存字符串，不在选项里就回落默认值）
    Select { opts: &'static [&'static str] },
    /// 滑块（整数）
    Slider {
        min: i64,
        max: i64,
        step: i64,
        unit: &'static str,
    },
    /// 密码（遮罩 + 可临时显示）
    Secret,
}

/// 默认值。`Cfg::ensure` 用它补齐缺失项。
#[derive(Clone, Copy)]
pub enum Def {
    S(&'static str),
    I(i64),
    F(f64),
    B(bool),
}

impl Def {
    fn value(self) -> Value {
        match self {
            Def::S(s) => json!(s),
            Def::I(i) => json!(i),
            Def::F(f) => json!(f),
            Def::B(b) => json!(b),
        }
    }

    fn text(self) -> String {
        match self {
            Def::S(s) => (*s).to_string(),
            Def::I(i) => i.to_string(),
            Def::F(f) => f.to_string(),
            Def::B(b) => b.to_string(),
        }
    }
}

/// 一个配置项。
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    /// 右侧灰色小字提示，留空就不显示
    pub hint: &'static str,
    pub kind: Kind,
    pub def: Def,
    /// 简易校验：返回 Some(提示) 就在控件下方画红字
    pub check: Option<fn(&str) -> Option<&'static str>>,
}

/// URL 校验：空 / 不以 http(s):// 开头都算不合法。
pub fn check_url(s: &str) -> Option<&'static str> {
    let t = s.trim();
    if t.is_empty() {
        return Some("地址不能为空");
    }
    if !(t.starts_with("http://") || t.starts_with("https://")) {
        return Some("要以 http:// 或 https:// 开头");
    }
    None
}

pub const fn text(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: &'static str,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Text,
        def: Def::S(def),
        check: None,
    }
}

/// 地址栏：除常规文本外，下方会提示格式问题。
pub const fn url(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: &'static str,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Text,
        def: Def::S(def),
        check: Some(check_url),
    }
}

pub const fn secret(key: &'static str, label: &'static str, hint: &'static str) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Secret,
        def: Def::S(""),
        check: None,
    }
}

pub const fn multi(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: &'static str,
    rows: u32,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Multi { rows },
        def: Def::S(def),
        check: None,
    }
}

pub const fn int(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: i64,
    min: i64,
    max: i64,
    unit: &'static str,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Int { min, max, unit },
        def: Def::I(def),
        check: None,
    }
}

pub const fn float(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: f64,
    min: f64,
    max: f64,
    step: f64,
    unit: &'static str,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Float {
            min,
            max,
            step,
            unit,
        },
        def: Def::F(def),
        check: None,
    }
}

pub const fn boolean(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: bool,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Bool,
        def: Def::B(def),
        check: None,
    }
}

pub const fn select(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: &'static str,
    opts: &'static [&'static str],
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Select { opts },
        def: Def::S(def),
        check: None,
    }
}

pub const fn slider(
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    def: i64,
    min: i64,
    max: i64,
    step: i64,
    unit: &'static str,
) -> Field {
    Field {
        key,
        label,
        hint,
        kind: Kind::Slider {
            min,
            max,
            step,
            unit,
        },
        def: Def::I(def),
        check: None,
    }
}

/// 命令别名分隔：逗号（中英）和空白都算。
pub fn split_alias(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| c == ',' || c == '，' || c.is_whitespace())
        .filter(|a| !a.is_empty())
}

/// 命令级覆盖，只记改过的项。
#[derive(Clone, Copy)]
pub struct CmdOv {
    /// 命令是否启用（默认启用）
    pub on: bool,
    /// 冷却秒数覆盖；None 表示用命令声明里的默认值
    pub cd: Option<u64>,
}

/// 一个插件的全部配置值（JSON 标量）。
/// 全局一层，另有按群覆盖的一层：读的时候先看当前群，没有就落回全局。
#[derive(Default, Clone, Debug)]
pub struct Cfg {
    map: Map<String, Value>,
    /// 群号 → 这个群单独改过的键
    by_group: std::collections::HashMap<i64, Map<String, Value>>,
    /// 当前读配置的群（0 表示全局）
    cur: std::cell::Cell<i64>,
}

impl Cfg {
    /// 切到某个群的视角：0 = 全局，其余按群号查覆盖。
    pub fn set_group(&self, g: i64) {
        self.cur.set(g);
    }

    pub fn group(&self) -> i64 {
        self.cur.get()
    }

    /// 当前群的生效值：群覆盖优先，其次全局。
    fn raw(&self, key: &str) -> Option<&Value> {
        let g = self.cur.get();
        if g != 0 {
            if let Some(m) = self.by_group.get(&g) {
                if let Some(v) = m.get(key) {
                    return Some(v);
                }
            }
        }
        self.map.get(key)
    }

    /// 按声明补齐缺失项；已有值不动。
    /// 默认值非空、而存盘里是空串的，按"用户清空"处理也回落到默认——
    /// 模板类字段（欢迎语、退群文案）空着没法用，回落比显示空框清楚。
    pub fn ensure(&mut self, fields: &[Field]) {
        for f in fields {
            let def = f.def.value();
            match self.map.get(f.key) {
                None => {
                    self.map.insert(f.key.to_string(), def);
                }
                Some(Value::String(s)) if s.trim().is_empty() && !f.def.text().is_empty() => {
                    self.map.insert(f.key.to_string(), def);
                }
                _ => {}
            }
        }
    }

    pub fn s(&self, key: &str) -> &str {
        self.raw(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn i(&self, key: &str) -> i64 {
        self.raw(key).and_then(Value::as_i64).unwrap_or(0)
    }

    pub fn f(&self, key: &str) -> f64 {
        self.raw(key).and_then(Value::as_f64).unwrap_or(0.0)
    }

    pub fn b(&self, key: &str) -> bool {
        self.raw(key).and_then(Value::as_bool).unwrap_or(false)
    }

    /// 写值：在群视角下写进该群的覆盖层，全局视角写进全局。
    pub fn set(&mut self, key: &str, v: Value) {
        let g = self.cur.get();
        if g != 0 {
            self.by_group
                .entry(g)
                .or_default()
                .insert(key.to_string(), v);
        } else {
            self.map.insert(key.to_string(), v);
        }
    }

    /// 删掉一个键（迁移旧字段用）。
    pub fn remove(&mut self, key: &str) {
        let g = self.cur.get();
        if g != 0 {
            if let Some(m) = self.by_group.get_mut(&g) {
                m.remove(key);
                if m.is_empty() {
                    self.by_group.remove(&g);
                }
            }
        } else {
            self.map.remove(key);
        }
    }

    /// 这个群有没有单独覆盖过东西。
    pub fn group_touched(&self, g: i64) -> bool {
        self.by_group
            .get(&g)
            .map(|m| !m.is_empty())
            .unwrap_or(false)
    }

    /// 读某个群层上的任意值（列表配置也走这里）。
    pub fn group_value(&self, g: i64, key: &str) -> Option<&Value> {
        self.by_group.get(&g).and_then(|m| m.get(key))
    }

    /// 写某个群层上的任意值（列表配置也走这里）。
    pub fn set_group_value(&mut self, g: i64, key: &str, v: Value) {
        self.by_group
            .entry(g)
            .or_default()
            .insert(key.to_string(), v);
    }

    /// 删掉某个群层上的键。
    pub fn remove_group_value(&mut self, g: i64, key: &str) {
        if let Some(m) = self.by_group.get_mut(&g) {
            m.remove(key);
            if m.is_empty() {
                self.by_group.remove(&g);
            }
        }
    }

    /// 丢掉某个群的全部覆盖（回到继承全局）。
    pub fn clear_group(&mut self, g: i64) {
        self.by_group.remove(&g);
    }

    /// 有覆盖的群号，升序。
    pub fn overridden_groups(&self) -> Vec<i64> {
        let mut v: Vec<i64> = self
            .by_group
            .iter()
            .filter(|(_, m)| !m.is_empty())
            .map(|(g, _)| *g)
            .collect();
        v.sort_unstable();
        v
    }

    /// 清空后按声明重建（恢复默认）。
    pub fn reset(&mut self, fields: &[Field]) {
        self.map.clear();
        self.by_group.clear();
        self.cur.set(0);
        self.ensure(fields);
    }

    /// 从落盘数据里吸收所有标量键：数组 / 对象是插件自己的数据结构，跳过。
    /// `by_group` 例外，它是框架自己的群级覆盖层；群层里除了标量，也允许
    /// 列表型的覆盖（关键词规则 / 欢迎语模板 / 图源）。
    pub fn absorb(&mut self, v: &Value) {
        let Some(m) = v.as_object() else { return };
        for (k, val) in m {
            if k == "by_group" {
                if let Some(gm) = val.as_object() {
                    for (gid, gv) in gm {
                        let Ok(id) = gid.parse::<i64>() else { continue };
                        let Some(inner) = gv.as_object() else {
                            continue;
                        };
                        let mut kv = Map::new();
                        for (kk, vv) in inner {
                            if vv.is_string() || vv.is_number() || vv.is_boolean() || vv.is_array()
                            {
                                kv.insert(kk.clone(), vv.clone());
                            }
                        }
                        if !kv.is_empty() {
                            self.by_group.insert(id, kv);
                        }
                    }
                }
                continue;
            }
            if val.is_string() || val.is_number() || val.is_boolean() {
                self.map.insert(k.clone(), val.clone());
            }
        }
    }

    /// 把配置写进落盘对象（与插件自己的数据并列）。
    pub fn merge_into(&self, v: &mut Value) {
        if let Some(m) = v.as_object_mut() {
            for (k, val) in &self.map {
                m.insert(k.clone(), val.clone());
            }
            if self.by_group.is_empty() {
                m.remove("by_group");
            } else {
                let mut all = Map::new();
                for (g, kv) in &self.by_group {
                    if kv.is_empty() {
                        continue;
                    }
                    let mut one = Map::new();
                    for (k, val) in kv {
                        one.insert(k.clone(), val.clone());
                    }
                    all.insert(g.to_string(), Value::Object(one));
                }
                if all.is_empty() {
                    m.remove("by_group");
                } else {
                    m.insert("by_group".to_string(), Value::Object(all));
                }
            }
        }
    }

    /// 命令级覆盖读出来。缺省一律沿用命令声明里的值。
    pub fn cmd_ov(&self, name: &str) -> CmdOv {
        let on = match self.raw(&format!("cmd.{name}.on")) {
            Some(v) => v.as_bool().unwrap_or(true),
            None => true,
        };
        let cd = self
            .raw(&format!("cmd.{name}.cd"))
            .and_then(Value::as_i64)
            .filter(|v| *v >= 0)
            .map(|v| v as u64);
        CmdOv { on, cd }
    }

    /// 某个命令的自定义别名（原始字符串，逗号分隔）。
    pub fn cmd_alias(&self, name: &str) -> &str {
        self.s(&format!("cmd.{name}.alias"))
    }

    /// 反查：这段输入是不是某个命令的自定义别名。群覆盖层优先。
    pub fn cmd_alias_hit(&self, input: &str) -> Option<String> {
        let g = self.cur.get();
        let ov = if g != 0 { self.by_group.get(&g) } else { None };
        for layer in [ov, Some(&self.map)].into_iter().flatten() {
            for (k, v) in layer {
                let Some(rest) = k.strip_prefix("cmd.") else {
                    continue;
                };
                let Some(name) = rest.strip_suffix(".alias") else {
                    continue;
                };
                let Some(s) = v.as_str() else { continue };
                if split_alias(s).any(|a| a.eq_ignore_ascii_case(input)) {
                    return Some(name.to_string());
                }
            }
        }
        None
    }

    /// 某个值是否在给定选项里；不在就回落默认值（防止手改配置写错）。
    pub fn pick(&self, key: &str, opts: &[&str], def: &str) -> String {
        let cur = self.s(key);
        if opts.iter().any(|o| *o == cur) {
            cur.to_string()
        } else {
            def.to_string()
        }
    }
}

// ================= 行列表（条目模板组） =================

/// 列表中的一行：若干单元格，`on` 是这一条的开关。
/// 群级覆盖层直接按这个结构存（全局层另有各自的旧格式，见各插件 save/load）。
#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub cells: Vec<String>,
    pub on: bool,
}

impl Row {
    pub fn new(cells: &[&str]) -> Self {
        Self {
            cells: cells.iter().map(|s| s.to_string()).collect(),
            on: true,
        }
    }

    pub fn cell(&self, i: usize) -> &str {
        self.cells.get(i).map(String::as_str).unwrap_or("")
    }
}

/// 行列表的外观配置。
pub struct ListSpec {
    /// 每列的表头（也用作输入框占位符）
    pub cols: &'static [&'static str],
    /// 是否显示单条开关
    pub toggle: bool,
    /// 新增行的初始单元格
    pub blank: &'static [&'static str],
    pub add_label: &'static str,
    /// 至少保留几行（删除按钮到底线后不再生效）
    pub keep: usize,
}

enum RowAct {
    Up,
    Down,
    Del,
}

/// 画一个可增删改排序的行列表，返回是否有改动。
///
/// 单元格直接改 `Row.cells`，每帧回写；按钮动作先记下来，遍历完再执行——
/// 遍历中不能借 `rows` 做 swap/remove。
pub fn rows_ui(ui: &mut Ui<'_>, rows: &mut Vec<Row>, spec: &ListSpec) -> bool {
    let mut changed = false;

    if !spec.cols.is_empty() {
        ui.row().w_fill().gap(6).children(|ui| {
            ui.text("").w(16); // 行号列
            for c in spec.cols {
                ui.text(*c).text_sm().muted().w_fill();
            }
            // 右侧开关 / 按钮区占位，让表头和输入框对齐
            ui.text("").w(if spec.toggle { 150.0 } else { 104.0 });
        });
    }

    let n = rows.len();
    let mut act: Option<(usize, RowAct)> = None;
    for (i, row) in rows.iter_mut().enumerate() {
        let mut edited = false;
        ui.row().w_fill().gap(6).children(|ui| {
            ui.text(format!("{}", i + 1)).text_sm().muted().w(16);
            for cell in row.cells.iter_mut() {
                if ui.text_input(cell).w_fill().changed() {
                    edited = true;
                }
            }
            if spec.toggle && ui.switch(&mut row.on, "").changed() {
                edited = true;
            }
            // 三个按钮位固定占宽，缺哪个补空位，保证每行输入框等宽
            if i > 0 {
                if ui.button("↑").ghost().clicked() {
                    act = Some((i, RowAct::Up));
                }
            } else {
                ui.text("").w(30.0);
            }
            if i + 1 < n {
                if ui.button("↓").ghost().clicked() {
                    act = Some((i, RowAct::Down));
                }
            } else {
                ui.text("").w(30.0);
            }
            if ui.button("✕").ghost().clicked() {
                act = Some((i, RowAct::Del));
            }
        });
        changed |= edited;
    }

    let mut add = false;
    ui.row().w_fill().gap(8).children(|ui| {
        if ui.button(spec.add_label).primary().clicked() {
            add = true;
        }
        ui.text(format!("共 {} 条", rows.len())).text_sm().muted();
    });

    match act {
        Some((i, RowAct::Up)) => {
            rows.swap(i, i - 1);
            changed = true;
        }
        Some((i, RowAct::Down)) => {
            rows.swap(i, i + 1);
            changed = true;
        }
        Some((i, RowAct::Del)) => {
            if rows.len() > spec.keep {
                rows.remove(i);
                changed = true;
            }
        }
        None => {}
    }
    if add {
        rows.push(Row::new(spec.blank));
        changed = true;
    }
    changed
}

fn label_row(ui: &mut Ui<'_>, f: &Field) {
    ui.row().w_fill().gap(8).children(|ui| {
        ui.text(f.label).text_sm();
        if !f.hint.is_empty() {
            ui.spacer();
            ui.text(f.hint).text_sm().muted();
        }
    });
}

/// 有 `check` 的字段，值不合法时在下方画一行红字。
fn check_row(ui: &mut Ui<'_>, f: &Field, value: &str) {
    if let Some(check) = f.check {
        if let Some(msg) = check(value) {
            let danger = ui.theme().danger;
            ui.text(msg).text_sm().text_color(danger);
        }
    }
}

/// 画一组配置项，返回是否有值被改动。
pub fn form(ui: &mut Ui<'_>, cfg: &mut Cfg, fields: &[Field]) -> bool {
    let mut changed = false;
    for f in fields {
        // 开关自带文字，单独一行更紧凑
        if let Kind::Bool = f.kind {
            let mut on = cfg.b(f.key);
            if ui.switch(&mut on, f.label).changed() {
                cfg.set(f.key, json!(on));
                changed = true;
            }
            if !f.hint.is_empty() {
                ui.text(f.hint).text_sm().muted();
            }
            continue;
        }

        ui.column().w_fill().gap(4).children(|ui| {
            label_row(ui, f);
            match f.kind {
                Kind::Text | Kind::Secret => {
                    let mut s = cfg.s(f.key).to_string();
                    let mut input = ui.text_input(&mut s).w_fill();
                    if matches!(f.kind, Kind::Secret) {
                        input = input.password().revealable();
                    }
                    if input.changed() {
                        cfg.set(f.key, json!(s));
                        changed = true;
                    }
                    if matches!(f.kind, Kind::Secret) && !f.hint.is_empty() {
                        ui.text(f.hint).text_sm().muted();
                    }
                    check_row(ui, f, &s);
                }
                Kind::Multi { rows } => {
                    let mut s = cfg.s(f.key).to_string();
                    if ui.text_input(&mut s).multiline(rows).w_fill().changed() {
                        cfg.set(f.key, json!(s));
                        changed = true;
                    }
                    check_row(ui, f, &s);
                }
                Kind::Int { min, max, unit } => {
                    let mut n = cfg.i(f.key).clamp(min, max);
                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui.number_input(&mut n, min..=max).step(1).w(120).changed() {
                            cfg.set(f.key, json!(n));
                            changed = true;
                        }
                        if !unit.is_empty() {
                            ui.text(unit).text_sm().muted();
                        }
                    });
                }
                Kind::Float {
                    min,
                    max,
                    step,
                    unit,
                } => {
                    let mut v = cfg.f(f.key).clamp(min, max);
                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui
                            .number_input(&mut v, min..=max)
                            .step(step)
                            .decimals(2)
                            .w(120)
                            .changed()
                        {
                            cfg.set(f.key, json!(v));
                            changed = true;
                        }
                        if !unit.is_empty() {
                            ui.text(unit).text_sm().muted();
                        }
                    });
                }
                Kind::Select { opts } => {
                    let pairs: Vec<(String, String)> = opts
                        .iter()
                        .map(|o| (o.to_string(), o.to_string()))
                        .collect();
                    let mut cur = cfg.pick(f.key, opts, &f.def.text());
                    if ui.select(&mut cur, &pairs).w_fill().changed() {
                        cfg.set(f.key, json!(cur));
                        changed = true;
                    }
                }
                Kind::Slider {
                    min,
                    max,
                    step,
                    unit,
                } => {
                    let mut n = cfg.i(f.key).clamp(min, max);
                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui.slider(&mut n, min..=max).step(step).changed() {
                            cfg.set(f.key, json!(n));
                            changed = true;
                        }
                        ui.text(format!("{n}{unit}")).text_sm().muted();
                    });
                }
                Kind::Bool => {}
            }
        });
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 命令级覆盖缺省沿用声明() {
        let cfg = Cfg::default();
        let ov = cfg.cmd_ov("签到");
        assert!(ov.on);
        assert!(ov.cd.is_none());
        assert_eq!(cfg.cmd_alias("签到"), "");
    }

    #[test]
    fn 命令级覆盖读得回来() {
        let mut cfg = Cfg::default();
        cfg.set("cmd.回复.on", json!(false));
        cfg.set("cmd.回复.cd", json!(5));
        cfg.set("cmd.回复.alias", json!("huifu, hf"));
        let ov = cfg.cmd_ov("回复");
        assert!(!ov.on);
        assert_eq!(ov.cd, Some(5));
        assert_eq!(cfg.cmd_alias("回复"), "huifu, hf");
    }

    #[test]
    fn 负冷却是无效值当没配() {
        let mut cfg = Cfg::default();
        cfg.set("cmd.回复.cd", json!(-1));
        assert!(cfg.cmd_ov("回复").cd.is_none());
    }

    #[test]
    fn 别名反查支持大小写和多种分隔() {
        let mut cfg = Cfg::default();
        cfg.set("cmd.回复.alias", json!("huifu，HF hf"));
        assert_eq!(cfg.cmd_alias_hit("huifu").as_deref(), Some("回复"));
        assert_eq!(cfg.cmd_alias_hit("HF").as_deref(), Some("回复"));
        assert_eq!(cfg.cmd_alias_hit("hf").as_deref(), Some("回复"));
        assert!(cfg.cmd_alias_hit("别的").is_none());
    }

    #[test]
    fn 重置把命令键也清掉() {
        let mut cfg = Cfg::default();
        cfg.set("cmd.回复.on", json!(false));
        cfg.reset(&[]);
        assert!(cfg.cmd_ov("回复").on);
    }

    #[test]
    fn 群覆盖优先于全局() {
        let mut cfg = Cfg::default();
        cfg.set("cooldown", json!(5));
        cfg.set_group(20002);
        // 这个群还没覆盖，读到的是全局值
        assert_eq!(cfg.i("cooldown"), 5);
        cfg.set("cooldown", json!(30));
        assert_eq!(cfg.i("cooldown"), 30);
        // 换个群又回到全局
        cfg.set_group(20003);
        assert_eq!(cfg.i("cooldown"), 5);
        cfg.set_group(0);
        assert_eq!(cfg.i("cooldown"), 5);
    }

    #[test]
    fn 群覆盖写盘再读回() {
        let mut cfg = Cfg::default();
        cfg.set("cooldown", json!(5));
        cfg.set_group(20002);
        cfg.set("cooldown", json!(30));
        cfg.set("cmd.回复.on", json!(false));
        let mut doc = json!({"rules": []});
        cfg.merge_into(&mut doc);
        assert_eq!(doc["by_group"]["20002"]["cooldown"], json!(30));
        // 全局层没被污染
        assert_eq!(doc["cooldown"], json!(5));

        let mut back = Cfg::default();
        back.absorb(&doc);
        back.set_group(20002);
        assert_eq!(back.i("cooldown"), 30);
        assert!(!back.cmd_ov("回复").on);
        back.set_group(20003);
        // 这个群没覆盖，读到的是全局的 5
        assert_eq!(back.i("cooldown"), 5);
        assert!(back.cmd_ov("回复").on);
    }

    #[test]
    fn 清除群覆盖后回落全局() {
        let mut cfg = Cfg::default();
        cfg.set("cooldown", json!(5));
        cfg.set_group(20002);
        cfg.set("cooldown", json!(30));
        assert!(cfg.group_touched(20002));
        assert_eq!(cfg.overridden_groups(), vec![20002]);
        cfg.clear_group(20002);
        assert!(!cfg.group_touched(20002));
        assert_eq!(cfg.i("cooldown"), 5);
        assert!(cfg.overridden_groups().is_empty());
    }

    #[test]
    fn 命令别名也跟着群走() {
        let mut cfg = Cfg::default();
        cfg.set_group(20002);
        cfg.set("cmd.回复.alias", json!("hf"));
        assert_eq!(cfg.cmd_alias_hit("hf").as_deref(), Some("回复"));
        cfg.set_group(20003);
        assert!(cfg.cmd_alias_hit("hf").is_none());
    }

    #[test]
    fn 重置把群覆盖一起清掉() {
        let mut cfg = Cfg::default();
        cfg.set_group(20002);
        cfg.set("cooldown", json!(30));
        cfg.reset(&[]);
        assert!(cfg.overridden_groups().is_empty());
        assert_eq!(cfg.group(), 0);
    }
}
