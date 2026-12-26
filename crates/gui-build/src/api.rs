// SPDX-License-Identifier: GPL-3.0-or-later
//! What the app sees of the interface, as Rust code: the windows, the
//! globals with their properties and callbacks, and the structs they use.

use crate::design::Member;
use crate::encode::Encoder;
use crate::ir::Id;
use crate::parse::Access;
use crate::types::Type;
use std::collections::BTreeMap;
use std::fmt::Write;

/// Structs by name, with their fields in alphabetical order.
type Structs = BTreeMap<String, Vec<(String, Type)>>;

fn name(s: &str) -> String {
    s.replace('-', "_")
}

/// `type` is a word of the language, `r#type` is not.
fn field(s: &str) -> String {
    const WORDS: [&str; 12] = ["as", "box", "const", "enum", "fn", "in", "loop", "mod", "move", "ref", "type", "use"];
    let s = name(s);
    if WORDS.contains(&s.as_str()) { format!("r#{s}") } else { s }
}

/// The Rust type of a type of the design; its structs are noted.
fn rust(ty: &Type, all: &mut Structs) -> String {
    match ty {
        Type::Void => "()".into(),
        Type::Int => "i32".into(),
        Type::Duration => "i64".into(),
        Type::Bool => "bool".into(),
        Type::String => "gui::SharedText".into(),
        Type::Color => "gui::Color".into(),
        Type::Brush => "gui::Brush".into(),
        Type::Image => "gui::Image".into(),
        Type::Array(of) => format!("gui::AnyRows<{}>", rust(of, all)),
        Type::Struct(s) if !s.name.is_empty() => {
            let n = name(s.name);
            if !all.contains_key(&n) {
                all.insert(n.clone(), Vec::new());
                for (_, t) in &s.fields {
                    rust(t, all);
                }
                all.insert(n.clone(), s.fields.iter().map(|(f, t)| (f.to_string(), t.clone())).collect());
            }
            n
        }
        t if t.is_number() => "f32".into(),
        t => panic!("the app sees a {t}"),
    }
}

/// Getters, setters and callbacks.
fn members(out: &mut String, e: &mut Encoder, all: &mut Structs, node: Id) {
    let d = e.d;
    for (key, m) in d.public(node) {
        let n = name(key);
        let mut takes = |types: Vec<&Type>, back: &Type| {
            let types: Vec<String> = types.iter().map(|t| rust(t, all)).collect();
            let list: String = types.iter().enumerate().map(|(i, t)| format!(", a{i}: {t}")).collect();
            let values: Vec<String> = (0..types.len()).map(|i| format!("gui::Slot::into_value(a{i})")).collect();
            (types, list, values.join(", "), rust(back, all))
        };
        match m {
            Member::Function(f) => {
                let (inst, code) = e.function_place(*f);
                let f = &d.functions[*f as usize];
                let (_, list, values, back) = takes(f.args.iter().map(|a| &a.1).collect(), &f.result);
                writeln!(
                    out,
                    "    pub fn invoke_{n}(&self{list}) -> {back} {{ self.0.run({inst}, {code}, &[{values}]) }}"
                )
                .unwrap();
            }
            Member::Prop(p) => {
                let s = e.slot(*p);
                let p = d.prop(*p);
                let Type::Callback(f) = &p.ty else {
                    let t = rust(&p.ty, all);
                    writeln!(out, "    pub fn get_{n}(&self) -> {t} {{ self.0.get({s}) }}").unwrap();
                    if p.access != Access::Shown {
                        writeln!(out, "    pub fn set_{n}(&self, value: {t}) {{ self.0.set({s}, value) }}").unwrap();
                    }
                    continue;
                };
                let (types, list, values, back) = takes(f.args.iter().collect(), &f.result);
                writeln!(out, "    pub fn invoke_{n}(&self{list}) -> {back} {{ self.0.call({s}, &[{values}]) }}")
                    .unwrap();
                let given: Vec<String> = (0..types.len()).map(|i| format!("gui::api::arg(a, {i})")).collect();
                writeln!(
                    out,
                    "    pub fn on_{n}(&self, mut f: impl FnMut({}) -> {back} + 'static) {{ self.0.on({s}, move |{}| f({})) }}",
                    types.join(", "),
                    if types.is_empty() { "_" } else { "a" },
                    given.join(", "),
                )
                .unwrap();
            }
        }
    }
}

pub fn generate(e: &mut Encoder) -> String {
    let d = e.d;
    let mut all = Structs::new();
    let mut out = String::new();
    let windows: Vec<String> = d.windows.iter().map(|w| name(w.0)).collect();
    for (i, (_, tree)) in d.windows.iter().enumerate() {
        let w = &windows[i];
        writeln!(out, "gui::window!({w}, {i});\n#[allow(dead_code)]\nimpl {w} {{").unwrap();
        members(&mut out, e, &mut all, d.trees[*tree as usize].root);
        writeln!(out, "}}").unwrap();
    }
    let mut globals: Vec<_> = d.globals.iter().enumerate().filter(|g| g.1.exported).collect();
    globals.sort_by_key(|g| e.global_at[g.0]);
    for (i, g) in globals {
        let (n, number) = (name(g.name), e.global_at[i]);
        writeln!(out, "gui::global!({n}, {number}, [{}]);", windows.join(", ")).unwrap();
        writeln!(out, "#[allow(dead_code)]\nimpl {n}<'_> {{").unwrap();
        members(&mut out, e, &mut all, g.node);
        writeln!(out, "}}").unwrap();
    }
    let mut types = String::new();
    for (n, fields) in &all.clone() {
        writeln!(types, "#[derive(Clone, PartialEq, Default, Debug)]\npub struct {n} {{").unwrap();
        for (f, t) in fields {
            writeln!(types, "    pub {}: {},", field(f), rust(t, &mut all)).unwrap();
        }
        let names: Vec<String> = fields.iter().map(|(f, _)| field(f)).collect();
        writeln!(types, "}}\ngui::fields!({n} {{ {} }});", names.join(", ")).unwrap();
    }
    types + &out
}
