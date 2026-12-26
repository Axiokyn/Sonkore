// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns what the design says about sizes, places, opacity, clips… into plain
//! properties and elements the engine knows.
//!
//! The rules it follows (which size something has when nobody says it, what a
//! layout asks for, in which order things are wrapped) are in docs/gui.md.

use crate::defs::{func, path};
use crate::design::{Design, Function, Limits};
use crate::ir::{Cell, Cells, Expr, Id, binary, choice, max, min, num};
use crate::lex::{Pos, Result, error};
use crate::types::{self, Base, Type, structure};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The parts of the room something asks for (see `types::ROOM`).
const LEAST: u32 = 0;
const WANTED: u32 = 1;
const MOST: u32 = 2;
const GROW: u32 = 3;

const H: usize = 0;
const V: usize = 1;

const SIZE: [&str; 2] = ["width", "height"];
const PLACE: [&str; 2] = ["x", "y"];
const ROOM: [&str; 2] = ["room-h", "room-v"];
const PADDING: [[&str; 2]; 2] = [["padding-left", "padding-right"], ["padding-top", "padding-bottom"]];
const CORNERS: [&str; 4] = ["radius-top-left", "radius-top-right", "radius-bottom-right", "radius-bottom-left"];

/// The biggest size.
const HUGE: f64 = f32::MAX as f64;

/// What a constant element says of its size.
fn any_size() -> Expr {
    Expr::Room(Box::new([0.0, 0.0, HUGE, 1.0].map(num)))
}

fn field(e: Expr, i: u32) -> Expr {
    match e {
        Expr::Room(v) => v[i as usize].clone(),
        e => Expr::Field(Box::new(e), i, Type::Float),
    }
}

fn less(a: Expr, b: Expr) -> Expr {
    binary('-', a, b, Type::Length)
}

/// What the passes find out about the elements.
#[derive(Default)]
struct Notes {
    /// Whether something in an element is as tall as its width asks.
    tall_inside: HashMap<Id, bool>,
    /// The function with the vertical room for a width.
    at_width: HashMap<Id, Option<Id>>,
}

impl Design {
    pub fn lower(&mut self) -> Result<()> {
        self.linked = self.props.iter().flat_map(|p| p.links.iter().copied()).collect();
        let trees = 0..self.trees.len() as Id;
        let all: Vec<Id> = trees.clone().flat_map(|t| self.nodes_of(t)).collect();
        for n in &all {
            self.path(*n);
            self.corners(*n);
            self.fills(*n);
            self.colors(*n)?;
        }
        for n in &all {
            if self.node(*n).base == Base::Mover {
                self.mover(*n)?;
            }
        }
        // Who is around has to be done before.
        for t in self.outside_in() {
            for n in self.nodes_of(t) {
                if self.node(n).base.is_layout() {
                    self.layout(n)?;
                }
            }
        }
        for t in self.outside_in() {
            for n in self.nodes_of(t) {
                self.geometry(n)?;
            }
        }
        let mut notes = Notes::default();
        for t in trees.clone() {
            for n in self.nodes_of(t) {
                if self.node(n).base.is_layout() {
                    self.solve(n, &mut notes);
                }
            }
            self.tree_room(t, &mut notes);
        }
        for t in trees.clone() {
            for n in self.nodes_of(t) {
                self.single_cell(n);
            }
        }
        for t in trees.clone() {
            self.wrap(t);
            for n in self.nodes_of(t) {
                self.accessible_text(n);
            }
        }
        for n in self.timers.clone() {
            self.known(n, "running");
            self.known(n, "interval");
        }
        for t in trees.clone() {
            for n in self.nodes_of(t) {
                self.not_empty(n);
            }
        }
        self.defaults();
        self.fixed_windows();
        let asked = self.asked();
        for t in trees {
            self.drop_useless(t, &asked);
        }
        Ok(())
    }

    /// The trees, each after the one that has it.
    fn outside_in(&self) -> Vec<Id> {
        let mut all: Vec<Id> = self.windows.iter().map(|w| w.1).collect();
        let mut inside: HashMap<Id, Vec<Id>> = HashMap::new();
        for r in &self.reps {
            inside.entry(self.node(r.node).tree).or_default().push(r.tree);
        }
        for p in &self.popups {
            inside.entry(self.node(p.anchor).tree).or_default().push(p.tree);
        }
        let mut i = 0;
        while i < all.len() {
            all.extend(inside.get(&all[i]).into_iter().flatten());
            i += 1;
        }
        all
    }

    /// The property, if the design gives it a value.
    fn bound(&self, n: Id, what: &str) -> Option<Id> {
        self.node(n).has(what).filter(|p| self.prop(*p).value.is_some() || !self.prop(*p).links.is_empty())
    }

    /// The same, or some code does.
    fn touched(&self, n: Id, what: &str) -> Option<Id> {
        let linked = |p: Id| self.linked.contains(&p);
        self.node(n).has(what).filter(|p| self.bound(n, what).is_some() || self.prop(*p).set || linked(*p))
    }

    fn known(&mut self, n: Id, what: &str) -> Id {
        self.own(n, what).unwrap_or_else(|| panic!("{:?} has no {what}", self.node(n).base))
    }

    fn give(&mut self, n: Id, what: &str, value: Expr) -> Id {
        let p = self.known(n, what);
        self.prop_mut(p).value = Some(value);
        p
    }

    fn give_unless_bound(&mut self, n: Id, what: &str, value: Expr) {
        if self.bound(n, what).is_none() {
            self.give(n, what, value);
        }
    }

    fn root(&self, tree: Id) -> Id {
        self.trees[tree as usize].root
    }

    /// The element itself, or the one a `for` or an `if` repeats.
    fn body(&self, n: Id) -> Id {
        match self.node(n).base {
            Base::Repeater => self.root(self.reps[self.node(n).which as usize].tree),
            _ => n,
        }
    }

    /// The element around, also for the first one of what is repeated.
    fn around(&self, n: Id) -> Option<Id> {
        let x = self.node(n);
        if x.parent.is_some() {
            return x.parent;
        }
        let rep = self.reps.iter().find(|r| r.tree == x.tree)?;
        self.node(rep.node).parent
    }

    // --- Before the layouts -----------------------------------------------------------

    fn path(&mut self, n: Id) {
        if self.node(n).base != Base::Path {
            return;
        }
        if let Some(p) = self.bound(n, "drawing") {
            self.give(n, "elements", Expr::Cast(Box::new(Expr::Prop(p)), Type::Path));
            return;
        }
        let mut all = Vec::new();
        for piece in self.node(n).pieces.clone() {
            let (kind, fields): (u32, &[&str]) = match self.node(piece).base {
                Base::PathStart => (path::MOVE, &["x", "y"]),
                Base::PathLine => (path::LINE, &["x", "y"]),
                _ => (path::ARC, &["large-arc", "radius-x", "radius-y", "sweep", "x", "x-rotation", "y"]),
            };
            let values = fields.iter().map(|f| Expr::Prop(self.known(piece, f))).collect();
            all.push((kind, values));
        }
        if !all.is_empty() {
            self.give(n, "elements", Expr::Path(all));
        }
    }

