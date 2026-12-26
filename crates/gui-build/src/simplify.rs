// SPDX-License-Identifier: GPL-3.0-or-later
//! Takes away what the engine does not need: properties that never change,
//! those that only repeat another one, and those nobody asks for.
//!
//! What is decided for a property is decided for the same one of every
//! instance of its component: that way they all have the same code, and the
//! interface file has it once.

use crate::defs::{CLASSES, func, item};
use crate::design::{Design, Home, Key, Member, Rep};
use crate::ir::{Cell, Expr, Id, num};
use crate::parse::Access;
use crate::resolve::default;
use crate::types::{Base, Type};
use std::collections::{BTreeMap, HashMap, HashSet};

/// What is known of the properties, by groups: the same one of each instance.
#[derive(Default)]
pub struct Plan {
    pub group: Vec<u32>,
    pub members: Vec<Vec<Id>>,
    /// Never changes after its first value.
    pub constant: Vec<bool>,
    /// Has a place of its own while running.
    pub needed: Vec<bool>,
    /// Trees some window ends up having.
    pub trees: Vec<bool>,
}

impl Plan {
    pub fn is_constant(&self, p: Id) -> bool {
        self.constant[self.group[p as usize] as usize]
    }
    pub fn is_needed(&self, p: Id) -> bool {
        self.needed[self.group[p as usize] as usize]
    }
}

/// The classes the engine has for an element, the simplest first.
pub fn classes(b: Base) -> &'static [u32] {
    match b {
        Base::Box => &[item::EMPTY, item::RECTANGLE, item::BASIC, item::BORDER],
        Base::Text => &[item::TEXT],
        Base::Image => &[item::IMAGE],
        Base::Path => &[item::PATH],
        Base::Touch => &[item::TOUCH],
        Base::Keys => &[item::LISTENER],
        Base::Input => &[item::FIELD],
        Base::Mover => &[item::MOVER],
        Base::Window | Base::Popup => &[item::WINDOW],
        Base::Clip => &[item::CLIP],
        Base::Opacity => &[item::OPACITY],
        Base::Transform => &[item::TRANSFORM],
        _ => &[item::EMPTY],
    }
}

/// What the engine always asks for, also when the design does not say it.
fn always(b: Base, name: &str) -> bool {
    matches!(
        (b, name),
        (Base::Input, "text")
            | (Base::Mover, "content-x" | "content-y")
            | (Base::Window | Base::Popup, "width" | "height")
    )
}

/// A value as something of a type keeps it, if it is known already.
fn literal(ty: &Type, e: &Expr) -> Option<Expr> {
    Some(match e {
        Expr::Num(n) => match ty {
            Type::Int => num((*n as i32) as f64),
            Type::Duration => num((*n as i64) as f64),
            t if t.is_number() => num((*n as f32) as f64),
            _ => return None,
        },
        Expr::Str(_) | Expr::Bool(_) | Expr::Color(_) | Expr::Enum(..) | Expr::Image(_) => e.clone(),
        Expr::Room(v) => {
            let mut v = v.clone();
            for x in v.iter_mut() {
                *x = literal(&Type::Float, x)?;
            }
            Expr::Room(v)
        }
        _ => return None,
    })
}

fn known(e: &Expr) -> bool {
    use Expr::*;
    matches!(e, Num(_) | Str(_) | Bool(_) | Color(_) | Enum(..) | Image(_))
}

/// Whether evaluating it does nothing else.
fn pure(e: &Expr) -> bool {
    use Expr::*;
    !e.any(&|e| match e {
        Callback(..) | Call(..) | Set(..) | Show(_) | Close(_) => true,
        Item(f, ..) => !matches!(*f, func::OWN_ROOM_H | func::OWN_ROOM_V | func::WINDOW_POSITION | func::LETTER_SIZES),
        _ => false,
    })
}

