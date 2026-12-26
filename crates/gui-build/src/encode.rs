// SPDX-License-Identifier: GPL-3.0-or-later
//! Writes a design as the words sonkore-gui reads (see `defs`).
//!
//! Arithmetic is in 64 bits, and in 32 when it is stored.

use crate::defs::*;
use crate::design::{Design, Home};
use crate::ir::{Cell, Cells, Expr, Id};
use crate::resolve::default;
use crate::simplify::Plan;
use crate::types::{Base, Type};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How a number is kept in Rust.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Num {
    F64,
    F32,
    I32,
    I64,
    Other,
}

fn num_type(ty: &Type) -> Num {
    match ty {
        Type::Int => Num::I32,
        Type::Duration => Num::I64,
        t if t.is_number() => Num::F32,
        _ => Num::Other,
    }
}

fn slot_kind(ty: &Type) -> u32 {
    match ty {
        Type::Bool => kind::BOOL,
        Type::String => kind::STR,
        Type::Color | Type::Brush => kind::COLOR,
        Type::Image => kind::IMAGE,
        Type::Room => kind::ROOM,
        Type::Array(_) | Type::Model => kind::MODEL,
        Type::Places => kind::PLACES,
        Type::Callback(_) => kind::CALLBACK,
        Type::Path => kind::PATH,
        Type::Enum(_) => kind::NUM,
        t if t.is_number() => kind::NUM,
        _ => kind::OTHER,
    }
}

/// Where some code runs: its tree or global, and the instance its slots are
/// counted from.
#[derive(Clone, Copy)]
struct Place {
    home: Home,
    inst: Id,
}

/// What is being written: an expression and its locals.
#[derive(Default)]
struct Code {
    words: Vec<u32>,
    locals: HashMap<Id, (u32, Num)>,
    count: u32,
}

impl Code {
    fn op(&mut self, op: u32, a: u32) {
        assert!(a < 1 << 24, "operand too large");
        self.words.push(op | a << 8);
    }
    fn declare(&mut self, i: Id, num: Num) -> u32 {
        let at = self.count;
        self.count += 1;
        self.locals.insert(i, (at, num));
        at
    }
}

/// A function: where it runs, if it matters, and its code.
#[derive(Clone, Copy)]
struct Ready {
    inst: Option<Id>,
    code: u32,
}