    /// Nothing gives a text a color but the design.
    fn colors(&self, n: Id) -> Result<()> {
        let all: &[&str] = match self.node(n).base {
            Base::Text => &["color"],
            Base::Input => &["color", "selected-background", "selected-color"],
            Base::Window => &["background"],
            _ => &[],
        };
        match all.iter().find(|c| self.bound(n, c).is_none()) {
            Some(c) => error(&self.written(n), format!("it has no {c}")),
            None => Ok(()),
        }
    }

    /// A corner nobody speaks of is as the others.
    fn corners(&mut self, n: Id) {
        if self.node(n).base != Base::Box || CORNERS.iter().all(|c| self.bound(n, c).is_none()) {
            return;
        }
        if let Some(all) = self.bound(n, "roundness") {
            for c in CORNERS {
                self.give_unless_bound(n, c, Expr::Prop(all));
            }
        }
    }

    /// `wanted-width: 100%`: as wide as what is around.
    fn fills(&mut self, n: Id) {
        for (axis, what) in ["wanted-width", "wanted-height"].iter().enumerate() {
            if let Some(p) = self.node(n).has(what).filter(|p| self.prop(*p).percent) {
                let p = self.prop_mut(p);
                (p.percent, p.value) = (false, None);
                self.node_mut(n).fill[axis] = true;
            }
        }
    }

    /// Its children go in an element of their own, that moves.
    fn mover(&mut self, n: Id) -> Result<()> {
        let children = std::mem::take(&mut self.node_mut(n).children);
        let layouts: Vec<Id> = children.iter().copied().filter(|c| self.node(*c).base.is_layout()).collect();
        let of = |d: &mut Design, what: &str| -> Vec<Expr> {
            layouts.iter().map(|l| Expr::Prop(d.known(*l, what))).collect()
        };
        for axis in [V, H] {
            if self.bound(n, SIZE[axis]).is_some() {
                continue;
            }
            for what in [["max-width", "wanted-width"], ["max-height", "wanted-height"]][axis] {
                if let Some(e) = of(self, what).into_iter().reduce(min) {
                    self.give_unless_bound(n, what, e);
                }
            }
        }
        let rows: Vec<Id> = children.iter().copied().filter(|c| self.list_of(*c) == Some(n)).collect();
        for axis in [H, V] {
            let all = self.known(n, ["content-width", "content-height"][axis]);
            if !rows.is_empty() && self.prop(all).value.is_none() {
                // The rows in sight say it.
                self.prop_mut(all).given = true;
            }
            let size = Expr::Prop(self.known(n, SIZE[axis]));
            let e = of(self, ["min-width", "min-height"][axis]).into_iter().fold(size, max);
            self.give_unless_bound(n, ["content-width", "content-height"][axis], e);
        }
        let (tree, inst, number) = (self.node(n).tree, self.node(n).inst, self.node(n).number);
        let content = self.add_node(Base::Content, tree, inst, number);
        let place = ["content-x", "content-y", "content-width", "content-height"].map(|p| Some(self.known(n, p)));
        let x = self.node_mut(content);
        x.part = "content";
        x.place = place;
        if !rows.is_empty() {
            // The rows are where they are seen: far down a long list there
            // are not enough digits for anything else.
            (x.place[1], x.place[3]) = (None, None);
        }
        x.children = children.clone();
        for c in children {
            self.node_mut(c).parent = Some(content);
        }
        self.attach(content, n);
        for r in rows {
            self.list_row(n, r)?;
        }
        Ok(())
    }

    /// The list a repeater gives its rows to.
    fn list_of(&self, n: Id) -> Option<Id> {
        let rep = self.reps.get(self.node(n).which as usize).filter(|_| self.node(n).base == Base::Repeater)?;
        rep.list.as_ref().map(|l| l.pane)
    }

    /// A row of a list: as wide as the list and as tall as it asks for,
    /// unless it says something else.
    fn list_row(&mut self, pane: Id, rep: Id) -> Result<()> {
        let e = self.body(rep);
        if self.bound(e, "y").is_some() {
            return error(&self.written(e), "the list around already says its y");
        }
        let y = self.known(e, "y");
        self.prop_mut(y).given = true;
        let wanted = Expr::Prop(self.known(e, "wanted-height"));
        self.give_unless_bound(e, "height", wanted);
        let width = Expr::Prop(self.known(pane, "width"));
        self.give_unless_bound(e, "width", width);
        let l = self.limits(e, true);
        let x = self.node_mut(e);
        (x.cell, x.limits) = (true, l);
        Ok(())
    }

    /// The property with the size of an element, for those inside.
    fn size_of(&mut self, n: Id, axis: usize) -> Id {
        match self.node(n).base {
            Base::Content => {
                let pane = self.node(n).parent.expect("it is inside what moves it");
                self.known(pane, ["content-width", "content-height"][axis])
            }
            _ => self.known(n, SIZE[axis]),
        }
    }

    // --- Layouts ----------------------------------------------------------------------

    /// What an element says of its sizes; `sizes`: a size of its own is also
    /// the least and the most it can have.
    fn limits(&self, n: Id, sizes: bool) -> Limits {
        let of = |a: &str, b: &str| [self.bound(n, a), self.bound(n, b)];
        let mut l = Limits {
            min: of("min-width", "min-height"),
            max: of("max-width", "max-height"),
            wants: of("wanted-width", "wanted-height"),
            stretch: of("grow-across", "grow-down"),
            fixed: [false; 2],
        };
        for axis in [H, V] {
            if let Some(p) = self.bound(n, SIZE[axis]) {
                l.fixed[axis] = true;
                if sizes {
                    l.min[axis] = Some(p);
                    if !self.prop(p).percent {
                        l.max[axis] = Some(p);
                    }
                }
            }
        }
        l
    }

    /// A layout's padding on a side, if it has one.
    fn pad(&self, n: Id, axis: usize, end: usize) -> Option<Expr> {
        self.bound(n, PADDING[axis][end]).or_else(|| self.bound(n, "padding")).map(Expr::Prop)
    }

    fn pads(&self, n: Id, axis: usize) -> [Expr; 2] {
        [0, 1].map(|end| self.pad(n, axis, end).unwrap_or(num(0.0)))
    }

    fn without_pads(&self, n: Id, axis: usize, size: Expr) -> Expr {
        [0, 1].into_iter().filter_map(|end| self.pad(n, axis, end)).fold(size, less)
    }