/// Whether it can change although no property in it does.
fn varies(d: &Design, e: &Expr) -> bool {
    use Expr::*;
    let repeated = |c: &crate::ir::Cells| c.list.iter().any(|c| matches!(c, Cell::Forever(_)));
    match e {
        Item(..) | Call(..) | Callback(..) | Set(..) | Show(_) | Close(_) | Text(..) | PlacedRow(..) | Arg(..) => true,
        // Written with the decimal separator of the language.
        Cast(e, Type::String) => d.type_of(e).is_number(),
        Func(f, ..) => matches!(
            *f,
            func::SCALE_FACTOR
                | func::TIME_NOW
                | func::COLOR_SCHEME
                | func::REDUCED_MOTION
                | func::WITH_DECIMALS
                | func::AS_NUMBER
                | func::IS_NUMBER
        ),
        RoomAlong(_, c) | RoomAcross(_, c) | Share(_, c) => repeated(c),
        RoomMeasured(..) => true,
        _ => false,
    }
}

impl Design {
    pub fn simplify(&mut self) -> Plan {
        for t in 0..self.trees.len() as Id {
            for n in self.nodes_of(t) {
                let place = self.node(n).place;
                let of = |p: Option<Id>| p.map_or(num(0.0), Expr::Prop);
                // In the order the engine wants them.
                self.node_mut(n).rect = [place[3], place[2], place[0], place[1]].map(of).to_vec();
            }
        }
        for i in 0..self.timers.len() {
            let n = self.timers[i];
            let of = |what: &str| self.node(n).has(what);
            let done = of("triggered").map_or(Expr::Void, |p| Expr::Callback(p, Vec::new()));
            let ask = [Expr::Prop(of("interval").expect("known")), Expr::Prop(of("running").expect("known")), done];
            self.timer_code.push(ask);
        }
        self.publish();
        self.join();
        let mut plan = self.groups();
        self.constants(&mut plan);
        self.reach(&mut plan);
        self.shorten(&mut plan);
        self.reach(&mut plan);
        plan
    }

    /// What the app sees of a window or a global: properties and callbacks.
    pub fn public(&self, node: Id) -> Vec<(&'static str, &Member)> {
        let mut all = HashMap::new();
        for l in &self.node(node).layers {
            for (n, m) in &l.names {
                let seen = match m {
                    Member::Prop(p) => self.prop(*p).access != Access::Own,
                    Member::Function(f) => self.functions[*f as usize].public,
                };
                if seen {
                    all.entry(*n).or_insert(m);
                }
            }
        }
        let mut all: Vec<_> = all.into_iter().collect();
        all.sort_by_key(|x| x.0);
        all
    }

    /// The elements the app speaks with.
    pub fn exported(&self) -> Vec<Id> {
        let globals = self.globals.iter().filter(|g| g.exported).map(|g| g.node);
        globals.chain(self.windows.iter().map(|w| self.trees[w.1 as usize].root)).collect()
    }

    fn publish(&mut self) {
        for n in self.exported() {
            let props = self.public(n).into_iter().filter_map(|(_, m)| match m {
                Member::Prop(p) if self.prop(*p).access != Access::Shown => Some(*p),
                _ => None,
            });
            for p in props.collect::<Vec<_>>() {
                self.prop_mut(p).given = true;
            }
        }
    }

    /// Of the properties that are one, only the outermost has a value: the
    /// others are read there.
    fn join(&mut self) {
        let mut to = BTreeMap::new();
        for p in 0..self.props.len() as Id {
            let mut last = p;
            while let Some(q) = self.prop(last).links.first() {
                last = *q;
            }
            if last != p {
                to.insert(p, last);
            }
        }
        for (p, q) in &to {
            let x = self.prop_mut(*p);
            let (value, motion, set, given) = (x.value.take(), x.motion.take(), x.set, x.given);
            x.links = vec![*q];
            let y = self.prop_mut(*q);
            y.value = y.value.take().or(value);
            y.motion = y.motion.take().or(motion);
            y.set |= set;
            y.given |= given;
        }
        let instead = |p: &mut Id| *p = *to.get(p).unwrap_or(p);
        self.each_code(&mut |e| {
            e.walk_mut(&mut |e| {
                if let Expr::Prop(p) | Expr::Set(p, _) | Expr::Callback(p, _) = e {
                    instead(p);
                }
            })
        });
        self.insts.iter_mut().flat_map(|i| &mut i.changes).for_each(|c| instead(&mut c.0));
    }