pub struct Encoder<'a> {
    pub d: &'a Design,
    pub plan: &'a Plan,
    pub unit: Unit,
    pub resources: Vec<PathBuf>,
    code_at: HashMap<Vec<u32>, u32>,
    number_at: HashMap<u64, u32>,
    string_at: HashMap<String, u32>,
    room_at: HashMap<[u32; 4], u32>,
    image_at: HashMap<u32, u32>,
    text_at: HashMap<u32, u32>,
    texts: Vec<u32>,
    /// The number of each global in the file.
    pub global_at: Vec<u32>,
    /// The place of each group of properties in its instance.
    offset: Vec<u32>,
    /// The groups each kind of instance has, in their order.
    slots: HashMap<(u32, u32), Vec<u32>>,
    /// The same for the elements some code asks something of.
    item_offset: HashMap<((u32, u32), (u32, &'static str)), u32>,
    item_count: HashMap<(u32, u32), u32>,
    prop_at: HashMap<(u32, Id), Id>,
    reps_of: HashMap<Id, Vec<Id>>,
    popups_of: HashMap<Id, Vec<Id>>,
    /// Of each instance: its number in its tree and where its things start.
    number: Vec<u32>,
    at: Vec<InstDef>,
    depth: Vec<u32>,
    rep_at: Vec<u32>,
    popup_at: Vec<u32>,
    /// The instance the trees inside see their properties from.
    up: Vec<Option<Id>>,
    /// The instance a function, and the animation of a property, run in.
    runs: HashMap<(bool, Id), Option<Id>>,
    functions: HashMap<Id, Ready>,
    motions: HashMap<Id, Ready>,
    tree_at: HashMap<Vec<u32>, u32>,
    trees: Vec<u32>,
}

pub struct Encoded {
    pub words: Vec<u32>,
    /// The Rust code for the app.
    pub api: String,
    /// The files with each resource.
    pub resources: Vec<PathBuf>,
}

impl<'a> Encoder<'a> {
    pub fn new(d: &'a Design, plan: &'a Plan) -> Self {
        let insts = d.insts.len();
        let mut depth = vec![0; insts];
        for i in 0..insts {
            // The one around is always made before.
            if let Some(p) = d.insts[i].parent.filter(|p| d.inst(*p).home == d.insts[i].home) {
                depth[i] = depth[p as usize] + 1;
            }
        }
        Self {
            d,
            plan,
            unit: Unit::default(),
            resources: Vec::new(),
            code_at: HashMap::new(),
            number_at: HashMap::new(),
            string_at: HashMap::new(),
            room_at: HashMap::new(),
            image_at: HashMap::new(),
            text_at: HashMap::new(),
            texts: Vec::new(),
            global_at: Vec::new(),
            offset: Vec::new(),
            slots: HashMap::new(),
            item_offset: HashMap::new(),
            item_count: HashMap::new(),
            prop_at: HashMap::new(),
            reps_of: HashMap::new(),
            popups_of: HashMap::new(),
            number: vec![0; insts],
            at: vec![InstDef::default(); insts],
            depth,
            rep_at: vec![NONE; d.reps.len()],
            popup_at: vec![NONE; d.popups.len()],
            up: vec![None; d.trees.len()],
            runs: HashMap::new(),
            functions: HashMap::new(),
            motions: HashMap::new(),
            tree_at: HashMap::new(),
            trees: Vec::new(),
        }
    }

    pub fn encode(&mut self) -> Encoded {
        self.code(&[0, op::VOID]); // address 0: nothing
        let mut order: Vec<usize> = (0..self.d.globals.len()).collect();
        order.sort_by_key(|g| (!self.d.globals[*g].exported, self.d.globals[*g].name));
        self.global_at = vec![0; order.len()];
        for (i, g) in order.iter().enumerate() {
            self.global_at[*g] = i as u32;
        }
        self.places();
        self.look();
        for g in order {
            self.global(g);
        }
        let mut words = Vec::new();
        for (_, t) in &self.d.windows {
            let t = self.tree(*t, &mut words);
            self.unit.windows.push(t);
        }
        for f in &self.d.fonts {
            self.unit.fonts.push(self.resources.len() as u32);
            self.resources.push(f.clone());
        }
        self.unit.languages = self.d.texts.languages();
        let all = self.d.texts.all();
        self.unit.texts = self.texts.iter().map(|t| all[*t as usize].clone()).collect();
        let api = crate::api::generate(self);
        self.unit.trees = std::mem::take(&mut self.trees);
        let mut out = Vec::new();
        self.unit.put(&mut out);
        let start = out.len() as u32;
        out.insert(0, start + 1);
        out.extend(words);
        Encoded { words: out, api, resources: std::mem::take(&mut self.resources) }
    }

    // --- Where everything is ------------------------------------------------------------

    fn live(&self) -> Vec<Id> {
        (0..self.d.trees.len() as Id).filter(|t| self.plan.trees[*t as usize]).collect()
    }

    fn places(&mut self) {
        let (d, plan) = (self.d, self.plan);
        self.offset = vec![NONE; plan.members.len()];
        for (g, all) in plan.members.iter().enumerate().filter(|g| plan.needed[g.0]) {
            let kind = d.inst(d.prop(all[0]).inst).kind;
            self.slots.entry(kind).or_default().push(g as u32);
            for p in all {
                self.prop_at.insert((g as u32, d.prop(*p).inst), *p);
            }
        }
        for list in self.slots.values_mut() {
            list.sort_by_key(|g| d.prop(plan.members[*g as usize][0]).key);
            for (i, g) in list.iter().enumerate() {
                self.offset[*g as usize] = i as u32;
            }
        }
        let live = self.live();
        // Elements that are asked something, in every instance alike.
        let mut asked: Vec<Id> = Vec::new();
        self.each_code(&live, &mut |_, _, e| {
            e.walk(&mut |e| match e {
                Expr::Item(_, n, ..) => asked.push(*n),
                Expr::Show(p) => asked.push(d.popups[*p as usize].anchor),
                _ => {}
            })
        });
        let mut items: Vec<_> = asked
            .iter()
            .map(|n| {
                let n = d.node(*n);
                (d.inst(n.inst).kind, (n.number, n.part))
            })
            .collect();
        items.sort();
        items.dedup();
        for (kind, item) in items {
            let count = self.item_count.entry(kind).or_default();
            self.item_offset.insert((kind, item), *count);
            *count += 1;
        }
        for t in &live {
            for n in d.nodes_of(*t) {
                let x = d.node(n);
                if x.base == Base::Repeater && !d.never(n) {
                    self.reps_of.entry(x.inst).or_default().push(x.which);
                }
            }
        }
        for list in self.reps_of.values_mut() {
            list.sort_by_key(|r| d.node(d.reps[*r as usize].node).number);
        }
        for (i, p) in d.popups.iter().enumerate() {
            self.popups_of.entry(p.inst).or_default().push(i as Id);
        }
        for t in live {
            let mut next = InstDef::default();
            for (n, i) in d.insts_of(t).into_iter().enumerate() {
                let kind = d.inst(i).kind;
                self.number[i as usize] = n as u32;
                self.at[i as usize] = next.clone();
                let reps = self.reps_of.get(&i).map_or(&[][..], |r| r);
                for (k, r) in reps.iter().enumerate() {
                    self.rep_at[*r as usize] = next.reps + k as u32;
                }
                let popups = self.popups_of.get(&i).map_or(&[][..], |r| r);
                for (k, p) in popups.iter().enumerate() {
                    self.popup_at[*p as usize] = next.popups + k as u32;
                }
                next.slots += (self.slots.get(&kind).map_or(0, |s| s.len()) + reps.len()) as u32;
                next.items += self.item_count.get(&kind).copied().unwrap_or(0);
                next.reps += reps.len() as u32;
                next.popups += popups.len() as u32;
            }
        }
    }

    /// Every expression that is written, the tree it is in and, for the
    /// models, the repeater.
    fn each_code(&self, live: &[Id], f: &mut dyn FnMut(Home, Option<Id>, &'a Expr)) {
        let d = self.d;
        for (i, p) in d.props.iter().enumerate() {
            if self.plan.is_needed(i as Id) {
                let home = d.inst(p.inst).home;
                if let Home::Tree(t) = home {
                    if !self.plan.trees[t as usize] {
                        continue;
                    }
                }
                p.value.iter().chain(&p.motion).for_each(|e| f(home, None, e));
            }
        }
        for x in &d.functions {
            let home = d.inst(x.inst).home;
            let used = !matches!(home, Home::Tree(t) if !self.plan.trees[t as usize]);
            x.value.iter().filter(|_| used).for_each(|e| f(home, None, e));
        }
        for g in &d.globals {
            let inst = d.inst(d.node(g.node).inst);
            inst.inits.iter().for_each(|x| f(inst.home, None, &x.1));
            inst.changes.iter().for_each(|x| f(inst.home, None, &x.2));
        }
        for t in live {
            let home = Home::Tree(*t);
            for n in d.nodes_of(*t) {
                let x = d.node(n);
                x.rect.iter().for_each(|e| f(home, None, e));
                x.access.values().for_each(|e| f(home, None, &e.1));
                if x.base == Base::Repeater && !d.never(n) {
                    d.reps[x.which as usize].model.iter().for_each(|e| f(home, Some(x.which), e));
                }
            }
            for i in d.insts_of(*t) {
                let i = d.inst(i);
                i.inits.iter().for_each(|x| f(home, None, &x.1));
                i.changes.iter().for_each(|x| f(home, None, &x.2));
                i.timers.iter().flat_map(|t| &d.timer_code[*t as usize]).for_each(|e| f(home, None, e));
            }
            d.trees[*t as usize].asked_room.iter().flatten().for_each(|e| f(home, None, e));
        }
        for p in d.popups.iter().filter(|p| self.plan.trees[p.tree as usize]) {
            f(Home::Tree(p.tree), None, &p.position);
        }
    }

    /// Finds from which instance each tree sees the one around it: the
    /// innermost that has everything inside it asks for.
    fn look(&mut self) {
        let d = self.d;
        let live = self.live();
        let mut all: Vec<(Home, Option<Id>, &'a Expr)> = Vec::new();
        self.each_code(&live, &mut |h, r, e| all.push((h, r, e)));
        for (home, rep, e) in all {
            let inst = self.scope(home, &[e]);
            if let (Some(r), Some(i)) = (rep, inst) {
                self.saw(d.reps[r as usize].tree, i);
            }
        }
        for t in &live {
            for i in d.insts_of(*t) {
                for c in &d.inst(i).changes {
                    self.scope(Home::Tree(*t), &[&Expr::Prop(c.0)]);
                }
            }
        }
        for (i, p) in d.props.iter().enumerate() {
            if let (Some(q), true) = (p.links.first(), self.plan.is_needed(i as Id)) {
                self.scope(d.inst(p.inst).home, &[&Expr::Prop(*q)]);
            }
        }
    }

    fn saw(&mut self, tree: Id, inst: Id) {
        let old = self.up[tree as usize];
        self.up[tree as usize] = Some(old.map_or(inst, |o| self.around(o, inst)));
    }

    /// The innermost instance with both inside, in their tree.
    fn around(&self, mut a: Id, mut b: Id) -> Id {
        while a != b {
            let deeper = if self.depth[a as usize] >= self.depth[b as usize] { &mut a } else { &mut b };
            *deeper = self.d.inst(*deeper).parent.expect("both are in one tree");
        }
        a
    }

    fn tree_around(&self, t: Id) -> Id {
        let inst = self.d.trees[t as usize].parent.expect("a tree inside another");
        match self.d.inst(inst).home {
            Home::Tree(t) => t,
            Home::Global(_) => unreachable!("elements in a global"),
        }
    }

    /// The innermost instance of its tree with everything some expressions
    /// speak of; none if they speak of nothing there. What they see of the
    /// trees around is noted.
    fn scope(&mut self, home: Home, list: &[&Expr]) -> Option<Id> {
        let d = self.d;
        let mut seen: Vec<Id> = Vec::new();
        let (mut calls, mut motions) = (Vec::new(), Vec::new());
        for e in list {
            e.walk(&mut |e| match e {
                Expr::Prop(p) | Expr::Callback(p, _) | Expr::Placed(p, _) | Expr::PlacedRow(p, ..) => {
                    seen.push(d.prop(*p).inst)
                }
                Expr::Set(p, _) => {
                    seen.push(d.prop(*p).inst);
                    motions.push(*p);
                }
                Expr::Item(_, n, ..) => seen.push(d.node(*n).inst),
                Expr::Show(p) => {
                    let p = &d.popups[*p as usize];
                    seen.extend([p.inst, d.node(p.anchor).inst]);
                    if let Some(o) = p.open {
                        seen.push(d.prop(o).inst);
                    }
                }
                Expr::Close(p) => seen.push(d.popups[*p as usize].inst),
                Expr::Call(f, _) => calls.push(*f),
                Expr::RoomAlong(_, c) | Expr::RoomAcross(_, c) | Expr::Share(_, c) | Expr::RoomMeasured(_, c, ..) => {
                    for c in &c.list {
                        if let Cell::Forever(r) = c {
                            seen.push(d.reps[*r as usize].inst);
                        }
                    }
                }
                _ => {}
            });
        }
        seen.extend(calls.into_iter().filter_map(|f| self.function_runs(f)));
        seen.extend(motions.into_iter().filter_map(|p| self.motion_runs(p)));
        let mut here = None;
        for i in seen {
            let of = d.inst(i).home;
            if of == home {
                here = Some(here.map_or(i, |h| self.around(h, i)));
                continue;
            }
            let (Home::Tree(to), Home::Tree(mut t)) = (of, home) else { continue };
            while self.tree_around(t) != to {
                t = self.tree_around(t);
            }
            self.saw(t, i);
        }
        here
    }

    fn function_runs(&mut self, f: Id) -> Option<Id> {
        if let Some(r) = self.runs.get(&(false, f)) {
            return *r;
        }
        let x = &self.d.functions[f as usize];
        self.runs.insert((false, f), None);
        let r = self.scope(self.d.inst(x.inst).home, &x.value.iter().collect::<Vec<_>>());
        self.runs.insert((false, f), r);
        r
    }

    fn motion_runs(&mut self, p: Id) -> Option<Id> {
        if let Some(r) = self.runs.get(&(true, p)) {
            return *r;
        }
        let x = self.d.prop(p);
        let r = self.scope(self.d.inst(x.inst).home, &x.motion.iter().collect::<Vec<_>>());
        self.runs.insert((true, p), r);
        r
    }

    fn root_of(&self, home: Home) -> Id {
        match home {
            Home::Tree(t) => self.d.trees[t as usize].inst,
            Home::Global(g) => self.d.node(self.d.globals[g as usize].node).inst,
        }
    }

    /// Where some code runs.
    fn place(&mut self, home: Home, list: &[&Expr]) -> Place {
        let inst = self.scope(home, list).unwrap_or_else(|| self.root_of(home));
        Place { home, inst }
    }

    fn up_of(&self, tree: Id) -> Id {
        self.up[tree as usize].unwrap_or_else(|| self.root_of(Home::Tree(self.tree_around(tree))))
    }

    /// How an instance is seen from some code: the level, and the instance
    /// there its things are counted from.
    fn seen(&self, inst: Id, from: Place) -> (u32, Option<Id>) {
        let of = self.d.inst(inst).home;
        if of == from.home {
            return (0, Some(from.inst));
        }
        match (of, from.home) {
            (Home::Global(g), _) => (op::GLOBAL | self.global_at[g as usize], None),
            (Home::Tree(to), Home::Tree(mut t)) => {
                let mut level = 1;
                while self.tree_around(t) != to {
                    t = self.tree_around(t);
                    level += 1;
                }
                (level, Some(self.up_of(t)))
            }
            _ => unreachable!("a global sees no elements"),
        }
    }

    /// The level and the number of something of an instance.
    fn number_from(&self, inst: Id, number: u32, from: Place, start: fn(&InstDef) -> u32) -> (u32, u32) {
        let (level, base) = self.seen(inst, from);
        let base = base.map_or(0, |b| start(&self.at[b as usize]));
        (level, start(&self.at[inst as usize]) + number - base)
    }

    fn prop_seen(&self, p: Id, from: Place) -> (u32, u32) {
        let offset = self.offset[self.plan.group[p as usize] as usize];
        assert!(offset != NONE, "{} has no place", self.d.prop(p).name);
        self.number_from(self.d.prop(p).inst, offset, from, |i| i.slots)
    }

    /// The slot of a property in its own tree.
    pub fn slot(&self, p: Id) -> u32 {
        let offset = self.offset[self.plan.group[p as usize] as usize];
        assert!(offset != NONE, "{} has no place", self.d.prop(p).name);
        self.at[self.d.prop(p).inst as usize].slots + offset
    }

    fn item_seen(&self, n: Id, from: Place) -> (u32, u32) {
        let n = self.d.node(n);
        let offset = self.item_offset[&(self.d.inst(n.inst).kind, (n.number, n.part))];
        self.number_from(n.inst, offset, from, |i| i.items)
    }

    /// Of an instance to run something in; `none` says it does not matter.
    fn inst_seen(&self, home: Home, inst: Option<Id>, from: Place) -> (u32, u32) {
        let (level, base) = self.seen(inst.unwrap_or_else(|| self.root_of(home)), from);
        let of = |i: Id| self.number[i as usize];
        let n = match (inst, base) {
            (Some(i), Some(b)) => of(i) - of(b),
            _ => 0,
        };
        (level, n)
    }

    // --- Tables ---------------------------------------------------------------------------

    fn number(&mut self, n: f64) -> u32 {
        *self.number_at.entry(n.to_bits()).or_insert_with(|| {
            self.unit.numbers.push(n);
            self.unit.numbers.len() as u32 - 1
        })
    }

    fn string(&mut self, s: &str) -> u32 {
        if let Some(i) = self.string_at.get(s) {
            return *i;
        }
        self.unit.strings.push(s.to_string());
        let i = self.unit.strings.len() as u32 - 1;
        self.string_at.insert(s.to_string(), i);
        i
    }

    fn image(&mut self, i: u32) -> u32 {
        if i == 0 {
            return 0;
        }
        if let Some(n) = self.image_at.get(&i) {
            return *n;
        }
        let path = &self.d.images[i as usize - 1];
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_string();
        self.unit.images.push((extension, self.resources.len() as u32));
        self.resources.push(path.clone());
        let n = self.unit.images.len() as u32;
        self.image_at.insert(i, n);
        n
    }

    fn text(&mut self, t: u32) -> u32 {
        *self.text_at.entry(t).or_insert_with(|| {
            self.texts.push(t);
            self.texts.len() as u32 - 1
        })
    }

    fn code(&mut self, words: &[u32]) -> u32 {
        if let Some(a) = self.code_at.get(words) {
            return *a;
        }
        let at = self.unit.code.len() as u32;
        self.unit.code.extend_from_slice(words);
        self.code_at.insert(words.to_vec(), at);
        at
    }

    // --- Expressions ------------------------------------------------------------------------

    /// An expression on its own, as a value of `ty`.
    fn root(&mut self, e: &Expr, ty: &Type, at: Place) -> u32 {
        let mut c = Code { words: vec![0], ..Default::default() };
        self.typed(&mut c, e, ty, at);
        c.words[0] = c.count;
        self.code(&c.words)
    }

    /// The same, where it has to run.
    fn alone(&mut self, e: &Expr, ty: &Type, home: Home) -> (u32, u32) {
        let at = self.place(home, &[e]);
        (self.number[at.inst as usize], self.root(e, ty, at))
    }

    /// How Rust would keep the number `e`.
    fn num(&self, e: &Expr, c: &Code) -> Num {
        match e {
            Expr::Num(_) => Num::F64,
            Expr::Binary(.., ty) => {
                if ty.is_number() {
                    Num::F64
                } else {
                    Num::Other
                }
            }
            Expr::Neg(e) => self.num(e, c),
            Expr::Block(v) => match v.last() {
                // Set inside the block: its own value decides.
                Some(Expr::Local(i, ty)) => v
                    .iter()
                    .find_map(|x| match x {
                        Expr::Let(n, value) if n == i => Some(self.num(value, c)),
                        _ => None,
                    })
                    .unwrap_or_else(|| num_type(ty)),
                Some(e) => self.num(e, c),
                None => Num::Other,
            },
            Expr::If(v) => self.num(&v[2], c),
            Expr::Local(i, ty) => c.locals.get(i).map_or_else(|| num_type(ty), |x| x.1),
            Expr::Cast(e, ty) => match self.d.type_of(e) {
                t if *ty == Type::Int && t.is_number() && t != Type::Int => Num::I32,
                _ if ty.is_number() => self.num(e, c),
                _ => Num::Other,
            },
            Expr::Func(func::ROUND | func::FLOOR | func::CEIL, ..) => Num::I32,
            e => num_type(&self.d.type_of(e)),
        }
    }

    /// `e` stored in something of type `ty`.
    fn typed(&mut self, c: &mut Code, e: &Expr, ty: &Type, at: Place) {
        self.as_num(c, e, num_type(ty), at);
    }

    fn as_num(&mut self, c: &mut Code, e: &Expr, to: Num, at: Place) {
        let exact = matches!(e, Expr::Num(n) if *n as f32 as f64 == *n);
        let whole = matches!(e, Expr::Num(n) if n.fract() == 0.0);
        match (self.num(e, c), to) {
            (Num::F64, Num::F32) if !exact => c.op(op::F32, 0),
            (Num::F64 | Num::F32 | Num::I64, Num::I32) if !whole => c.op(op::I32, 0),
            (Num::F64 | Num::F32, Num::I64) if !whole => c.op(op::I32, 1),
            _ => {}
        }
        self.expr(c, e, at);
    }

    fn prop_words(&self, c: &mut Code, p: Id, at: Place) {
        let (level, slot) = self.prop_seen(p, at);
        c.words.extend([level, slot]);
    }

    fn all(&mut self, c: &mut Code, list: &[Expr], at: Place) {
        for e in list {
            self.expr(c, e, at);
        }
    }

    fn floats(&mut self, c: &mut Code, list: &[Expr], at: Place) {
        for e in list {
            self.as_num(c, e, Num::F32, at);
        }
    }

    fn expr(&mut self, c: &mut Code, e: &Expr, at: Place) {
        let d = self.d;
        match e {
            Expr::Void => c.op(op::VOID, 0),
            Expr::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 4_000_000.0 && !(*n == 0.0 && n.is_sign_negative()) {
                    c.words.push(op::INT | ((*n as i32) << 8) as u32);
                } else {
                    let i = self.number(*n);
                    c.op(op::NUM, i);
                }
            }
            Expr::Str(s) => {
                let i = self.string(s);
                c.op(op::STR, i);
            }
            Expr::Bool(b) => c.op(op::BOOL, *b as u32),
            Expr::Color(x) => {
                c.op(op::COLOR, 0);
                c.words.push(*x);
            }
            Expr::Enum(_, i) => c.op(op::INT, *i),
            Expr::Prop(p) => match self.prop_seen(*p, at) {
                (0, slot) => c.op(op::GET, slot),
                (level, slot) => {
                    c.op(op::GET_UP, slot);
                    c.words.push(level);
                }
            },
            Expr::Arg(i, _) => c.op(op::ARG, *i),
            Expr::Local(i, _) => {
                let i = c.locals.get(i).expect("it is set before").0;
                c.op(op::LOCAL, i);
            }
            Expr::Let(i, value) => {
                // The value cannot see the variable it is for.
                let num = self.num(value, c);
                let place = c.words.len();
                c.op(op::SET_LOCAL, 0);
                self.expr(c, value, at);
                let n = c.declare(*i, num);
                c.words[place] |= n << 8;
            }
            Expr::Field(base, i, _) => {
                let asked_room = d.type_of(base) == Type::Room;
                if let Expr::Prop(p) = &**base {
                    c.op(if asked_room { op::GET_ROOM_FIELD } else { op::GET_FIELD }, *i);
                    self.prop_words(c, *p, at);
                } else {
                    c.op(if asked_room { op::ROOM_FIELD } else { op::FIELD }, *i);
                    self.expr(c, base, at);
                }
            }
            Expr::Index(list, i, ty) => {
                let none = self.root(&default(ty), ty, at);
                c.op(op::INDEX, none);
                self.expr(c, list, at);
                self.expr(c, i, at);
            }
            Expr::Cast(e, ty) => self.cast(c, e, ty, at),
            Expr::Block(v) => match &v[..] {
                [] => c.op(op::VOID, 0),
                [e] => self.expr(c, e, at),
                v => {
                    c.op(op::BLOCK, v.len() as u32);
                    self.all(c, v, at);
                }
            },
            Expr::Func(f, v, _) => {
                c.op(op::FUNC, *f);
                for (i, e) in v.iter().enumerate() {
                    let to = match (*f, i) {
                        (func::WITH_DECIMALS, 0) => Num::F64,
                        (func::WITH_DECIMALS, _) => Num::I32,
                        _ if d.type_of(e).is_number() => Num::F32,
                        _ => Num::Other,
                    };
                    self.as_num(c, e, to, at);
                }
            }
            Expr::Item(f, n, v, _) => {
                let (level, item) = self.item_seen(*n, at);
                c.op(op::FUNC, *f);
                c.words.extend([level, item]);
                let to = if *f == func::SELECT { Num::I32 } else { Num::F32 };
                for e in v {
                    self.as_num(c, e, to, at);
                }
            }
            Expr::Callback(p, v) => {
                let Type::Callback(s) = &d.prop(*p).ty else { panic!("a callback") };
                c.op(op::CALLBACK, v.len() as u32);
                self.prop_words(c, *p, at);
                for (e, ty) in v.iter().zip(&s.args) {
                    self.typed(c, e, ty, at);
                }
            }
            Expr::Call(f, v) => {
                let r = self.function(*f);
                let x = &d.functions[*f as usize];
                let (level, inst) = self.inst_seen(d.inst(x.inst).home, r.inst, at);
                c.op(op::CALL, v.len() as u32);
                c.words.extend([level, inst, r.code]);
                for (e, (_, ty)) in v.iter().zip(x.args.iter()) {
                    self.typed(c, e, ty, at);
                }
            }
            Expr::Set(p, e) => {
                let x = d.prop(*p);
                match &x.motion {
                    Some(_) => {
                        let r = self.motion(*p);
                        let (level, inst) = self.inst_seen(d.inst(x.inst).home, r.inst, at);
                        c.op(op::SET_ANIMATED, 0);
                        self.prop_words(c, *p, at);
                        c.words.extend([level, inst, r.code]);
                    }
                    None => {
                        c.op(op::SET, 0);
                        self.prop_words(c, *p, at);
                    }
                }
                self.typed(c, e, &x.ty, at);
            }
            Expr::Binary(o, a, b, _) => self.binary(c, *o, a, b, at),
            Expr::Not(e) => {
                c.op(op::NOT, 0);
                self.expr(c, e, at);
            }
            Expr::Neg(e) => {
                c.op(op::NEG, 0);
                self.expr(c, e, at);
            }
            Expr::Image(i) => {
                let i = self.image(*i);
                c.op(op::IMAGE, i);
            }
            Expr::If(v) => {
                let place = c.words.len();
                c.words.extend([0, 0]);
                self.expr(c, &v[0], at);
                let then = c.words.len();
                // Both branches are kept as the second.
                let f = self.num(&v[2], c);
                self.as_num(c, &v[1], f, at);
                let other = c.words.len();
                self.expr(c, &v[2], at);
                c.words[place] = op::IF | ((other - then) as u32) << 8;
                c.words[place + 1] = (c.words.len() - other) as u32;
            }
            Expr::Array(ty, v) => {
                c.op(op::MODEL, v.len() as u32);
                for e in v {
                    self.typed(c, e, ty, at);
                }
            }
            Expr::Struct(ty, v) => {
                let Type::Struct(s) = ty else { panic!("a structure") };
                assert_eq!(s.fields.len(), v.len(), "every field of {ty}");
                c.op(op::STRUCT, v.len() as u32);
                for (e, (_, ty)) in v.iter().zip(&s.fields) {
                    self.typed(c, e, ty, at);
                }
            }
            Expr::Linear(angle, stops) => {
                c.op(op::LINEAR, stops.len() as u32);
                self.as_num(c, angle, Num::F32, at);
                self.stops(c, stops, at);
            }
            Expr::Radial(v, stops) => {
                c.op(op::RADIAL, stops.len() as u32);
                self.floats(c, &v[..], at);
                self.stops(c, stops, at);
            }
            Expr::MinMax(is_max, ty, v) => {
                let n = num_type(ty);
                c.op(if *is_max { op::MAX } else { op::MIN }, (n != Num::F32) as u32);
                self.as_num(c, &v[0], n, at);
                self.as_num(c, &v[1], n, at);
            }
            Expr::Text(t, v) => {
                let t = self.text(*t);
                c.op(op::TEXT, t);
                c.words.push(v.len() as u32);
                self.all(c, v, at);
            }
            Expr::Path(v) => {
                c.op(op::PATH, v.len() as u32);
                for (kind, v) in v {
                    c.words.push(*kind);
                    for e in v {
                        let to = if d.type_of(e) == Type::Bool { Num::Other } else { Num::F32 };
                        self.as_num(c, e, to, at);
                    }
                }
            }
            Expr::Show(p) => {
                let x = &d.popups[*p as usize];
                let (level, popup) = self.popup_seen(*p, at);
                let (anchor_level, anchor) = self.item_seen(x.anchor, at);
                c.op(op::FUNC, func::SHOW_POPUP);
                c.words.extend([level, popup, anchor_level, anchor]);
                match x.open.filter(|o| self.plan.is_needed(*o)) {
                    Some(o) => self.prop_words(c, o, at),
                    None => c.words.extend([NONE, NONE]),
                }
                let policy = d.node(x.node).has("closes").and_then(|p| d.prop(p).value.clone());
                let policy = policy.unwrap_or(Expr::Enum(&crate::types::CLOSE_POLICY, 0));
                assert!(matches!(policy, Expr::Enum(..)), "when a popup closes cannot change");
                self.expr(c, &policy, at);
            }
            Expr::Close(p) => {
                let (level, popup) = self.popup_seen(*p, at);
                c.op(op::FUNC, func::CLOSE_POPUP);
                c.words.extend([level, popup]);
            }
            Expr::Room(v) => {
                let known = v.iter().map(|e| if let Expr::Num(n) = e { Some((*n as f32).to_bits()) } else { None });
                match known.collect::<Option<Vec<u32>>>() {
                    Some(k) => {
                        let k: [u32; 4] = k.try_into().expect("four");
                        let i = *self.room_at.entry(k).or_insert_with(|| {
                            self.unit.rooms.extend(k);
                            self.unit.rooms.len() as u32 / 4 - 1
                        });
                        c.op(op::ROOM_CONST, i);
                    }
                    None => {
                        c.op(op::ROOM, 0);
                        self.all(c, &v[..], at);
                    }
                }
            }
            Expr::RoomAlong(v, cells) => {
                c.op(op::ROOM_ALONG, 0);
                self.expr(c, &v[0], at);
                self.floats(c, &v[1..], at);
                self.cells(c, cells, at);
            }
            Expr::RoomAcross(v, cells) => {
                c.op(op::ROOM_ACROSS, 0);
                self.floats(c, &v[..], at);
                self.cells(c, cells, at);
            }
            Expr::Share(v, cells) => {
                c.op(op::SHARE, 0);
                self.expr(c, &v[0], at);
                self.floats(c, &v[1..], at);
                self.cells(c, cells, at);
            }
            Expr::RoomMeasured(v, cells, ends, width, list) => {
                c.op(op::ROOM_MEASURED, 0);
                self.expr(c, &v[0], at);
                self.floats(c, &v[1..], at);
                self.cells(c, cells, at);
                self.floats(c, &ends[..], at);
                let width = c.declare(*width, Num::F32);
                c.words.extend([width, list.len() as u32]);
                self.cell_list(c, list, at);
            }
            Expr::Placed(p, i) => {
                c.op(op::PLACED, *i);
                self.prop_words(c, *p, at);
            }
            Expr::PlacedRow(p, i, row) => {
                c.op(op::PLACED_ROW, *i);
                self.prop_words(c, *p, at);
                self.expr(c, row, at);
            }
        }
    }

    fn stops(&mut self, c: &mut Code, stops: &[(Expr, Expr)], at: Place) {
        for (color, place) in stops {
            self.expr(c, color, at);
            self.as_num(c, place, Num::F32, at);
        }
    }

    fn popup_seen(&self, p: Id, at: Place) -> (u32, u32) {
        let inst = self.d.popups[p as usize].inst;
        let number = self.popup_at[p as usize] - self.at[inst as usize].popups;
        self.number_from(inst, number, at, |i| i.popups)
    }

    fn cells(&mut self, c: &mut Code, cells: &Cells, at: Place) {
        let mut head = (cells.list.len() as u32) << 8;
        for (on, flag) in [(cells.vertical, cells::VERTICAL), (cells.across.is_some(), cells::CROSS)] {
            head |= if on { flag } else { 0 };
        }
        c.words.push(head);
        if let Some(e) = &cells.across {
            self.as_num(c, e, Num::F32, at);
        }
        self.cell_list(c, &cells.list, at);
    }

    fn cell_list(&mut self, c: &mut Code, list: &[Cell], at: Place) {
        for x in list {
            match x {
                Cell::Static(e) => {
                    c.words.push(0);
                    self.expr(c, e, at);
                }
                Cell::Forever(r) => {
                    let inst = self.d.reps[*r as usize].inst;
                    let number = self.rep_at[*r as usize] - self.at[inst as usize].reps;
                    let (level, rep) = self.number_from(inst, number, at, |i| i.reps);
                    assert_eq!(level, 0, "a layout has its cells");
                    c.words.push(1 | rep << 1);
                }
            }
        }
    }

    fn binary(&mut self, c: &mut Code, o: char, a: &Expr, b: &Expr, at: Place) {
        if matches!(o, '&' | '|') {
            let place = c.words.len();
            c.words.push(0);
            self.expr(c, a, at);
            let second = c.words.len();
            self.expr(c, b, at);
            c.words[place] = if o == '&' { op::AND } else { op::OR } | ((c.words.len() - second) as u32) << 8;
            return;
        }
        let ty = self.d.type_of(a);
        let number = ty.is_number();
        let k = match o {
            '+' if ty == Type::String => op::CONCAT,
            '+' if ty == Type::Room => op::MERGE,
            '=' if !number => op::SAME,
            '!' if !number => op::DIFFERENT,
            _ if !number => panic!("{o} between {ty}"),
            '+' => op::ADD,
            '-' => op::SUB,
            '*' => op::MUL,
            '/' => op::DIV,
            '=' => op::EQ,
            '!' => op::NE,
            '<' => op::LT,
            '>' => op::GT,
            'L' => op::LE,
            'G' => op::GE,
            o => panic!("the operator {o}"),
        };
        c.op(k, 0);
        self.expr(c, a, at);
        self.expr(c, b, at);
    }

    fn cast(&mut self, c: &mut Code, e: &Expr, to: &Type, at: Place) {
        let from = self.d.type_of(e);
        match (&from, to) {
            (t, Type::Int) if t.is_number() && *t != Type::Int => c.op(op::I32, 0),
            (t, Type::String) if t.is_number() => c.op(op::NUM_TO_STR, 0),
            (Type::Float | Type::Int, Type::Model) => c.op(op::NUM_TO_MODEL, 0),
            (Type::Brush, Type::Color) => c.op(op::BRUSH_TO_COLOR, 0),
            (Type::String, Type::Path) => c.op(op::TEXT_TO_PATH, 0),
            (Type::Enum(e), Type::String) => {
                c.op(op::NAME, e.values.len() as u32);
                for v in e.values {
                    let s = self.string(v);
                    c.words.push(s);
                }
            }
            _ => {}
        }
        self.expr(c, e, at);
    }

    fn function(&mut self, f: Id) -> Ready {
        if let Some(r) = self.functions.get(&f) {
            return *r;
        }
        let x = &self.d.functions[f as usize];
        let home = self.d.inst(x.inst).home;
        let inst = self.function_runs(f);
        let at = Place { home, inst: inst.unwrap_or_else(|| self.root_of(home)) };
        let code = self.root(x.value.as_ref().unwrap_or(&Expr::Void), &x.result, at);
        self.functions.insert(f, Ready { inst, code });
        Ready { inst, code }
    }

    /// The instance and the code of a function of a window or a global.
    pub fn function_place(&mut self, f: Id) -> (u32, u32) {
        let r = self.function(f);
        (r.inst.map_or(0, |i| self.number[i as usize]), r.code)
    }

    fn motion(&mut self, p: Id) -> Ready {
        if let Some(r) = self.motions.get(&p) {
            return *r;
        }
        let x = self.d.prop(p);
        let home = self.d.inst(x.inst).home;
        let inst = self.motion_runs(p);
        let at = Place { home, inst: inst.unwrap_or_else(|| self.root_of(home)) };
        let code = self.root(x.motion.as_ref().expect("animated"), &Type::Void, at);
        self.motions.insert(p, Ready { inst, code });
        Ready { inst, code }
    }

    // --- Slots ---------------------------------------------------------------------------------

    /// The slots of an instance: `anims` and `links` with their numbers.
    fn slots_of(&mut self, i: Id, slots: &mut Vec<SlotDef>, anims: &mut Vec<(u32, u32)>, links: &mut Vec<LinkDef>) {
        let (d, plan) = (self.d, self.plan);
        let home = d.inst(i).home;
        for g in self.slots.get(&d.inst(i).kind).cloned().unwrap_or_default() {
            let own = self.prop_at.get(&(g, i)).copied();
            // Not every instance has it, but all keep its place.
            let x = d.prop(own.unwrap_or(plan.members[g as usize][0]));
            let kind = slot_kind(&x.ty);
            let first = |s: &mut Self| match kind {
                kind::OTHER => s.root(&default(&x.ty), &x.ty, Place { home, inst: i }),
                _ => NONE,
            };
            let mut head = kind;
            if plan.constant[g as usize] {
                head |= slot::CONST;
            }
            let number = slots.len() as u32;
            let Some(value) = x.value.as_ref().filter(|_| own.is_some()) else {
                let code = first(self);
                slots.push(SlotDef { head, code });
                if let (Some(q), true) = (x.links.first(), own.is_some()) {
                    let at = self.place(home, &[&Expr::Prop(*q)]);
                    let (level, target) = self.prop_seen(*q, at);
                    links.push(LinkDef { slot: number, inst: self.number[at.inst as usize], level, target });
                }
                continue;
            };
            let all: Vec<&Expr> = std::iter::once(value).chain(&x.motion).collect();
            let at = self.place(home, &all);
            let code = match &x.ty {
                Type::Callback(s) => self.root(value, &s.result, at),
                ty if *value == default(ty) && kind != kind::OTHER && x.motion.is_none() => NONE,
                ty => self.root(value, ty, at),
            };
            if code != NONE {
                head |= slot::BOUND | self.number[at.inst as usize] << 8;
            }
            if let Some(m) = &x.motion {
                head |= slot::ANIMATED;
                let m = self.root(m, &Type::Void, at);
                anims.push((number, m));
            }
            slots.push(SlotDef { head, code });
        }
        let reps = self.reps_of.get(&i).map_or(0, |r| r.len());
        slots.extend((0..reps).map(|_| SlotDef { head: kind::GEN, code: NONE }));
    }

    fn global(&mut self, g: usize) {
        let d = self.d;
        let x = &d.globals[g];
        let i = d.node(x.node).inst;
        let home = Home::Global(g as Id);
        let mut def = GlobalDef { name: x.name.to_string(), ..Default::default() };
        let mut links = Vec::new();
        self.slots_of(i, &mut def.slots, &mut def.anims, &mut links);
        assert!(links.is_empty() && d.inst(i).inits.is_empty(), "not in a global");
        for (p, _, e) in &d.inst(i).changes {
            let code = self.root(e, &Type::Void, Place { home, inst: i });
            def.changes.push((self.slot(*p), code));
        }
        self.unit.globals.push(def);
    }

    // --- Trees -----------------------------------------------------------------------------------

    /// Whether what an expression gives never changes.
    fn steady(&self, e: &Expr) -> bool {
        !e.any(&|e| match e {
            Expr::Num(_) | Expr::Binary(..) | Expr::Neg(_) | Expr::MinMax(..) | Expr::Field(..) => false,
            Expr::Prop(p) => !self.plan.is_constant(*p),
            _ => true,
        })
    }

    fn tree(&mut self, t: Id, out: &mut Vec<u32>) -> u32 {
        let d = self.d;
        let home = Home::Tree(t);
        let x = &d.trees[t as usize];
        let mut def = TreeDef { name: x.name.clone(), ..Default::default() };
        let insts = d.insts_of(t);
        for i in &insts {
            let at = self.at[*i as usize].clone();
            assert_eq!(at.slots as usize, def.slots.len());
            def.insts.push(at);
            self.slots_of(*i, &mut def.slots, &mut def.anims, &mut def.links);
        }
        for i in &insts {
            for r in self.reps_of.get(i).cloned().unwrap_or_default() {
                let rep = &d.reps[r as usize];
                let tree = self.tree(rep.tree, out);
                let up = self.up_of(rep.tree);
                let model = rep.model.as_ref().expect("resolved");
                let ty = if rep.names.is_some() { Type::Model } else { Type::Bool };
                let model = self.root(model, &ty, Place { home, inst: up });
                let row = |p: Option<Id>| p.filter(|p| self.plan.is_needed(*p)).map_or(NONE, |p| self.slot(p));
                let own = self.slots.get(&d.inst(*i).kind).map_or(0, |s| s.len()) as u32;
                let start = &self.at[*i as usize];
                let gen_slot = start.slots + own + self.rep_at[r as usize] - start.reps;
                let (index, data) = (row(rep.index), row(rep.data));
                let inst = self.number[up as usize];
                let list = d.list_slots(rep).map(|l| {
                    let [content_y, content_height, content_width, height, width, row_y, row_height] =
                        l.map(|p| p.map_or(NONE, |p| self.slot(p)));
                    ListDef { content_y, content_height, content_width, height, width, row_y, row_height }
                });
                def.reps.push(RepDef { inst, tree, model, index, data, gen_slot, list });
            }
        }
        for i in &insts {
            for p in self.popups_of.get(i).cloned().unwrap_or_default() {
                let popup = &d.popups[p as usize];
                let tree = self.tree(popup.tree, out);
                let inst = self.number[self.up_of(popup.tree) as usize];
                let of = Home::Tree(popup.tree);
                let position = self.root(&popup.position, &Type::Void, Place { home: of, inst: self.root_of(of) });
                def.popups.push(PopupDef { inst, tree, position });
            }
        }
        self.starts(home, x.inst, &mut def);
        def.items = vec![NONE; self.items(&insts) as usize];
        self.nodes(x.root, NONE, home, &mut def);
        let mut asked_room = |s: &mut Self, axis: usize| {
            let Some(e) = x.asked_room.as_ref().map(|v| &v[axis]) else { return NONE };
            let (inst, code) = s.alone(e, &Type::Room, home);
            def.slots.push(SlotDef { head: kind::ROOM | slot::BOUND | inst << 8, code });
            def.slots.len() as u32 - 1
        };
        let (h, v) = (asked_room(self, 0), asked_room(self, 1));
        (def.room_h, def.room_v) = (h, v);
        def.tall_at = match x.room_at {
            Some(f) => {
                let call = Expr::Call(f, vec![Expr::Arg(0, Type::Length)]);
                self.root(&call, &Type::Room, Place { home, inst: x.inst })
            }
            None => NONE,
        };
        let mut words = Vec::new();
        def.put(&mut words);
        if let Some(n) = self.tree_at.get(&words) {
            return *n;
        }
        self.trees.push(out.len() as u32);
        out.extend_from_slice(&words);
        let n = self.trees.len() as u32 - 1;
        self.tree_at.insert(words, n);
        n
    }

    fn items(&self, insts: &[Id]) -> u32 {
        insts.iter().map(|i| self.item_count.get(&self.d.inst(*i).kind).copied().unwrap_or(0)).sum()
    }

    /// What runs once everything exists: inside first.
    fn starts(&mut self, home: Home, i: Id, def: &mut TreeDef) {
        let d = self.d;
        for c in &d.inst(i).children {
            self.starts(home, *c, def);
        }
        let x = d.inst(i);
        for (_, e) in &x.inits {
            let start = self.alone(e, &Type::Void, home);
            def.inits.push(start);
        }
        for (p, _, e) in &x.changes {
            let watched = Expr::Prop(*p);
            let at = self.place(home, &[&watched, e]);
            let (level, slot) = self.prop_seen(*p, at);
            let code = self.root(e, &Type::Void, at);
            def.inits.push((WATCH, def.changes.len() as u32));
            def.changes.push(ChangeDef { inst: self.number[at.inst as usize], level, slot, code });
        }
        if x.timers.is_empty() {
            return;
        }
        let all: Vec<&Expr> = x.timers.iter().flat_map(|t| &d.timer_code[*t as usize]).collect();
        let at = self.place(home, &all);
        let inst = self.number[at.inst as usize];
        let again = self.code(&[0, op::FUNC | func::UPDATE_TIMERS << 8]);
        let mut watched = Vec::new();
        for t in &x.timers {
            let [interval, running, triggered] = &d.timer_code[*t as usize];
            let of = [
                self.root(interval, &Type::Duration, at),
                self.root(running, &Type::Bool, at),
                self.root(triggered, &Type::Void, at),
            ];
            def.timers.push(TimerDef { inst, interval: of[0], running: of[1], triggered: of[2] });
            for e in [interval, running] {
                e.walk(&mut |e| match e {
                    Expr::Prop(p) if !self.plan.is_constant(*p) && !watched.contains(p) => watched.push(*p),
                    _ => {}
                });
            }
        }
        for p in watched {
            let (level, slot) = self.prop_seen(p, at);
            def.inits.push((WATCH, def.changes.len() as u32));
            def.changes.push(ChangeDef { inst, level, slot, code: again });
        }
        def.inits.push((TIMERS, inst));
    }

    /// The elements, parents first.
    fn nodes(&mut self, n: Id, parent: u32, home: Home, def: &mut TreeDef) {
        let d = self.d;
        if d.never(n) {
            return;
        }
        let x = d.node(n);
        let me = def.nodes.len() as u32;
        if x.base == Base::Repeater {
            let geom = self.rep_at[x.which as usize];
            def.nodes.push(NodeDef { class: REPEATER, parent, end: me + 1, geom, props: NONE, accessible: 0 });
            return;
        }
        if let Some(i) = self.item_offset.get(&(d.inst(x.inst).kind, (x.number, x.part))) {
            def.items[(self.at[x.inst as usize].items + i) as usize] = me;
        }
        let class = d.class(self.plan, n);
        let props = def.props.len() as u32;
        for name in CLASSES[class as usize].1 {
            let slot = x.has(name).filter(|p| d.matters(self.plan, *p) || self.plan.is_needed(*p));
            let slot = slot.map(|p| d.source(p)).filter(|p| self.plan.is_needed(*p));
            def.props.push(slot.map_or(NONE, |p| self.slot(p)));
        }
        let geom = if x.rect.iter().all(|e| e.is_zero()) {
            NONE
        } else {
            let all: Vec<&Expr> = x.rect.iter().collect();
            let at = self.place(home, &all);
            let mut c = Code { words: vec![0], ..Default::default() };
            c.op(op::RECT, 0);
            self.floats(&mut c, &x.rect, at);
            c.words[0] = c.count;
            let code = self.code(&c.words);
            let mut head = kind::RECT | slot::BOUND | self.number[at.inst as usize] << 8;
            if x.rect.iter().all(|e| self.steady(e)) {
                head |= slot::CONST;
            }
            def.slots.push(SlotDef { head, code });
            def.slots.len() as u32 - 1
        };
        for (what, (_, e)) in &x.access {
            let (inst, code) = self.alone(e, &Type::Void, home);
            def.access.push(AccessDef { node: me, what: what.clone(), inst, code });
        }
        let accessible = !x.access.is_empty() as u32;
        def.nodes.push(NodeDef { class, parent, end: 0, geom, props, accessible });
        for c in &x.children {
            self.nodes(*c, me, home, def);
        }
        def.nodes[me as usize].end = def.nodes.len() as u32;
    }
}

/// The bytes of a resource.
pub fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}