    /// Notes what a layout places and tells each one where it goes.
    fn layout(&mut self, n: Id) -> Result<()> {
        let main = (self.node(n).base == Base::Down) as usize;
        let across = 1 - main;
        let places = self.known(n, "places");
        let size = Expr::Prop(self.known(n, SIZE[across]));
        let size = self.without_pads(n, across, size);
        for (i, c) in self.node(n).children.clone().into_iter().enumerate() {
            let e = self.body(c);
            for axis in [H, V] {
                if self.bound(e, SIZE[axis]).is_some_and(|p| self.prop(p).percent) {
                    return error(&self.written(e), "a part of what is around is not for what a layout places");
                }
            }
            let l = self.limits(e, true);
            let index = i as u32 * 2;
            let entry = |d: &mut Design, k: u32| -> Result<Expr> {
                Ok(match d.node(c).base {
                    Base::Repeater => {
                        let rep = d.node(c).which;
                        let row = match d.reps[rep as usize].names {
                            Some(_) => Expr::Prop(d.row(rep, true)?.0),
                            None => num(0.0),
                        };
                        Expr::PlacedRow(places, k, Box::new(row))
                    }
                    _ => Expr::Placed(places, k),
                })
            };
            if self.bound(e, PLACE[main]).is_some() {
                return error(&self.written(e), format!("the layout around already says its {}", PLACE[main]));
            }
            let x = entry(self, index)?;
            self.give(e, PLACE[main], x);
            if !l.fixed[main] {
                let x = entry(self, index + 1)?;
                self.give(e, SIZE[main], x);
            }
            if let Some(begin) = self.pad(n, across, 0) {
                self.give_unless_bound(e, PLACE[across], begin);
            }
            if !l.fixed[across] {
                let mut s = size.clone();
                if let Some(p) = l.max[across] {
                    s = min(s, Expr::Prop(p));
                }
                if let Some(p) = l.min[across] {
                    s = max(s, Expr::Prop(p));
                }
                self.give(e, SIZE[across], s);
            }
            self.node_mut(e).cell = true;
            self.node_mut(e).limits = l;
        }
        self.known(n, ROOM[H]);
        self.known(n, ROOM[V]);
        self.node_mut(n).fill = [true; 2];
        Ok(())
    }

    /// Where an element is written.
    fn written(&self, n: Id) -> Pos {
        self.node(n).layers.first().map(|l| l.element.at.clone()).unwrap_or_default()
    }

    // --- Sizes and places nobody says ---------------------------------------------------

    fn geometry(&mut self, n: Id) -> Result<()> {
        let base = self.node(n).base;
        if matches!(base, Base::Repeater) {
            return Ok(());
        }
        let around = self.around(n);
        let mut full = [false; 2];
        for axis in [H, V] {
            full[axis] = self.part_of(n, around, axis)?;
        }
        self.room_inside(n);
        if base == Base::Content {
            return Ok(());
        }
        if let Some(around) = around {
            let cell = self.node(n).cell;
            match base {
                Base::Text | Base::Image => {
                    let has = [H, V].map(|axis| self.bound(n, SIZE[axis]).is_some());
                    match (cell, has) {
                        (true, [true, true]) => {}
                        (true, _) => {
                            if base == Base::Image {
                                self.give_unless_bound(n, "fitting", Expr::Enum(&types::FITTING, 1));
                            }
                        }
                        (false, [true, false]) if base == Base::Image => self.keep_shape(n, V),
                        (false, [false, true]) if base == Base::Image => self.keep_shape(n, H),
                        _ => {
                            self.wanted_size(n, H);
                            self.wanted_size(n, V);
                        }
                    }
                }
                Base::Empty | Base::Down | Base::Across => {
                    for axis in [H, V] {
                        if self.node(n).fill[axis] {
                            full[axis] |= self.fill(n, around, axis);
                        } else {
                            self.wanted_size(n, axis);
                        }
                    }
                }
                _ if cell => {}
                _ => {
                    for axis in [H, V] {
                        full[axis] |= self.fill(n, around, axis);
                    }
                }
            }
            if !cell {
                for axis in [H, V] {
                    if !full[axis] && self.bound(n, PLACE[axis]).is_none() {
                        let (outer, own) = (self.size_of(around, axis), self.known(n, SIZE[axis]));
                        let rest = less(Expr::Prop(outer), Expr::Prop(own));
                        self.give(n, PLACE[axis], binary('/', rest, num(2.0), Type::Length));
                    }
                }
            }
        }
        for (i, what) in ["x", "y", "width", "height"].iter().enumerate() {
            // Windows are placed by the system, and popups when they open.
            let p = self.node(n).has(what).filter(|_| i > 1 || around.is_some());
            self.node_mut(n).place[i] = p;
        }
        if base == Base::Popup {
            let at = PLACE.map(|p| self.bound(n, p).map_or(num(0.0), Expr::Prop));
            let popup = self.node(n).which as usize;
            self.popups[popup].position = Expr::Struct(structure("Point"), at.to_vec());
        }
        Ok(())
    }

    /// `width: 50%`: whether it is all of it.
    fn part_of(&mut self, n: Id, around: Option<Id>, axis: usize) -> Result<bool> {
        let Some(p) = self.bound(n, SIZE[axis]).filter(|p| self.prop(*p).percent) else { return Ok(false) };
        let Some(mut around) = around else {
            return error(&self.written(n), "a part of what is around, and there is nothing around");
        };
        let part = self.prop_mut(p).value.take().expect("it is bound");
        self.prop_mut(p).percent = false;
        let moves = self.node(around).base == Base::Content;
        if moves {
            around = self.node(around).parent.expect("it is inside what moves it");
        }
        let all = part == Expr::Num(100.0);
        let size = Expr::Prop(self.size_of(around, axis));
        let part = Expr::Cast(Box::new(binary('*', part, num(0.01), Type::Float)), Type::Float);
        self.prop_mut(p).value = Some(if all { size } else { binary('*', part, size, Type::Length) });
        Ok(all && !moves)
    }

    /// As big as what is around, unless it says something else; whether it is.
    fn fill(&mut self, n: Id, around: Id, axis: usize) -> bool {
        let outer = Expr::Prop(self.size_of(around, axis));
        if let Some(p) = self.bound(n, SIZE[axis]) {
            return self.prop(p).value.as_ref() == Some(&outer);
        }
        self.give(n, SIZE[axis], outer);
        true
    }

    fn wanted_size(&mut self, n: Id, axis: usize) {
        if self.bound(n, SIZE[axis]).is_none() {
            let of = |d: &mut Design, what: [&str; 2]| Expr::Prop(d.known(n, what[axis]));
            let wanted = of(self, ["wanted-width", "wanted-height"]);
            let least = of(self, ["min-width", "min-height"]);
            self.give(n, SIZE[axis], max(wanted, least));
        }
    }