    fn groups(&self) -> Plan {
        let mut plan = Plan::default();
        let mut number: HashMap<((u32, u32), Key), u32> = HashMap::new();
        for (i, p) in self.props.iter().enumerate() {
            let next = plan.members.len() as u32;
            let g = *number.entry((self.inst(p.inst).kind, p.key)).or_insert(next);
            if g == next {
                plan.members.push(Vec::new());
            }
            plan.members[g as usize].push(i as Id);
            plan.group.push(g);
        }
        plan
    }

    // --- What never changes -----------------------------------------------------------

    fn constants(&mut self, plan: &mut Plan) {
        let groups = plan.members.len();
        plan.constant = vec![true; groups];
        // Who reads each one: they change with it.
        let mut readers: Vec<Vec<u32>> = vec![Vec::new(); groups];
        let mut open = Vec::new();
        for (i, p) in self.props.iter().enumerate() {
            let g = plan.group[i];
            let mut moves = p.set || p.given || !p.links.is_empty() || matches!(p.ty, Type::Callback(_));
            if let Some(e) = &p.value {
                e.walk(&mut |e| {
                    moves |= varies(self, e);
                    if let Expr::Prop(q) | Expr::Placed(q, _) = e {
                        readers[plan.group[*q as usize] as usize].push(g);
                    }
                });
            }
            if moves && std::mem::take(&mut plan.constant[g as usize]) {
                open.push(g);
            }
        }
        while let Some(g) = open.pop() {
            for r in &readers[g as usize] {
                if std::mem::take(&mut plan.constant[*r as usize]) {
                    open.push(*r);
                }
            }
        }
        // The value of those that have one that can be written in place.
        let mut values: Vec<Option<Expr>> = vec![None; groups];
        loop {
            let mut news = false;
            for g in 0..groups {
                if !plan.constant[g] || values[g].is_some() {
                    continue;
                }
                let of = |p: &Id| {
                    let p = self.prop(*p);
                    match &p.value {
                        Some(e) => literal(&p.ty, e),
                        None => literal(&p.ty, &default(&p.ty)),
                    }
                };
                let first = of(&plan.members[g][0]);
                if first.is_some() && plan.members[g][1..].iter().all(|p| of(p) == first) {
                    values[g] = first;
                    news = true;
                }
            }
            if !news {
                break;
            }
            self.fold(plan, &values);
        }
        for i in &mut self.insts {
            i.changes.retain(|c| !plan.constant[plan.group[c.0 as usize] as usize]);
        }
        for (i, p) in self.props.iter_mut().enumerate() {
            if plan.constant[plan.group[i] as usize] {
                p.motion = None;
            }
        }
    }

    /// Writes the values known in place of their properties, and works out
    /// what can be with them.
    fn fold(&mut self, plan: &Plan, values: &[Option<Expr>]) {
        // The callbacks nobody listens to.
        let silent: Vec<bool> = plan
            .members
            .iter()
            .map(|m| {
                m.iter().all(|p| {
                    let p = self.prop(*p);
                    p.value.is_none() && !p.given && !p.set && p.links.is_empty() && matches!(p.ty, Type::Callback(_))
                })
            })
            .collect();
        let types: Vec<Type> = self.props.iter().map(|p| p.ty.clone()).collect();
        let kinds = Kinds { types, results: self.functions.iter().map(|f| f.result.clone()).collect() };
        self.each_code(&mut |e| {
            let mut locals = HashMap::new();
            fold(e, &mut locals, &kinds, &|e| match e {
                Expr::Prop(p) => values[plan.group[*p as usize] as usize].clone(),
                Expr::Callback(p, v) if silent[plan.group[*p as usize] as usize] && v.iter().all(pure) => {
                    let Type::Callback(s) = &kinds.types[*p as usize] else { unreachable!() };
                    Some(default(&s.result))
                }
                _ => None,
            })
        });
    }

    // --- Those that only repeat another -------------------------------------------------

