//! The trees of elements: a window, a popup, or a row of a `for`.

use crate::defs::{ListDef, NONE, NodeDef, REPEATER, RepDef, TIMERS, TreeDef, WATCH};
use crate::graph::{self, Node, Start, flag};
use crate::items::State;
use crate::model::{Listener, Watcher};
use crate::timer::{Timer, Times};
use crate::unit;
use crate::value::{Color, Room, Value};
use crate::window::Window;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The component a tree was written in.
#[derive(Clone)]
pub struct Up {
    pub tree: Weak<Tree>,
    pub inst: u32,
    pub base: Node,
}

pub struct Tree {
    pub def: &'static TreeDef,
    owner: u32,
    /// Its nodes: the slots, the bindings of the animated ones, what watches
    /// changes, one for painting each element, one for each repeater.
    pub base: Node,
    count: u32,
    pub ups: Vec<Up>,
    /// The first node of each global.
    pub globals: Rc<[Node]>,
    /// How many trees there are around it.
    pub depth: u32,
    pub window: Weak<Window>,
    /// Which repeater it is a row of; NONE: a window or a popup.
    pub rep: u32,
    reps: Vec<RefCell<Rep>>,
    /// The element of each repeater.
    rep_places: Box<[u32]>,
    /// The elements whose content moves.
    movers: Box<[u32]>,
    timers: RefCell<Vec<Timer>>,
    pub states: Box<[RefCell<State>]>,
    pub places: crate::paint::Places,
}

/// The rows of a repeater.
#[derive(Default)]
struct Rep {
    rows: Vec<Row>,
    model: Value,
    /// Hears the model while it is here.
    #[allow(dead_code)]
    peer: Option<Rc<Peer>>,
    /// Some rows are missing or too many.
    dirty: bool,
    /// A list only has the rows that are seen: this is the first of them.
    first: usize,
    spot: Spot,
}

/// Where a list is.
#[derive(Default, Clone, Copy)]
struct Spot {
    /// How much of the first row is above what is seen.
    hidden: f32,
    /// The mean height of the rows there are, for guessing the others'.
    mean: f32,
    /// How far down it was left; the rest is what it has been moved since.
    down: f32,
}

#[derive(Default)]
struct Row {
    tree: Option<Rc<Tree>>,
    dirty: bool,
}

fn missing(n: usize) -> impl Iterator<Item = Row> {
    std::iter::repeat_with(|| Row { tree: None, dirty: true }).take(n)
}

/// Hears about the changes in the model of a repeater.
struct Peer {
    tree: Weak<Tree>,
    rep: u32,
}

/// What a node of a tree is for.
enum Kind {
    Change(u32),
    /// Keeps the content of an element that moves inside its limits.
    Limits(u32),
    Rep(u32),
    Other,
}

/// Rows of a model that is only a number: more than this is a mistake.
const TOO_MANY: usize = 1 << 20;

fn rows_of(model: &Value) -> usize {
    match model {
        Value::Num(n) => *n as usize,
        Value::Bool(b) => *b as usize,
        Value::Model(m) => m.count(),
        _ => 0,
    }
}

fn row_of(model: &Value, row: usize) -> Value {
    match model {
        Value::Model(m) => m.row(row).unwrap_or_default(),
        _ => Value::Num(row as f64),
    }
}

/// Where the nodes of a tree go, before it exists.
pub struct Ground {
    owner: u32,
    pub base: Node,
}

pub fn ground(def: &TreeDef) -> Ground {
    let owner = graph::add_owner();
    Ground { owner, base: graph::allocate(size(def), owner) }
}

/// At least one: a tree is found by its first node, also one that only has
/// functions.
fn size(d: &TreeDef) -> u32 {
    let n = d.slots.len() + d.anims.len() + d.changes.len() + d.nodes.len() + d.reps.len() + movers(d).count();
    n.max(1) as u32
}

fn movers(d: &TreeDef) -> impl Iterator<Item = u32> + '_ {
    let all = d.nodes.iter().enumerate();
    all.filter(|n| n.1.class == crate::defs::item::MOVER).map(|n| n.0 as u32)
}