    /// The size of a picture in a direction, from the other one.
    fn keep_shape(&mut self, n: Id, axis: usize) {
        let ty = structure("ImageSize");
        let source = Expr::Prop(self.known(n, "source"));
        let size = Expr::Func(func::IMAGE_SIZE, vec![source], ty);
        // Its fields are height and width.
        let of = |axis: usize| Expr::Field(Box::new(size.clone()), 1 - axis as u32, Type::Int);
        let given = Expr::Prop(self.known(n, SIZE[1 - axis]));
        let shape = binary('/', of(axis), of(1 - axis), Type::Float);
        self.give(n, SIZE[axis], binary('*', shape, given, Type::Length));
    }

    /// The property with what an element without anything inside asks for.
    fn own_room(&mut self, n: Id, axis: usize) -> Expr {
        if self.node(n).base.is_constant() {
            return any_size();
        }
        let what = ["own-room-h", "own-room-v"][axis];
        if self.node(n).has(what).is_none() {
            let e = self.own_room_at(n, axis, num(-1.0));
            self.give(n, what, e);
        }
        Expr::Prop(self.known(n, what))
    }

    fn own_room_at(&self, n: Id, axis: usize, across: Expr) -> Expr {
        Expr::Item([func::OWN_ROOM_H, func::OWN_ROOM_V][axis], n, vec![across], Type::Room)
    }

    /// `asked_room` with what an element says of itself instead.
    fn restricted(&mut self, asked_room: Expr, l: &Limits, axis: usize) -> Expr {
        let given = [(MOST, l.max), (LEAST, l.min), (WANTED, l.wants), (GROW, l.stretch)];
        if given.iter().all(|g| g.1[axis].is_none()) {
            return asked_room;
        }
        let (first, base) = match asked_room {
            Expr::Room(_) => (None, asked_room),
            e => {
                let i = self.local();
                (Some(Expr::Let(i, Box::new(e))), Expr::Local(i, Type::Room))
            }
        };
        let mut all: [Expr; 4] = std::array::from_fn(|i| field(base.clone(), i as u32));
        for (i, p) in given {
            if let Some(p) = p[axis] {
                all[i as usize] = Expr::Prop(p);
            }
        }
        let asked_room = Expr::Room(Box::new(all));
        match first {
            Some(l) => Expr::Block(vec![l, asked_room]),
            None => asked_room,
        }
    }

    /// What an element that is not a layout asks for, from what is inside.
    fn room_inside(&mut self, n: Id) {
        if self.node(n).has(ROOM[H]).is_some() || matches!(self.node(n).base, Base::Content | Base::Repeater) {
            return;
        }
        let free = |d: &Design, c: &Id| d.bound(*c, "x").is_none() && d.bound(*c, "y").is_none();
        let children: Vec<Id> = self.node(n).children.iter().copied().filter(|c| free(self, c)).collect();
        for c in &children {
            self.room_inside(*c);
        }
        let mut parts: [Vec<Expr>; 2] = Default::default();
        let mut any = false;
        for c in children {
            if matches!(self.node(c).base, Base::Repeater | Base::Content) {
                continue;
            }
            if let (Some(h), Some(v)) = (self.node(c).has(ROOM[H]), self.node(c).has(ROOM[V])) {
                any = true;
                let l = self.limits(c, false);
                for (axis, p) in [h, v].into_iter().enumerate() {
                    let asked_room = match l.fixed[axis] {
                        true => self.restricted(Expr::Prop(p), &l, axis),
                        false => Expr::Prop(p),
                    };
                    parts[axis].push(asked_room);
                }
                continue;
            }
            let l = self.limits(c, true);
            for axis in [H, V] {
                let asked_room = if [&l.min, &l.max, &l.wants, &l.stretch].iter().any(|x| x[axis].is_some()) {
                    let of = |d: &mut Design, what: [&str; 2]| Expr::Prop(d.known(c, what[axis]));
                    Expr::Room(Box::new([
                        of(self, ["min-width", "min-height"]),
                        of(self, ["wanted-width", "wanted-height"]),
                        of(self, ["max-width", "max-height"]),
                        of(self, ["grow-across", "grow-down"]),
                    ]))
                } else if matches!(self.node(c).base, Base::Text | Base::Image) {
                    self.own_room(c, axis)
                } else {
                    continue;
                };
                any = true;
                parts[axis].push(asked_room);
            }
        }
        if !any {
            return;
        }
        let l = self.limits(n, true);
        for (axis, parts) in parts.into_iter().enumerate() {
            let mut own = self.own_room(n, axis);
            if !l.fixed[axis] {
                own = self.restricted(own, &l, axis);
            }
            let e = parts.into_iter().fold(own, |a, b| binary('+', a, b, Type::Room));
            self.give(n, ROOM[axis], e);
        }
    }

    // --- What layouts work out ------------------------------------------------------------

    /// Whether an element, or something in it, is as tall as its width asks.
    fn tall_inside(&self, n: Id, notes: &mut Notes) -> bool {
        if let Some(yes) = notes.tall_inside.get(&n) {
            return *yes;
        }
        let mut yes = self.tall(n);
        let mut inside = self.node(n).children.clone();
        if self.node(n).base == Base::Repeater {
            inside.push(self.body(n));
        }
        for c in inside {
            yes |= self.tall_inside(c, notes);
        }
        notes.tall_inside.insert(n, yes);
        yes
    }

    fn tall(&self, n: Id) -> bool {
        match self.node(n).base {
            Base::Text | Base::Input => self.bound(n, "wrap").is_some(),
            Base::Image => self.bound(n, "height").is_none(),
            _ => false,
        }
    }

    /// The function with the vertical room of an element for a width,
    /// if it depends on it.
    fn at_width(&mut self, n: Id, notes: &mut Notes) -> Option<Id> {
        if let Some(f) = notes.at_width.get(&n) {
            return *f;
        }
        let asked_room = self.node(n).has(ROOM[V]).filter(|_| self.tall_inside(n, notes));
        let Some(asked_room) = asked_room else {
            notes.at_width.insert(n, None);
            return None;
        };
        let f = self.width_function(self.node(n).inst);
        notes.at_width.insert(n, Some(f));
        let width = Expr::Arg(0, Type::Length);
        let e = match self.node(n).base.is_layout() {
            true => self.layout_room(n, V, Some(width), notes),
            false => {
                let mut e = self.prop(asked_room).value.clone().expect("what is inside says it");
                self.for_width(&mut e, &width, notes);
                e
            }
        };
        self.functions[f as usize].value = Some(e);
        Some(f)
    }

    fn width_function(&mut self, inst: Id) -> Id {
        self.add_function(Function {
            args: Rc::new(vec![("width", Type::Length)]),
            result: Type::Room,
            code: None,
            inst,
            public: false,
            value: None,
        })
    }