    /// Reads directly what some properties only pass on, and writes in place
    /// the short ones that are read once.
    fn shorten(&mut self, plan: &mut Plan) {
        let mut uses = vec![0u32; self.props.len()];
        let mut fixed = vec![false; self.props.len()];
        let live = self.live(plan);
        self.each_live(&live, plan, &mut |e| {
            e.walk(&mut |e| match e {
                Expr::Prop(p) => uses[*p as usize] += 1,
                Expr::Placed(p, _) | Expr::PlacedRow(p, ..) => fixed[*p as usize] = true,
                _ => {}
            })
        });
        for t in (0..self.trees.len() as Id).filter(|t| plan.trees[*t as usize]) {
            for n in self.nodes_of(t) {
                for (p, _) in self.class_props(plan, n) {
                    fixed[p as usize] = true;
                }
            }
        }
        for i in &self.insts {
            i.changes.iter().for_each(|c| fixed[c.0 as usize] = true);
        }
        for r in &self.reps {
            r.data.iter().chain(&r.index).for_each(|p| fixed[*p as usize] = true);
        }
        for n in self.exported() {
            for (_, m) in self.public(n) {
                if let Member::Prop(p) = m {
                    fixed[*p as usize] = true;
                }
            }
        }
        let targets: HashSet<Id> = self.props.iter().flat_map(|p| p.links.iter().copied()).collect();
        let mut instead: HashMap<Id, Expr> = HashMap::new();
        for g in 0..plan.members.len() {
            if !plan.needed[g] {
                continue;
            }
            let all = &plan.members[g];
            let mut ok = true;
            let mut same: Option<Expr> = None;
            for p in all {
                let x = self.prop(*p);
                let free = !x.set && !x.given && x.motion.is_none() && x.links.is_empty() && !targets.contains(p);
                let Some(v) = x.value.as_ref().filter(|_| free) else {
                    ok = false;
                    break;
                };
                let alias = matches!(v, Expr::Prop(q) if keeps_alike(&self.prop(*q).ty, &x.ty));
                let once = uses[*p as usize] <= 1 && !fixed[*p as usize] && self.short(v, &x.ty);
                if !alias && !once {
                    ok = false;
                    break;
                }
                if all.len() == 1 {
                    break;
                }
                let Some(v) = self.seen_from(*p, v) else {
                    ok = false;
                    break;
                };
                match &same {
                    None => same = Some(v),
                    Some(s) if *s == v => {}
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                for p in all {
                    instead.insert(*p, self.prop(*p).value.clone().expect("seen"));
                }
            }
        }
        // Those that end up reading themselves stay as they are.
        self.each_code(&mut |e| replace(e, &instead, 0));
        for i in &mut self.insts {
            for c in &mut i.changes {
                while let Some(Expr::Prop(q)) = instead.get(&c.0) {
                    c.0 = *q;
                }
            }
        }
    }

    /// Whether it is worth writing it where it is read.
    fn short(&self, e: &Expr, ty: &Type) -> bool {
        use Expr::*;
        // Whole numbers would lose their rounding.
        let whole = |t: &Type| matches!(t, Type::Int | Type::Duration);
        if whole(ty) || whole(&self.type_of(e)) {
            return false;
        }
        let (mut size, mut reads) = (0, 0);
        let mut plain = true;
        e.walk(&mut |e| {
            size += 1;
            reads += matches!(e, Prop(_)) as u32;
            plain &= matches!(
                e,
                Num(_)
                    | Str(_)
                    | Bool(_)
                    | Color(_)
                    | Enum(..)
                    | Prop(_)
                    | Field(..)
                    | Cast(..)
                    | Binary(..)
                    | Not(_)
                    | Neg(_)
                    | Image(_)
                    | If(_)
                    | MinMax(..)
                    | Placed(..)
                    | PlacedRow(..)
            );
        });
        plain && size <= 16 && reads <= 4
    }

    /// The same expression for every instance of the component that has `p`,
    /// if nothing in it is outside that component.
    fn seen_from(&self, p: Id, e: &Expr) -> Option<Expr> {
        let mut top = self.prop(p).inst;
        while self.inst(top).kind.1 != 0 {
            top = self.inst(top).parent?;
        }
        let place = |q: Id| -> Option<Id> {
            let x = self.prop(q);
            if self.is_global(q) {
                return Some(q);
            }
            let mut path = Vec::new();
            let mut i = x.inst;
            while i != top {
                path.push(self.inst(i).number);
                i = self.inst(i).parent?;
            }
            // Any number will do, as long as it is theirs alone.
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            (path, x.key).hash(&mut h);
            Some(h.finish() as u32 | 1 << 31)
        };
        let mut e = e.clone();
        let mut ok = true;
        e.walk_mut(&mut |e| {
            if let Expr::Prop(q) | Expr::Placed(q, _) | Expr::PlacedRow(q, ..) = e {
                match place(*q) {
                    Some(x) => *q = x,
                    None => ok = false,
                }
            }
        });
        ok.then_some(e)
    }

    // --- What is asked for -------------------------------------------------------------

    /// The properties of an element the engine reads, and their place in its class.
    pub fn class_props(&self, plan: &Plan, n: Id) -> Vec<(Id, u32)> {
        let class = self.class(plan, n);
        let names = CLASSES[class as usize].1.iter().enumerate();
        names.filter_map(|(k, name)| Some((self.node(n).has(name)?, k as u32))).collect()
    }

    pub fn class(&self, plan: &Plan, n: Id) -> u32 {
        let all = classes(self.node(n).base);
        let mut last = 0;
        for name in CLASSES[all[all.len() - 1] as usize].1 {
            if self.node(n).has(name).is_some_and(|p| self.matters(plan, p)) {
                let first =
                    all.iter().position(|c| CLASSES[*c as usize].1.contains(name)).expect("the last one has it");
                last = last.max(first);
            }
        }
        all[last]
    }

    /// Whether some instance gives it a value that is not the first of its kind.
    pub fn matters(&self, plan: &Plan, p: Id) -> bool {
        plan.members[plan.group[p as usize] as usize].iter().any(|p| {
            let x = self.prop(*p);
            x.set
                || !x.links.is_empty()
                || always(self.node(x.node).base, x.name)
                || x.value.as_ref().is_some_and(|v| match literal(&x.ty, v) {
                    Some(v) => v != default(&x.ty),
                    None => *v != Expr::Void,
                })
        })
    }

    /// Where the value of a property an element has is, seen from its tree:
    /// it may only repeat another one there.
    pub fn source(&self, mut p: Id) -> Id {
        let home = self.inst(self.prop(p).inst).home;
        for _ in 0..TOO_DEEP {
            let x = self.prop(p);
            let q = match (&x.links[..], &x.value) {
                ([q, ..], _) => *q,
                (_, Some(Expr::Prop(q)))
                    if !x.set && !x.given && x.motion.is_none() && keeps_alike(&self.prop(*q).ty, &x.ty) =>
                {
                    *q
                }
                _ => return p,
            };
            if self.inst(self.prop(q).inst).home != home {
                return p;
            }
            p = q;
        }
        p
    }

    /// What the engine reads and writes to place the rows of a list: where its
    /// content is and how big (unless the design says it), the size of the
    /// list, and the y and the height of a row.
    pub fn list_slots(&self, r: &Rep) -> Option<[Option<Id>; 7]> {
        let l = r.list.as_ref()?;
        let pane = |n: &str| Some(self.source(self.node(l.pane).has(n)?));
        let written = |n: &str| self.node(l.pane).has(n).filter(|p| self.prop(*p).given);
        let [y, height] = l.row.map(|p| Some(self.source(p)));
        let all = [written("content-y"), written("content-height"), written("content-width")];
        let [content_y, content_height, content_width] = all;
        Some([content_y, content_height, content_width, pane("height"), pane("width"), y, height])
    }

    /// A repeater that never repeats anything. Layouts count theirs.
    pub fn never(&self, n: Id) -> bool {
        let x = self.node(n);
        x.base == Base::Repeater && !x.cell && self.reps[x.which as usize].model == Some(Expr::Bool(false))
    }

    /// Notes which properties and trees are used, from the windows and what
    /// the app sees.
    fn reach(&mut self, plan: &mut Plan) {
        plan.needed = vec![false; plan.members.len()];
        plan.trees = vec![false; self.trees.len()];
        let mut r = Reach { d: self, plan, functions: HashSet::new(), open: Vec::new() };
        for n in r.d.exported() {
            for (_, m) in r.d.public(n) {
                match m {
                    Member::Prop(p) => r.prop(*p),
                    Member::Function(f) => r.function(*f),
                }
            }
        }
        for g in &r.d.globals {
            let Some(i) = r.d.insts.get(r.d.node(g.node).inst as usize) else { continue };
            i.inits.iter().for_each(|x| r.code(&x.1));
            i.changes.iter().for_each(|x| {
                r.prop(x.0);
                r.code(&x.2);
            });
        }
        for w in &r.d.windows {
            r.tree(w.1);
        }
        while let Some(p) = r.open.pop() {
            let x = r.d.prop(p);
            x.value.iter().chain(&x.motion).for_each(|e| r.code(e));
            x.links.iter().for_each(|q| r.prop(*q));
        }
    }

    /// The instances of a tree, each before those inside it.
    pub fn insts_of(&self, tree: Id) -> Vec<Id> {
        let mut all = Vec::new();
        let mut open = vec![self.trees[tree as usize].inst];
        while let Some(i) = open.pop() {
            all.push(i);
            open.extend(self.inst(i).children.iter().rev());
        }
        all
    }

    /// The trees that are used.
    fn live(&self, plan: &Plan) -> Vec<Id> {
        (0..self.trees.len() as Id).filter(|t| plan.trees[*t as usize]).collect()
    }

    /// Every expression that is used.
    fn each_live(&self, live: &[Id], plan: &Plan, f: &mut dyn FnMut(&Expr)) {
        for (i, p) in self.props.iter().enumerate() {
            if plan.needed[plan.group[i] as usize] {
                p.value.iter().chain(&p.motion).for_each(&mut *f);
            }
        }
        self.functions.iter().filter_map(|x| x.value.as_ref()).for_each(&mut *f);
        for t in live {
            for n in self.nodes_of(*t) {
                let n = self.node(n);
                n.rect.iter().for_each(&mut *f);
                n.access.values().for_each(|x| f(&x.1));
                if n.base == Base::Repeater {
                    self.reps[n.which as usize].model.iter().for_each(&mut *f);
                }
            }
            for i in self.insts_of(*t) {
                let i = self.inst(i);
                i.inits.iter().for_each(|x| f(&x.1));
                i.changes.iter().for_each(|x| f(&x.2));
                i.timers.iter().flat_map(|t| &self.timer_code[*t as usize]).for_each(&mut *f);
            }
            self.trees[*t as usize].asked_room.iter().flatten().for_each(&mut *f);
        }
        for p in self.popups.iter().filter(|p| plan.trees[p.tree as usize]) {
            f(&p.position);
        }
    }
}

struct Reach<'a> {
    d: &'a Design,
    plan: &'a mut Plan,
    functions: HashSet<Id>,
    open: Vec<Id>,
}