fn rep_places(d: &TreeDef) -> Box<[u32]> {
    let mut all: Box<[u32]> = d.reps.iter().map(|_| NONE).collect();
    for (i, n) in d.nodes.iter().enumerate().filter(|n| n.1.class == REPEATER) {
        all[n.geom as usize] = i as u32;
    }
    all
}

impl Tree {
    pub fn new(
        def: &'static TreeDef,
        ground: Ground,
        ups: Vec<Up>,
        globals: Rc<[Node]>,
        window: Weak<Window>,
        depth: u32,
        rep: u32,
    ) -> Rc<Self> {
        let Ground { owner, base } = ground;
        let slots = def.slots.iter().map(|s| {
            use crate::defs::{kind, slot};
            let value = match s.kind() {
                kind::NUM | kind::GEN => Value::Num(0.0),
                kind::BOOL => Value::Bool(false),
                kind::STR => Value::Str(Default::default()),
                kind::COLOR => Value::Color(Color::default()),
                kind::IMAGE => Value::Image(Default::default()),
                kind::ROOM => Value::Room(Room::ANY),
                kind::RECT => Value::Rect([0.0; 4]),
                _ => Value::Void,
            };
            let mut flags = if s.has(slot::CONST) { flag::CONST } else { 0 };
            if s.code != NONE {
                flags |= flag::BOUND;
                if s.kind() != kind::CALLBACK {
                    flags |= flag::DIRTY;
                }
            }
            Start { value, flags, code: s.code, inst: s.inst() }
        });
        let of = |flags: u32, n: usize| (0..n).map(move |_| Start { flags, ..Default::default() });
        graph::start(
            base,
            slots
                .chain(of(0, def.anims.len()))
                .chain(of(flag::CHANGE, def.changes.len()))
                .chain(of(flag::PAINT | flag::DIRTY, def.nodes.len()))
                .chain(of(flag::REP | flag::DIRTY, def.reps.len()))
                .chain(of(flag::CHANGE, movers(def).count())),
        );
        let tree = Rc::new(Self {
            movers: movers(def).collect(),
            def,
            owner,
            base,
            count: size(def),
            ups,
            globals,
            depth,
            window,
            rep,
            reps: def.reps.iter().map(|_| RefCell::default()).collect(),
            rep_places: rep_places(def),
            timers: RefCell::new(def.timers.iter().map(|_| Timer::default()).collect()),
            states: def.nodes.iter().map(|_| RefCell::default()).collect(),
            places: def.nodes.iter().map(|_| RefCell::default()).collect(),
        });
        graph::set_owner(owner, Rc::downgrade(&tree));
        for l in &def.links {
            graph::link(base + l.slot, tree.reference(l.inst, l.level, l.target));
        }
        let sources = base + def.slots.len() as u32;
        for (i, (slot, code)) in def.anims.iter().enumerate() {
            graph::animate(base + slot, sources + i as u32, *code, def.slots[*slot as usize].inst());
        }
        tree
    }

    /// The property a level and a slot name from an instance.
    fn reference(&self, inst: u32, level: u32, slot: u32) -> Node {
        use crate::defs::op::GLOBAL;
        if level == 0 {
            self.base + self.def.insts[inst as usize].slots + slot
        } else if level & GLOBAL != 0 {
            self.globals[(level & 0xff) as usize] + slot
        } else {
            self.ups[level as usize - 1].base + slot
        }
    }

    pub fn run(self: &Rc<Self>, inst: u32, code: u32, args: &[Value]) -> Value {
        crate::eval::run(self, inst, code, args)
    }

    pub fn window(&self) -> Option<Rc<Window>> {
        self.window.upgrade()
    }

    fn change_node(&self, i: u32) -> Node {
        self.base + (self.def.slots.len() + self.def.anims.len()) as u32 + i
    }
    /// What the painting of an element depends on.
    pub fn paint_node(&self, node: u32) -> Node {
        self.change_node(self.def.changes.len() as u32) + node
    }
    fn rep_node(&self, i: u32) -> Node {
        self.paint_node(self.def.nodes.len() as u32) + i
    }
    fn limits_node(&self, i: u32) -> Node {
        self.rep_node(self.def.reps.len() as u32) + i
    }
    fn kind(&self, n: Node) -> Kind {
        if n >= self.limits_node(0) {
            Kind::Limits(n - self.limits_node(0))
        } else if n >= self.rep_node(0) {
            Kind::Rep(n - self.rep_node(0))
        } else if n >= self.change_node(0) && n < self.paint_node(0) {
            Kind::Change(n - self.change_node(0))
        } else {
            Kind::Other
        }
    }
    /// The element a painting node stands for.
    pub fn element(&self, paint: Node) -> u32 {
        paint - self.paint_node(0)
    }