    /// Changes the vertical rooms in an expression for those of a width.
    fn for_width(&mut self, e: &mut Expr, width: &Expr, notes: &mut Notes) {
        let at = |f: Id| Expr::Call(f, vec![width.clone()]);
        if let Expr::Prop(p) = *e {
            let (node, what, native) = (self.prop(p).node, self.prop(p).name, self.prop(p).key.1.is_empty());
            let i = match what {
                _ if !native => return,
                "min-height" => LEAST,
                "wanted-height" => WANTED,
                "max-height" => MOST,
                "grow-down" => GROW,
                "room-v" => {
                    if let Some(f) = self.at_width(node, notes) {
                        *e = at(f);
                    }
                    return;
                }
                _ => return,
            };
            if let Some(mut own) = self.prop(p).value.clone() {
                self.for_width(&mut own, width, notes);
                *e = own;
            } else if self.prop(p).links.is_empty() {
                if let Some(f) = self.at_width(node, notes) {
                    *e = field(at(f), i);
                }
            }
            return;
        }
        if let Expr::Item(func::OWN_ROOM_V, n, args, _) = e {
            if self.tall(*n) {
                args[0] = width.clone();
            }
            return;
        }
        e.visit_mut(&mut |e| self.for_width(e, width, notes));
    }

    /// Whether what a layout places can be asked how tall it is for a width.
    fn measured(&mut self, c: Id, notes: &mut Notes) -> bool {
        let e = self.body(c);
        if self.at_width(e, notes).is_some() {
            return true;
        }
        self.node(e).has(ROOM[V]).is_none() && !self.node(e).base.is_constant()
    }

    /// What an element asks for; `width`: how tall it is with that one.
    fn room_of(&mut self, n: Id, axis: usize, width: Option<Expr>, notes: &mut Notes) -> Expr {
        if let Some(w) = width {
            if let Some(f) = self.at_width(n, notes) {
                return Expr::Call(f, vec![w]);
            }
            if self.node(n).has(ROOM[axis]).is_none() && !self.node(n).base.is_constant() {
                return self.own_room_at(n, axis, w);
            }
        }
        match self.node(n).has(ROOM[axis]) {
            Some(p) => Expr::Prop(p),
            None => self.own_room(n, axis),
        }
    }

    fn cell_room(&mut self, c: Id, axis: usize, width: Option<&Expr>, notes: &mut Notes) -> Expr {
        let width = width.filter(|_| axis == V && self.measured(c, notes)).cloned();
        let asked_room = self.room_of(c, axis, width, notes);
        let l = self.node(c).limits.clone();
        self.restricted(asked_room, &l, axis)
    }

    fn cells(&mut self, n: Id, axis: usize, width: Option<&Expr>, notes: &mut Notes) -> Vec<Cell> {
        let mut all = Vec::new();
        for c in self.node(n).children.clone() {
            all.push(match self.node(c).base {
                Base::Repeater => Cell::Forever(self.node(c).which),
                _ => Cell::Static(self.cell_room(c, axis, width, notes)),
            });
        }
        all
    }

    /// Whether some repeated cell is as tall as its width asks.
    fn repeats_tall(&mut self, n: Id, notes: &mut Notes) -> bool {
        self.node(n).children.clone().into_iter().any(|c| {
            let e = self.body(c);
            let wraps = match self.node(e).base {
                Base::Image => true,
                Base::Text | Base::Input => self.touched(e, "wrap").is_some(),
                _ => false,
            };
            e != c && self.measured(c, notes) && (self.at_width(e, notes).is_some() || wraps)
        })
    }

    fn alignment(&self, n: Id) -> Expr {
        self.bound(n, "align").map_or(Expr::Enum(&types::ALIGNMENT, 0), Expr::Prop)
    }

    fn spacing(&self, n: Id) -> Expr {
        self.bound(n, "spacing").map_or(num(0.0), Expr::Prop)
    }

    /// What a layout asks for.
    fn layout_room(&mut self, n: Id, axis: usize, width: Option<Expr>, notes: &mut Notes) -> Expr {
        let main = (self.node(n).base == Base::Down) as usize;
        let [begin, end] = self.pads(n, axis);
        let vertical = axis == V;
        if vertical && main == H {
            let all = self.node(n).children.clone();
            let measures = all.into_iter().any(|c| self.measured(c, notes));
            if let Some(w) = width.clone().filter(|_| measures) {
                // How wide each one is at that width, then how tall with it.
                let list = self.cells(n, H, None, notes);
                let known = self.local();
                let wide = Expr::Local(known, Type::Length);
                let tall = self.cells(n, V, Some(&wide), notes);
                let [left, right] = self.pads(n, H);
                let cells = Cells { vertical: false, across: None, list };
                let data = Box::new([self.alignment(n), w, self.spacing(n), left, right]);
                return Expr::RoomMeasured(data, cells, Box::new([begin, end]), known, tall);
            }
        }
        let width = width.map(|w| self.without_pads(n, H, w));
        let list = self.cells(n, axis, width.as_ref(), notes);
        let across = width.filter(|_| vertical && main == V && self.repeats_tall(n, notes)).map(Box::new);
        let cells = Cells { vertical, across, list };
        match axis == main {
            true => Expr::RoomAlong(Box::new([self.alignment(n), self.spacing(n), begin, end]), cells),
            false => Expr::RoomAcross(Box::new([begin, end]), cells),
        }
    }

    /// What a layout asks for and where it places each thing.
    fn solve(&mut self, n: Id, notes: &mut Notes) {
        for axis in [H, V] {
            let e = self.layout_room(n, axis, None, notes);
            self.give(n, ROOM[axis], e);
        }
        let main = (self.node(n).base == Base::Down) as usize;
        let list = self.cells(n, main, None, notes);
        let across = match main == V && self.repeats_tall(n, notes) {
            true => {
                let width = Expr::Prop(self.known(n, "width"));
                Some(Box::new(self.without_pads(n, H, width)))
            }
            false => None,
        };
        let [begin, end] = self.pads(n, main);
        let size = Expr::Prop(self.known(n, SIZE[main]));
        let data = Box::new([self.alignment(n), size, self.spacing(n), begin, end]);
        let e = Expr::Share(data, Cells { vertical: main == V, across, list });
        self.give(n, "places", e);
    }