impl Reach<'_> {
    fn prop(&mut self, p: Id) {
        let g = self.plan.group[p as usize] as usize;
        if !std::mem::replace(&mut self.plan.needed[g], true) {
            self.open.extend(&self.plan.members[g]);
        }
    }

    fn function(&mut self, f: Id) {
        if self.functions.insert(f) {
            let d = self.d;
            d.functions[f as usize].value.iter().for_each(|e| self.code(e));
        }
    }

    fn code(&mut self, e: &Expr) {
        e.walk(&mut |e| match e {
            Expr::Prop(p) | Expr::Set(p, _) | Expr::Callback(p, _) | Expr::Placed(p, _) | Expr::PlacedRow(p, ..) => {
                self.prop(*p)
            }
            Expr::Call(f, _) => self.function(*f),
            _ => {}
        });
    }

    fn tree(&mut self, t: Id) {
        if std::mem::replace(&mut self.plan.trees[t as usize], true) {
            return;
        }
        let d = self.d;
        for n in d.nodes_of(t) {
            let x = d.node(n);
            for name in CLASSES[*classes(x.base).last().expect("one") as usize].1 {
                if let Some(p) = x.has(name).filter(|p| d.matters(self.plan, *p)) {
                    self.prop(d.source(p));
                }
            }
            x.rect.iter().for_each(|e| self.code(e));
            x.access.values().for_each(|e| self.code(&e.1));
            if x.base == Base::Repeater {
                let r = &d.reps[x.which as usize];
                if !d.never(n) {
                    r.model.iter().for_each(|e| self.code(e));
                    self.tree(r.tree);
                    d.list_slots(r).into_iter().flatten().flatten().for_each(|p| self.prop(p));
                }
            }
        }
        for i in d.insts_of(t) {
            let i = d.inst(i);
            i.inits.iter().for_each(|x| self.code(&x.1));
            for (p, _, e) in &i.changes {
                self.prop(*p);
                self.code(e);
            }
            i.timers.iter().flat_map(|t| &d.timer_code[*t as usize]).for_each(|e| self.code(e));
        }
        d.trees[t as usize].asked_room.iter().flatten().for_each(|e| self.code(e));
        d.trees[t as usize].room_at.iter().for_each(|f| self.function(*f));
        for p in d.popups.iter().filter(|p| d.inst(p.inst).home == Home::Tree(t)) {
            self.code(&p.position);
            self.tree(p.tree);
        }
    }
}