    pub fn node(&self, i: u32) -> &'static NodeDef {
        &self.def.nodes[i as usize]
    }

    /// The property number `k` of an element's class, if the design uses it.
    pub fn prop(&self, node: u32, k: u32) -> Option<Node> {
        let slot = self.def.props[(self.node(node).props + k) as usize];
        (slot != NONE).then(|| self.base + slot)
    }
    pub fn num(&self, node: u32, k: u32) -> f32 {
        self.prop(node, k).map_or(0.0, |n| graph::num(n) as f32)
    }
    pub fn flag(&self, node: u32, k: u32) -> bool {
        self.prop(node, k).is_some_and(graph::flag)
    }
    pub fn value(&self, node: u32, k: u32) -> Value {
        self.prop(node, k).map_or(Value::Void, graph::get)
    }
    pub fn set(&self, node: u32, k: u32, v: Value) {
        if let Some(n) = self.prop(node, k) {
            graph::set(n, v);
        }
    }
    /// Calls a callback of an element.
    pub fn call(&self, node: u32, k: u32, args: &[Value]) -> Value {
        self.prop(node, k).map_or(Value::Void, |n| call(n, args))
    }

    /// Where an element is, in the one around it.
    pub fn geometry(&self, node: u32) -> [f32; 4] {
        match self.node(node).geom {
            NONE => [0.0; 4],
            slot => graph::read(self.base + slot, Value::rect),
        }
    }

    pub fn room(&self, vertical: bool) -> Room {
        match if vertical { self.def.room_v } else { self.def.room_h } {
            NONE => Room::ANY,
            slot => graph::read(self.base + slot, Value::room),
        }
    }

    /// The vertical room when it is this wide.
    pub fn tall_at(self: &Rc<Self>, width: f32) -> Room {
        match self.def.tall_at {
            NONE => self.room(true),
            code => self.run(0, code, &[Value::Num(width as f64)]).room(),
        }
    }

    /// The element around one; `None` in the first of a window or a popup.
    pub fn parent(self: &Rc<Self>, node: u32) -> Option<(Rc<Tree>, u32)> {
        match self.node(node).parent {
            NONE => {
                let (tree, rep) = self.above()?;
                let around = tree.node(rep).parent;
                Some((tree, around))
            }
            p => Some((self.clone(), p)),
        }
    }

    /// The tree it is a row of, and the node of the repeater there.
    pub fn above(&self) -> Option<(Rc<Tree>, u32)> {
        if self.rep == NONE {
            return None;
        }
        let t = self.ups.first()?.tree.upgrade()?;
        let node = t.rep_places[self.rep as usize];
        Some((t, node))
    }

    /// Where the space an element is placed in starts, in its window or popup.
    pub fn absolute(self: &Rc<Self>, node: u32) -> [f32; 2] {
        let mut at = [0.0; 2];
        let mut current = self.parent(node);
        while let Some((t, i)) = current {
            let g = t.geometry(i);
            at = [at[0] + g[0], at[1] + g[1]];
            current = t.parent(i);
        }
        at
    }

    /// Runs what has to run once it exists.
    pub fn init(self: &Rc<Self>) {
        graph::untracked(|| {
            for (what, code) in &self.def.inits {
                match *what {
                    WATCH => {
                        let v = self.watched(*code);
                        graph::set_quietly(self.change_node(*code), v);
                    }
                    TIMERS => self.update_timers(*code),
                    inst => drop(self.run(inst, *code, &[])),
                }
            }
            for i in 0..self.movers.len() as u32 {
                graph::wake(self.limits_node(i));
            }
        });
    }

    fn watched(&self, change: u32) -> Value {
        let c = &self.def.changes[change as usize];
        let node = self.reference(c.inst, c.level, c.slot);
        graph::observe(self.change_node(change), || graph::get(node))
    }

    fn run_change(self: &Rc<Self>, change: u32) {
        let v = self.watched(change);
        let node = self.change_node(change);
        if v != graph::peek(node) {
            graph::set_quietly(node, v);
            let c = &self.def.changes[change as usize];
            graph::untracked(|| self.run(c.inst, c.code, &[]));
        }
    }

    /// Starts and stops the timers of a component.
    pub fn update_timers(self: &Rc<Self>, inst: u32) {
        graph::untracked(|| {
            for (i, t) in self.def.timers.iter().enumerate().filter(|t| t.1.inst == inst) {
                let every = self.run(inst, t.interval, &[]).num() as i64;
                let on = self.run(inst, t.running, &[]).bool() && every >= 0;
                let timers = self.timers.borrow();
                if !on {
                    timers[i].stop();
                    continue;
                }
                let every = Duration::from_millis(every as u64);
                if timers[i].running() && timers[i].interval() == every {
                    continue;
                }
                let (me, code) = (Rc::downgrade(self), t.triggered);
                timers[i].start(Times::Forever, every, move || {
                    if let Some(t) = me.upgrade() {
                        t.run(inst, code, &[]);
                    }
                });
            }
        });
    }

    /// The rows a repeater has now; who asks depends on which ones they are.
    pub fn rows(&self, rep: u32) -> Vec<Option<Rc<Tree>>> {
        graph::depend(self.base + self.def.reps[rep as usize].gen_slot);
        self.reps[rep as usize].borrow().rows.iter().map(|r| r.tree.clone()).collect()
    }

    /// Calls `f` with each row there is.
    pub fn each_row(&self, rep: u32, mut f: impl FnMut(&Rc<Tree>)) {
        let n = self.reps[rep as usize].borrow().rows.len();
        for i in 0..n {
            let t = self.reps[rep as usize].borrow().rows.get(i).and_then(|r| r.tree.clone());
            if let Some(t) = t {
                f(&t);
            }
        }
    }

    pub fn row_count(&self, rep: u32) -> usize {
        self.reps[rep as usize].borrow().rows.len()
    }
    pub fn row(&self, rep: u32, i: usize) -> Option<Rc<Tree>> {
        self.reps[rep as usize].borrow().rows.get(i)?.tree.clone()
    }

    /// Creates and removes the rows of the repeaters that need it, here and
    /// in the rows themselves.
    pub fn settle(self: &Rc<Self>) {
        for i in 0..self.def.reps.len() as u32 {
            if graph::has(self.rep_node(i), flag::DIRTY) {
                self.update_rep(i);
            }
            self.each_row(i, |t| t.settle());
        }
    }

    fn update_rep(self: &Rc<Self>, i: u32) {
        let def = &self.def.reps[i as usize];
        let node = self.rep_node(i);
        let model = graph::observe(node, || self.run(def.inst, def.model, &[]));
        self.take_model(i, model);
        let dirty = std::mem::take(&mut self.reps[i as usize].borrow_mut().dirty);
        // From here on, what changes has to be seen again.
        graph::settled(node);
        if let Some(l) = &def.list {
            graph::untracked(|| self.update_list(i, l));
            // It has to be done again when any of these change.
            graph::observe_more(node, || {
                for slot in [l.content_y, l.height, l.width] {
                    graph::num(self.base + slot);
                }
                self.each_row(i, |t| {
                    graph::num(t.base + l.row_height);
                    t.room(false);
                });
            });
        } else if dirty {
            graph::untracked(|| self.update_all(i));
        }
    }

    fn take_model(self: &Rc<Self>, i: u32, model: Value) {
        let old = self.reps[i as usize].borrow().model.clone();
        match (&old, &model) {
            (Value::Num(_), Value::Num(_)) | (Value::Bool(_), Value::Bool(_)) => {
                let (a, b) = (rows_of(&old), rows_of(&model));
                self.reps[i as usize].borrow_mut().model = model;
                if b > a {
                    self.row_added(i, a, b - a);
                } else if b < a {
                    self.row_removed(i, b, a - b);
                }
            }
            (a, b) if a == b => {}
            _ => {
                let peer = Rc::new(Peer { tree: Rc::downgrade(self), rep: i });
                let listener: Rc<dyn Listener> = peer.clone();
                if let Value::Model(m) = &model {
                    m.tracker().watch(Watcher(Rc::downgrade(&listener)));
                }
                let new = Rep { model, peer: Some(peer), ..Default::default() };
                let old = self.reps[i as usize].replace(new);
                self.rows_changed(i);
                drop(old);
            }
        }
    }

    /// Rows came or went: it has to be updated, and the layouts around it too.
    fn rows_changed(&self, i: u32) {
        self.reps[i as usize].borrow_mut().dirty = true;
        graph::wake(self.rep_node(i));
        self.mark_rows(i);
    }
    fn mark_rows(&self, i: u32) {
        graph::mark(self.base + self.def.reps[i as usize].gen_slot);
    }

    fn row_added(&self, i: u32, row: usize, count: usize) {
        {
            let r = &mut *self.reps[i as usize].borrow_mut();
            // Which of the ones there are have another number now.
            let from = match row.checked_sub(r.first) {
                None => {
                    r.first += count;
                    0
                }
                Some(k) if k <= r.rows.len() => {
                    r.rows.splice(k..k, missing(count));
                    k + count
                }
                Some(_) => r.rows.len(),
            };
            r.rows[from..].iter_mut().for_each(|r| r.dirty = true);
        }
        self.rows_changed(i);
    }

    fn row_removed(&self, i: u32, row: usize, count: usize) {
        let gone: Vec<Row> = {
            let r = &mut *self.reps[i as usize].borrow_mut();
            let above = (row + count).min(r.first).saturating_sub(row);
            let [from, to] = [row, row + count].map(|n| n.saturating_sub(r.first).min(r.rows.len()));
            let gone = r.rows.drain(from..to).collect();
            r.first -= above;
            r.rows[from..].iter_mut().for_each(|r| r.dirty = true);
            gone
        };
        self.rows_changed(i);
        drop(gone);
    }

    /// Removes some rows and makes room for others.
    fn splice(&self, i: u32, at: usize, remove: usize, add: usize) {
        let gone: Vec<Row> = self.reps[i as usize].borrow_mut().rows.splice(at..at + remove, missing(add)).collect();
        if gone.iter().any(|r| r.tree.is_some()) {
            self.mark_rows(i);
        }
        drop(gone);
    }

    fn update_all(self: &Rc<Self>, i: u32) {
        let (model, have) = {
            let r = self.reps[i as usize].borrow();
            (r.model.clone(), r.rows.len())
        };
        let want = match rows_of(&model) {
            n if n > TOO_MANY => 0,
            n => n,
        };
        if want > have {
            self.splice(i, have, 0, want - have);
        } else if want < have {
            self.splice(i, want, have - want, 0);
        }
        for k in 0..want {
            self.ensure_row(i, k, k);
        }
        self.mark_rows(i);
    }

    /// The row in place `k` exists and shows the row `row` of the model.
    fn ensure_row(self: &Rc<Self>, i: u32, k: usize, row: usize) -> bool {
        let def = &self.def.reps[i as usize];
        let (old, model) = {
            let mut r = self.reps[i as usize].borrow_mut();
            let r = &mut *r;
            let Some(c) = r.rows.get_mut(k) else { return false };
            if !std::mem::take(&mut c.dirty) {
                return false;
            }
            (c.tree.clone(), r.model.clone())
        };
        let created = old.is_none();
        let t = old.unwrap_or_else(|| self.child(i, def));
        t.show_row(def, row, &model);
        if created {
            if let Some(c) = self.reps[i as usize].borrow_mut().rows.get_mut(k) {
                c.tree = Some(t.clone());
            }
            self.mark_rows(i);
            t.init();
        }
        t.settle();
        created
    }

    fn child(self: &Rc<Self>, i: u32, def: &RepDef) -> Rc<Tree> {
        let d = unit::tree(def.tree);
        let ups = self.ups_for(def.inst);
        Tree::new(d, ground(d), ups, self.globals.clone(), self.window.clone(), self.depth + 1, i)
    }

    /// What is around something written in one of its instances.
    pub fn ups_for(self: &Rc<Self>, inst: u32) -> Vec<Up> {
        let mut ups = Vec::with_capacity(self.ups.len() + 1);
        ups.push(Up { tree: Rc::downgrade(self), inst, base: self.base + self.def.insts[inst as usize].slots });
        ups.extend(self.ups.iter().cloned());
        ups
    }

    fn show_row(&self, def: &RepDef, row: usize, model: &Value) {
        if def.data != NONE {
            graph::set(self.base + def.data, row_of(model, row));
        }
        if def.index != NONE {
            graph::set(self.base + def.index, Value::Num(row as f64));
        }
    }

    /// The height of the row `row` of a list, which joins the ones there are:
    /// it is one of them, or next to them.
    fn list_row(self: &Rc<Self>, i: u32, l: &ListDef, row: usize) -> f32 {
        let rep = &self.reps[i as usize];
        let (first, len) = {
            let mut r = rep.borrow_mut();
            if r.rows.is_empty() {
                r.first = row;
            }
            (r.first, r.rows.len())
        };
        if row < first {
            self.splice(i, 0, 0, first - row);
            rep.borrow_mut().first = row;
        } else if row >= first + len {
            self.splice(i, len, 0, row + 1 - first - len);
        }
        let k = row - first.min(row);
        self.ensure_row(i, k, row);
        self.row(i, k).map_or(0.0, |t| graph::num(t.base + l.row_height) as f32)
    }

    /// Creates the rows of a list that are seen, and removes the others.
    ///
    /// What is kept is the row at the top and how much of it is hidden, so what
    /// is on screen stays when others come, go or are not as high as expected.
    /// How far down that is, and how long everything is, is only a guess for
    /// the scroll bar: exact at both ends.
    fn update_list(self: &Rc<Self>, i: u32, l: &ListDef) {
        let rep = &self.reps[i as usize];
        let count = rows_of(&rep.borrow().model);
        let set = |slot: u32, v: f32| {
            if slot != NONE {
                graph::set(self.base + slot, Value::Num(v as f64));
            }
        };
        let clear = || self.splice(i, 0, self.row_count(i), 0);
        let height = |row: usize| self.list_row(i, l, row);
        let [seen, mut width] = [l.height, l.width].map(|s| graph::num(self.base + s) as f32);
        if count == 0 || seen <= 0.0 {
            clear();
            if count == 0 {
                set(l.content_height, 0.0);
                set(l.content_width, width);
                set(l.content_y, 0.0);
                rep.borrow_mut().spot = Spot::default();
            }
            return;
        }

        let content_y = self.base + l.content_y;
        let mut down = -graph::num(content_y) as f32;
        if !graph::has(content_y, flag::BOUND | flag::ANIMATED | flag::MOVING) {
            down = down.max(0.0);
        }
        let (mut top, spot) = {
            let r = rep.borrow();
            (r.first, r.spot)
        };
        if top >= count {
            clear();
            top = count - 1;
        }
        let mean = if spot.mean > 0.0 { spot.mean } else { height(top) };
        // From the top of the row `top` to the top of what is seen.
        let mut hidden = spot.hidden + down - spot.down;
        if hidden.abs() > seen * 2.0 && mean > 0.0 {
            // Too far to go row by row.
            clear();
            top = ((down.max(0.0) / mean) as usize).min(count - 1);
            hidden = down - mean * top as f32;
        }
        let climb = |top: &mut usize, hidden: &mut f32| {
            while *hidden < 0.0 && *top > 0 {
                *top -= 1;
                *hidden += height(*top);
            }
            *hidden = hidden.max(0.0);
        };
        climb(&mut top, &mut hidden);
        while hidden > 0.0 && top + 1 < count {
            let h = height(top);
            if hidden < h {
                break;
            }
            hidden -= h;
            top += 1;
        }

        // Down to the bottom of what is seen, or to the last one.
        let mut end = top;
        let mut y = -hidden;
        while end < count && (y < seen || end == top) {
            y += height(end);
            end += 1;
        }
        if y < seen {
            // The last one goes at the bottom.
            hidden -= seen - y;
            climb(&mut top, &mut hidden);
        }

        let first = rep.borrow().first;
        self.splice(i, end - first, self.row_count(i) - (end - first), 0);
        self.splice(i, 0, top - first, 0);
        rep.borrow_mut().first = top;
        let mut y = -hidden;
        self.each_row(i, |t| {
            graph::set(t.base + l.row_y, Value::Num(y as f64));
            y += graph::num(t.base + l.row_height) as f32;
            width = width.max(t.room(false).least);
        });
        let mean = (y + hidden) / (end - top) as f32;
        let down = mean * top as f32 + hidden;
        set(l.content_height, mean * count as f32);
        set(l.content_width, width);
        if -down != graph::peek(content_y).f32() {
            set(l.content_y, -down);
        }
        rep.borrow_mut().spot = Spot { hidden, mean, down };
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(w) = self.window.upgrade() {
            w.tree_gone(self);
        }
        graph::remove_owner(self.owner);
        drop(graph::release(self.base, self.count));
    }
}