    /// The room of a tree: only a window, a popup or what a layout
    /// repeats is asked for it.
    fn tree_room(&mut self, t: Id, notes: &mut Notes) {
        let n = self.root(t);
        let window = self.windows.iter().any(|w| w.1 == t);
        let cell = self.node(n).cell;
        if !window && !cell && self.node(n).base != Base::Popup {
            return;
        }
        let l = if cell { self.node(n).limits.clone() } else { self.limits(n, true) };
        let mut all = [H, V].map(|axis| {
            if axis == V && !cell && self.at_width(n, notes).is_some() {
                return self.root_height(n, &l, notes);
            }
            let asked_room = self.room_of(n, axis, None, notes);
            self.restricted(asked_room, &l, axis)
        });
        for axis in [H, V] {
            // A window of one size: nothing inside changes it.
            if let Some(p) = Some(l.min[axis]).filter(|_| window && l.fixed[axis]) {
                let asked_room = self.own_room(n, axis);
                let l = Limits { wants: [p; 2], ..l.clone() };
                all[axis] = self.restricted(asked_room, &l, axis);
            }
        }
        self.trees[t as usize].asked_room = Some(all);
        if cell && self.measured(n, notes) {
            let f = self.width_function(self.node(n).inst);
            let asked_room = self.room_of(n, V, Some(Expr::Arg(0, Type::Length)), notes);
            let e = self.restricted(asked_room, &l, V);
            self.functions[f as usize].value = Some(e);
            self.trees[t as usize].room_at = Some(f);
        }
    }

    /// How tall the first element of a window is: the least and the most, with
    /// the width it has; the wanted, with the width it opens with.
    fn root_height(&mut self, n: Id, l: &Limits, notes: &mut Notes) -> Expr {
        let mut at = |d: &mut Design, width: Expr| {
            let asked_room = d.room_of(n, V, Some(width), notes);
            d.restricted(asked_room, l, V)
        };
        if let Some(p) = l.min[H].filter(|_| l.fixed[H]) {
            return at(self, Expr::Prop(p));
        }
        let asked_room = match self.node(n).has(ROOM[H]) {
            Some(p) => Expr::Prop(p),
            None => self.own_room(n, H),
        };
        let of = |p: Option<Id>, i: u32| p.map_or(field(asked_room.clone(), i), Expr::Prop);
        let wanted = max(min(of(l.wants[H], WANTED), of(l.max[H], MOST)), of(l.min[H], LEAST));
        let [wants, measure, here, there] = [(); 4].map(|()| self.local());
        let length = |i: Id| Expr::Local(i, Type::Length);
        let width = Expr::Prop(self.known(n, "width"));
        let open = binary('>', width.clone(), num(0.0), Type::Bool);
        let same = binary('=', length(measure), length(wants), Type::Bool);
        let now = at(self, length(measure));
        let first = at(self, length(wants));
        let asked_room = |i: Id| Expr::Local(i, Type::Room);
        let fields =
            std::array::from_fn(|i| field(asked_room(if i as u32 == WANTED { there } else { here }), i as u32));
        Expr::Block(vec![
            Expr::Let(wants, Box::new(wanted)),
            Expr::Let(measure, Box::new(choice(open, width, length(wants)))),
            Expr::Let(here, Box::new(now)),
            Expr::Let(there, Box::new(choice(same, asked_room(here), first))),
            Expr::Room(Box::new(fields)),
        ])
    }

    /// A layout with a single thing needs no solving.
    fn single_cell(&mut self, n: Id) {
        let x = self.node(n);
        let main = (x.base == Base::Down) as usize;
        let [c] = x.children[..] else { return };
        if !x.base.is_layout() || self.node(c).base == Base::Repeater {
            return;
        }
        let l = self.node(c).limits.clone();
        let alignment = match self.bound(n, "align") {
            None => 0,
            Some(p) if self.prop(p).set || self.linked.contains(&p) => return,
            Some(p) => match (&self.prop(p).value, &self.prop(p).links[..]) {
                (Some(Expr::Enum(_, v)), []) => *v,
                _ => return,
            },
        };
        let stretch = alignment == 0;
        // How much of the room left goes before it.
        let before = match types::ALIGNMENT.values[alignment as usize] {
            "end" => 1.0,
            "center" => 0.5,
            _ => 0.0,
        };
        // What it says, or what is known of it without asking the engine.
        let known = |d: &Design, axis: usize| match d.node(c).has(ROOM[axis]) {
            Some(p) => Some(Expr::Prop(p)),
            None => d.node(c).base.is_constant().then(any_size),
        };
        let side = |d: &Design, axis: usize, p: [Option<Id>; 2], i: u32| {
            p[axis].map(Expr::Prop).or_else(|| known(d, axis).map(|e| field(e, i)))
        };
        let room = Expr::Prop(self.known(n, SIZE[main]));
        let room = self.without_pads(n, main, room);
        if !l.fixed[main] {
            let (Some(least), Some(most)) = (side(self, main, l.min, LEAST), side(self, main, l.max, MOST)) else {
                return;
            };
            let mut size = room.clone();
            if !stretch {
                let Some(wanted) = side(self, main, l.wants, WANTED) else { return };
                size = min(size, wanted);
            }
            self.give(c, SIZE[main], max(min(size, most), least));
        }
        let mut at = self.pad(n, main, 0).unwrap_or(num(0.0));
        if before != 0.0 {
            let size = Expr::Prop(self.known(c, SIZE[main]));
            let left = binary('*', max(num(0.0), less(room, size)), num(before), Type::Length);
            at = if at.is_zero() { left } else { binary('+', at, left, Type::Length) };
        }
        self.give(c, PLACE[main], at);
        let places = self.known(n, "places");
        self.prop_mut(places).value = None;
        for axis in [H, V] {
            self.single_room(n, c, &l, axis, axis == main, stretch);
        }
    }

    fn single_room(&mut self, n: Id, c: Id, l: &Limits, axis: usize, main: bool, stretch: bool) {
        let mut first = Vec::new();
        let base = match self.node(c).has(ROOM[axis]) {
            Some(p) => {
                let i = self.local();
                first.push(Expr::Let(i, Box::new(Expr::Prop(p))));
                Some(Expr::Local(i, Type::Room))
            }
            None => self.node(c).base.is_constant().then(any_size),
        };
        let of = |p: [Option<Id>; 2], i: u32| p[axis].map(Expr::Prop).or_else(|| base.clone().map(|e| field(e, i)));
        let still = matches!(self.node(c).base, Base::Text | Base::Input | Base::Image).then(|| num(0.0));
        let Some(grow) = of(l.stretch, GROW).or(still) else { return };
        let (least, most, wanted) = if l.fixed[axis] {
            let i = self.local();
            let size = Expr::Prop(self.known(c, SIZE[axis]));
            first.push(Expr::Let(i, Box::new(size)));
            let size = Expr::Local(i, Type::Length);
            (size.clone(), size.clone(), size)
        } else {
            let (Some(a), Some(b), Some(c)) = (of(l.min, LEAST), of(l.max, MOST), of(l.wants, WANTED)) else {
                return;
            };
            (a, b, c)
        };
        let both = [0, 1].into_iter().filter_map(|end| self.pad(n, axis, end));
        let pads = both.reduce(|a, b| binary('+', a, b, Type::Length)).map(|e| {
            let i = self.local();
            first.push(Expr::Let(i, Box::new(e)));
            Expr::Local(i, Type::Length)
        });
        let plus = |e: Expr| match &pads {
            Some(p) => binary('+', e, p.clone(), Type::Length),
            None => e,
        };
        let (least, most, wanted) = if main {
            let all = plus(least.clone());
            let most_all = if stretch { max(plus(most.clone()), all.clone()) } else { num(HUGE) };
            (all, most_all, plus(max(min(wanted, most), least)))
        } else {
            let most = max(most, least.clone());
            (plus(least.clone()), plus(most.clone()), plus(max(min(wanted, most), least)))
        };
        let asked_room = Expr::Room(Box::new([least, wanted, most, grow]));
        // Not everything noted before is read.
        first.retain(|l| {
            let Expr::Let(i, _) = l else { return true };
            asked_room.any(&|e| matches!(e, Expr::Local(x, _) if x == i))
        });
        first.push(asked_room);
        let e = if first.len() == 1 { first.pop().unwrap() } else { Expr::Block(first) };
        self.give(n, ROOM[axis], e);
    }