/// Whether a value of one type is the same once it is kept as the other.
pub fn keeps_alike(from: &Type, to: &Type) -> bool {
    let whole = |t: &Type| matches!(t, Type::Int | Type::Duration);
    from == to || from.is_number() && to.is_number() && !whole(to) || matches!((from, to), (Type::Color, Type::Brush))
}

/// More than this and a property reads itself.
const TOO_DEEP: u32 = 500;

fn replace(e: &mut Expr, instead: &HashMap<Id, Expr>, depth: u32) {
    if let Expr::Prop(p) = e {
        if let Some(v) = instead.get(p) {
            assert!(depth < TOO_DEEP, "a property reads itself");
            *e = v.clone();
            return replace(e, instead, depth + 1);
        }
    }
    e.visit_mut(&mut |e| replace(e, instead, depth));
}

/// What the types of expressions depend on.
struct Kinds {
    types: Vec<Type>,
    results: Vec<Type>,
}

impl Kinds {
    fn number(&self, e: &Expr) -> bool {
        match e {
            Expr::Prop(p) => self.types[*p as usize].is_number(),
            Expr::Call(f, _) => self.results[*f as usize].is_number(),
            Expr::Num(_) => true,
            Expr::Arg(_, t) | Expr::Local(_, t) | Expr::Field(_, _, t) | Expr::Binary(_, _, _, t) => t.is_number(),
            Expr::Cast(_, t) | Expr::MinMax(_, t, _) | Expr::Func(_, _, t) => t.is_number(),
            _ => false,
        }
    }
}