impl Listener for Peer {
    fn row_changed(&self, row: usize) {
        let Some(t) = self.tree.upgrade() else { return };
        let (shown, model) = {
            let mut r = t.reps[self.rep as usize].borrow_mut();
            let r = &mut *r;
            let Some(c) = row.checked_sub(r.first).and_then(|k| r.rows.get_mut(k)) else { return };
            let Some(shown) = c.tree.clone() else { return };
            c.dirty = false;
            (shown, r.model.clone())
        };
        shown.show_row(&t.def.reps[self.rep as usize], row, &model);
    }
    fn row_added(&self, row: usize, count: usize) {
        if let Some(t) = self.tree.upgrade() {
            t.row_added(self.rep, row, count);
        }
    }
    fn row_removed(&self, row: usize, count: usize) {
        if let Some(t) = self.tree.upgrade() {
            t.row_removed(self.rep, row, count);
        }
    }
    fn reset(&self) {
        if let Some(t) = self.tree.upgrade() {
            let gone = std::mem::take(&mut t.reps[self.rep as usize].borrow_mut().rows);
            t.rows_changed(self.rep);
            drop(gone);
        }
    }
}

/// Calls a callback: what the app does with it, or what the design does.
pub fn call(node: Node, args: &[Value]) -> Value {
    use graph::Callee;
    let (callee, epoch) = graph::begin_call(node);
    let value = match callee {
        // One that calls itself does nothing.
        Callee::Busy => return Value::Void,
        Callee::Nothing => Value::Void,
        Callee::Handler(f) => f(args),
        Callee::Code(code, inst) => graph::owner(graph::resolve(node)).map_or(Value::Void, |t| t.run(inst, code, args)),
    };
    graph::end_call(node, epoch);
    value
}