    // --- Elements around and inside others -----------------------------------------------

    fn wrap(&mut self, t: Id) {
        for n in self.nodes_of(t) {
            // The first one of a window has nothing around.
            if self.around(n).is_none() || matches!(self.node(n).base, Base::Repeater | Base::Content) {
                continue;
            }
            if let Some(p) = self.touched(n, "opacity") {
                let w = self.put_around(n, Base::Opacity, "opacity");
                self.give(w, "opacity", Expr::Prop(p));
                self.take_place(w, n);
            }
            if let Some(p) = self.touched(n, "visible") {
                let w = self.put_around(n, Base::Clip, "visible");
                self.give(w, "clip", Expr::Not(Box::new(Expr::Prop(p))));
                self.give(w, "for-hiding", Expr::Bool(true));
            }
            let turns = ["turn", "scale-x", "scale-y"];
            if turns.iter().any(|p| self.touched(n, p).is_some()) {
                let w = self.put_around(n, Base::Transform, "transform");
                for p in turns {
                    let of = self.known(n, p);
                    self.give(w, p, Expr::Prop(of));
                }
                let origin = match self.touched(n, "turn-around") {
                    Some(p) => Expr::Prop(p),
                    None => {
                        let half = SIZE.map(|s| binary('/', Expr::Prop(self.known(n, s)), num(2.0), Type::Length));
                        Expr::Struct(structure("Point"), half.to_vec())
                    }
                };
                self.give(w, "turn-around", origin);
                self.take_place(w, n);
            }
        }
        for n in self.nodes_of(t) {
            if self.node(n).base == Base::Box {
                if let Some(p) = self.touched(n, "clip") {
                    self.clip_inside(n, p);
                }
            }
        }
    }

    /// A new element around another one, in its tree.
    fn put_around(&mut self, n: Id, base: Base, part: &'static str) -> Id {
        let (tree, inst, number, parent) = {
            let x = self.node(n);
            (x.tree, x.inst, x.number, x.parent)
        };
        let w = self.add_node(base, tree, inst, number);
        self.node_mut(w).part = part;
        match parent {
            Some(p) => {
                let all = &mut self.node_mut(p).children;
                let i = all.iter().position(|c| *c == n).expect("it is inside its parent");
                all[i] = w;
                self.node_mut(w).parent = Some(p);
            }
            None => self.trees[tree as usize].root = w,
        }
        self.attach(n, w);
        w
    }

    /// The one around is where the one inside was.
    fn take_place(&mut self, w: Id, n: Id) {
        self.node_mut(w).place = self.node(n).place;
        self.node_mut(n).place[..2].fill(None);
    }

    fn clip_inside(&mut self, n: Id, clip: Id) {
        let (tree, inst, number) = (self.node(n).tree, self.node(n).inst, self.node(n).number);
        let children = std::mem::take(&mut self.node_mut(n).children);
        let c = self.add_node(Base::Clip, tree, inst, number);
        let place = self.node(n).place;
        let x = self.node_mut(c);
        x.part = "clip";
        x.place = [None, None, place[2], place[3]];
        x.children = children.clone();
        for k in children {
            self.node_mut(k).parent = Some(c);
        }
        self.attach(c, n);
        self.give(c, "clip", Expr::Prop(clip));
        if let Some(p) = self.bound(n, "border-width") {
            self.give(c, "border-width", Expr::Prop(p));
        }
        let corners = CORNERS.iter().any(|k| self.bound(n, k).is_some());
        for k in CORNERS {
            let from = if corners { k } else { "roundness" };
            if let Some(p) = self.bound(n, from) {
                self.give(c, k, Expr::Prop(p));
            }
        }
    }

    // --- The rest --------------------------------------------------------------------------

    /// What a screen reader is told of texts and pictures.
    fn accessible_text(&mut self, n: Id) {
        let base = self.node(n).base;
        let role = match base {
            Base::Text => "text",
            Base::Input => "text-input",
            Base::Image => "image",
            _ => "none",
        };
        let give = |d: &mut Design, what: &str, e: Expr| {
            d.node_mut(n).access.entry(what.to_string()).or_insert((None, e));
        };
        let role = types::ROLE.values.iter().position(|v| *v == role).expect("one of them") as u32;
        if role != 0 {
            give(self, "Role", Expr::Enum(&types::ROLE, role));
        }
        if base == Base::Text {
            let text = Expr::Prop(self.known(n, "text"));
            give(self, "Label", text);
        }
        if base == Base::Input {
            let flag =
                |d: &mut Design, p: &str| choice(Expr::Prop(d.known(n, p)), Expr::Str("true"), Expr::Str("false"));
            let text = self.known(n, "text");
            give(self, "Value", Expr::Prop(text));
            let e = flag(self, "enabled");
            give(self, "Enabled", e);
            let e = flag(self, "read-only");
            give(self, "ReadOnly", e);
            let edited = self.known(n, "edited");
            self.prop_mut(text).set = true;
            let new = Expr::Set(text, Box::new(Expr::Arg(0, Type::String)));
            give(self, "ActionSetValue", Expr::Block(vec![new, Expr::Callback(edited, Vec::new())]));
            let ends = [0, 1].map(|i| Expr::Arg(i, Type::Int)).to_vec();
            give(self, "ActionSetSelectionOffsets", Expr::Item(func::SELECT, n, ends, Type::Void));
        }
        // Without a role it is not there for it.
        let none = |e: &Expr| matches!(e, Expr::Enum(_, 0));
        if self.node(n).access.get("Role").is_none_or(|r| none(&r.1)) {
            self.node_mut(n).access.clear();
        }
    }