/// Works out what does not depend on anything that changes. `value` knows
/// what some expressions are worth.
fn fold(e: &mut Expr, locals: &mut HashMap<Id, Option<Expr>>, k: &Kinds, value: &dyn Fn(&Expr) -> Option<Expr>) {
    use Expr::*;
    if let Let(i, v) = e {
        fold(v, locals, k, value);
        locals.insert(*i, known(v).then(|| (**v).clone()));
        return;
    }
    e.visit_mut(&mut |e| fold(e, locals, k, value));
    if let Local(i, _) = e {
        if let Some(Some(v)) = locals.get(i) {
            *e = v.clone();
        }
        return;
    }
    if let Some(v) = value(e) {
        *e = v;
        return;
    }
    let take = |e: &mut Expr| std::mem::replace(e, Void);
    let new = match e {
        Field(b, i, _) => match &mut **b {
            Struct(_, v) if v.iter().all(pure) => take(&mut v[*i as usize]),
            Room(v) if v.iter().all(pure) => take(&mut v[*i as usize]),
            _ => return,
        },
        Not(b) => match &mut **b {
            Bool(b) => Bool(!*b),
            Not(b) => take(b),
            _ => return,
        },
        Neg(b) => match **b {
            Num(n) => Num(-n),
            _ => return,
        },
        Cast(b, ty) => match (&**b, &*ty) {
            (Num(n), Type::Int) => Num((*n as i32) as f64),
            (Num(_), t) if t.is_number() => take(b),
            (Color(_), Type::Color | Type::Brush) => take(b),
            (Enum(e, i), Type::String) => Str(e.values[*i as usize]),
            _ => return,
        },
        If(v) => {
            let [c, a, b] = &mut **v;
            match c {
                Bool(true) => take(a),
                Bool(false) => take(b),
                c if a == b && pure(c) => take(a),
                _ => return,
            }
        }
        MinMax(is_max, ty, v) => match (&v[0], &v[1]) {
            (Num(a), Num(b)) => {
                let n = if *is_max { a.max(*b) } else { a.min(*b) };
                match literal(ty, &Num(n)) {
                    Some(e) => e,
                    None => return,
                }
            }
            _ => return,
        },
        Func(f, v, _) => match (*f, &v[..]) {
            (func::ROUND, [Num(n)]) => Num(n.round()),
            (func::FLOOR, [Num(n)]) => Num(n.floor()),
            (func::CEIL, [Num(n)]) => Num(n.ceil()),
            (func::ABS, [Num(n)]) => Num(n.abs()),
            (func::BLANK, [Str(s)]) => Bool(s.is_empty()),
            _ => return,
        },
        Block(v) => {
            let last = v.len().saturating_sub(1);
            let mut i = 0;
            // Values set and never read, and what does nothing.
            let read: HashSet<Id> = {
                let mut all = HashSet::new();
                v.iter().for_each(|e| {
                    e.walk(&mut |e| {
                        if let Local(i, _) = e {
                            all.insert(*i);
                        }
                    })
                });
                all
            };
            v.retain(|e| {
                i += 1;
                if i - 1 == last {
                    return true;
                }
                match e {
                    Let(n, v) => read.contains(n) || !pure(v),
                    e => !pure(e),
                }
            });
            match v.len() {
                0 => Void,
                1 if !matches!(v[0], Let(..)) => take(&mut v[0]),
                _ => return,
            }
        }
        Binary(op, a, b, ty) => match operation(*op, a, b, ty, k) {
            Some(e) => e,
            None => return,
        },
        _ => return,
    };
    *e = new;
}