/// Brings everything up to date: rows, and what has to run when something
/// changes. To be called before drawing, before an event and after it.
pub fn settle() {
    for _ in 0..10 {
        let mut changed = false;
        for _ in 0..100 {
            let mut reps: Vec<_> =
                graph::take_reps().into_iter().filter_map(|e| Some((graph::owner(e.0)?, e))).collect();
            if reps.is_empty() {
                break;
            }
            // From the outside in: a row that goes away takes its own with it.
            reps.sort_by_key(|(t, e)| (t.depth, e.0));
            for (t, e) in reps {
                if !graph::due(e) {
                    continue;
                }
                match t.window() {
                    // It stays as it is until the window is shown.
                    Some(w) if !w.is_awake() => {}
                    _ => {
                        if let Kind::Rep(i) = t.kind(e.0) {
                            t.update_rep(i);
                        }
                        changed = true;
                    }
                }
            }
        }
        if !run_changes_once() && !changed {
            return;
        }
    }
}

/// Runs what has to run when something changes, once each.
fn run_changes_once() -> bool {
    let mut changed = false;
    for e in graph::take_changes() {
        if !graph::due(e) {
            continue;
        }
        if let Some(t) = graph::owner(e.0) {
            match t.kind(e.0) {
                Kind::Change(i) => t.run_change(i),
                Kind::Limits(i) => {
                    let node = t.movers[i as usize];
                    graph::observe(e.0, || crate::scroll::keep_inside(&t, node));
                }
                _ => continue,
            }
            changed = true;
        }
    }
    changed
}

/// The same until nothing changes, before any row is created: what the app
/// is told may decide what the rows show.
pub fn run_changes() {
    for _ in 0..10 {
        if !run_changes_once() {
            return;
        }
    }
}