    /// The engine takes what it is not told as nothing: these have to be there.
    fn not_empty(&mut self, n: Id) {
        let all: &[&str] = match self.node(n).base {
            Base::Touch => &["enabled"],
            Base::Keys => &["enabled", "click-focuses", "tab-focuses"],
            Base::Input => &["enabled", "one-line", "caret-width", "line-height"],
            Base::Text => &["line-height"],
            Base::Path => &["fit", "longest-corner", "soft-edges"],
            _ => &[],
        };
        for what in all {
            self.known(n, what);
        }
    }

    /// Gives the properties nobody gives a value the one they have then, when
    /// it is not what an empty one has.
    fn defaults(&mut self) {
        let mut i = 0;
        while i < self.props.len() as Id {
            let p = self.prop(i);
            let (n, what) = (p.node, p.name);
            let free = p.value.is_none() && p.links.is_empty() && !self.linked.contains(&i);
            if free && self.node(n).has(what) == Some(i) {
                let e = self.first_value(n, what);
                self.prop_mut(i).value = e;
            }
            i += 1;
        }
    }

    fn first_value(&mut self, n: Id, what: &str) -> Option<Expr> {
        let axis = (what.ends_with("height") || what == "grow-down") as usize;
        let i = match what {
            "min-width" | "min-height" => LEAST,
            "max-width" | "max-height" => MOST,
            "wanted-width" | "wanted-height" => WANTED,
            "grow-across" | "grow-down" => GROW,
            _ => {
                return Some(match (self.node(n).base, what) {
                    (_, "opacity" | "scale-x" | "scale-y" | "line-height") => num(1.0),
                    (_, "visible" | "enabled" | "click-focuses" | "tab-focuses" | "one-line") => Expr::Bool(true),
                    (_, "running" | "soft-edges") => Expr::Bool(true),
                    (_, "caret-width") => num(1.0),
                    (_, "longest-corner") => num(4.0),
                    (Base::Path, "fit") => Expr::Enum(&types::FITTING, 1),
                    (_, "padding-left" | "padding-right" | "padding-top" | "padding-bottom") => {
                        Expr::Prop(self.bound(n, "padding")?)
                    }
                    _ => return None,
                });
            }
        };
        let asked_room = match self.node(n).has(ROOM[axis]) {
            Some(p) => Expr::Prop(p),
            None => self.own_room(n, axis),
        };
        Some(field(asked_room, i))
    }

    /// A window with a size of its own keeps it apart: the engine changes the
    /// one it draws with.
    fn fixed_windows(&mut self) {
        let mut moved = HashMap::new();
        for t in 0..self.trees.len() as Id {
            let n = self.root(t);
            if !matches!(self.node(n).base, Base::Window | Base::Popup) {
                continue;
            }
            for (axis, fixed) in ["fixed-width", "fixed-height"].into_iter().enumerate() {
                let Some(p) = self.bound(n, SIZE[axis]) else { continue };
                let to = self.known(n, fixed);
                let old = self.prop_mut(p);
                let (value, links, motion) = (old.value.take(), std::mem::take(&mut old.links), old.motion.take());
                let set = std::mem::take(&mut old.set);
                let new = self.prop_mut(to);
                (new.value, new.links, new.motion, new.set) = (value, links, motion, set);
                moved.insert(p, to);
            }
        }
        if moved.is_empty() {
            return;
        }
        self.each_code(&mut |e| {
            e.walk_mut(&mut |e| match e {
                Expr::Prop(p) | Expr::Set(p, _) | Expr::Callback(p, _) => {
                    if let Some(to) = moved.get(p) {
                        *p = *to;
                    }
                }
                _ => {}
            })
        });
        for p in &mut self.props {
            p.links.iter_mut().for_each(|l| *l = *moved.get(l).unwrap_or(l));
        }
        for n in &mut self.nodes {
            n.place.iter_mut().flatten().for_each(|p| *p = *moved.get(p).unwrap_or(p));
        }
        for (from, to) in moved {
            self.prop_mut(from).value = Some(Expr::Prop(to));
        }
    }

    /// Every expression of the design.
    pub fn each_code(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        for p in &mut self.props {
            p.value.iter_mut().chain(p.motion.iter_mut()).for_each(&mut *f);
        }
        self.functions.iter_mut().filter_map(|x| x.value.as_mut()).for_each(&mut *f);
        self.reps.iter_mut().filter_map(|x| x.model.as_mut()).for_each(&mut *f);
        self.popups.iter_mut().for_each(|x| f(&mut x.position));
        for i in &mut self.insts {
            i.inits.iter_mut().for_each(|x| f(&mut x.1));
            i.changes.iter_mut().for_each(|x| f(&mut x.2));
        }
        for n in &mut self.nodes {
            n.access.values_mut().for_each(|x| f(&mut x.1));
            n.rect.iter_mut().for_each(&mut *f);
        }
        self.timer_code.iter_mut().flatten().for_each(&mut *f);
        self.trees.iter_mut().filter_map(|t| t.asked_room.as_mut()).flatten().for_each(f);
    }

    /// Takes away the rectangles that neither draw nor move anything: those
    /// inside go to the one around.
    fn drop_useless(&mut self, t: Id, asked: &HashSet<Id>) {
        for n in self.nodes_of(t) {
            let x = self.node(n);
            let Some(parent) = x.parent else { continue };
            if !matches!(x.base, Base::Box | Base::Empty | Base::Down | Base::Across)
                || x.cell
                || !x.access.is_empty()
                || x.place[..2].iter().flatten().any(|p| self.moves(*p))
                || asked.contains(&n)
                || ["background", "border-color", "border-width", "roundness"]
                    .iter()
                    .chain(&CORNERS)
                    .any(|p| self.touched(n, p).is_some())
            {
                continue;
            }
            let inside = self.node(n).children.clone();
            for c in &inside {
                self.node_mut(*c).parent = Some(parent);
            }
            let all = &mut self.node_mut(parent).children;
            let i = all.iter().position(|c| *c == n).expect("it is inside its parent");
            all.splice(i..i + 1, inside);
            for p in &mut self.popups {
                if p.anchor == n {
                    p.anchor = parent;
                }
            }
        }
    }

    /// The elements some code asks something of.
    fn asked(&mut self) -> HashSet<Id> {
        let mut all = HashSet::new();
        self.each_code(&mut |e| {
            e.walk(&mut |e| {
                if let Expr::Item(_, n, ..) = e {
                    all.insert(*n);
                }
            })
        });
        all
    }

    fn moves(&self, p: Id) -> bool {
        let x = self.prop(p);
        x.value.is_some() || !x.links.is_empty() || x.set || self.linked.contains(&p)
    }
}