fn operation(op: char, a: &mut Expr, b: &mut Expr, ty: &Type, k: &Kinds) -> Option<Expr> {
    use Expr::*;
    let take = |e: &mut Expr| Some(std::mem::replace(e, Void));
    if let (Num(x), Num(y)) = (&*a, &*b) {
        let (x, y) = (*x, *y);
        let same = (x - y).abs() < 1e-6;
        let n = match op {
            '=' => return Some(Bool(same)),
            '!' => return Some(Bool(!same)),
            '<' => return Some(Bool(x < y)),
            '>' => return Some(Bool(x > y)),
            'L' => return Some(Bool(x <= y)),
            'G' => return Some(Bool(x >= y)),
            '+' => x + y,
            '-' => x - y,
            '*' => x * y,
            '/' => x / y,
            _ => return None,
        };
        return n.is_finite().then_some(Num(n));
    }
    let number = ty.is_number();
    match (op, &*a, &*b) {
        ('&', Bool(true), _) | ('|', Bool(false), _) => take(b),
        ('&', Bool(false), _) => Some(Bool(false)),
        ('|', Bool(true), _) => Some(Bool(true)),
        ('&', _, Bool(true)) | ('|', _, Bool(false)) => take(a),
        ('=', x, y) if known(x) && known(y) => Some(Bool(x == y)),
        ('!', x, y) if known(x) && known(y) => Some(Bool(x != y)),
        ('=', _, Bool(true)) | ('!', _, Bool(false)) => take(a),
        ('=', _, Bool(false)) | ('!', _, Bool(true)) => Some(Not(Box::new(take(a)?))),
        ('+', Str(x), Str(y)) => Some(Str(crate::types::name(&format!("{x}{y}")))),
        ('+' | '-', x, Num(0.0)) if number && k.number(x) => take(a),
        ('+', Num(0.0), y) if number && k.number(y) => take(b),
        ('*' | '/', x, Num(1.0)) if number && k.number(x) => take(a),
        ('*', Num(1.0), y) if number && k.number(y) => take(b),
        _ => None,
    }
}
