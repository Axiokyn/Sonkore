//! A window: its trees, its popups, and when it has to be painted.

use crate::defs::*;
use crate::draw::{Canvas, Pixel, Rect, Region};
use crate::graph::{self, Node};
use crate::paint::{self, Painter, Update};
use crate::tree::{self, Tree, ground};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// The globals as trees without elements, once for the whole program.
fn global_tree(i: usize) -> &'static TreeDef {
    thread_local!(static ALL: RefCell<Vec<Option<&'static TreeDef>>> = const { RefCell::new(Vec::new()) });
    if let Some(t) = ALL.with(|a| a.borrow().get(i).copied().flatten()) {
        return t;
    }
    let g = &crate::unit::unit().unit.globals[i];
    let changes: Vec<_> =
        g.changes.iter().map(|(slot, code)| ChangeDef { inst: 0, level: 0, slot: *slot, code: *code }).collect();
    let t: &'static TreeDef = Box::leak(Box::new(TreeDef {
        name: g.name.clone(),
        insts: vec![InstDef::default()],
        slots: g.slots.clone(),
        anims: g.anims.clone(),
        inits: (0..changes.len() as u32).map(|i| (WATCH, i)).collect(),
        changes,
        room_h: NONE,
        room_v: NONE,
        tall_at: NONE,
        ..Default::default()
    }));
    ALL.with(|a| {
        let mut a = a.borrow_mut();
        let n = crate::unit::unit().unit.globals.len();
        a.resize(n, None);
        a[i] = Some(t);
    });
    t
}

/// What a window tells its elements: pixels in a unit, light or dark, and
/// whether things move.
const SCALE: u32 = 0;
const SCHEME: u32 = 1;
const STILL: u32 = 2;
const TOLD: u32 = 3;

pub struct Window {
    me: Weak<Self>,
    pub globals: Rc<[Node]>,
    pub global_trees: Vec<Rc<Tree>>,
    pub tree: RefCell<Option<Rc<Tree>>>,
    pub popups: RefCell<Vec<Rc<Popup>>>,
    told: Node,
    /// In pixels.
    size: Cell<[i32; 2]>,
    /// Everything has to be painted.
    whole: Cell<bool>,
    region: RefCell<Region>,
    /// On screen: what it shows is kept up to date.
    awake: Cell<bool>,
    /// Its number, for those who look for it (api.rs).
    pub id: Cell<u64>,
    pub shown: crate::screen::Shown,
    pub input: crate::input::Input,
}

/// Something open over a window.
pub struct Popup {
    pub tree: Rc<Tree>,
    /// Where it was written, and its number there.
    owner: Weak<Tree>,
    number: u32,
    /// The element it was opened from.
    anchor: (Weak<Tree>, u32),
    /// The property that says it is open.
    open: Option<(Node, Weak<Tree>)>,
    pub policy: u32,
    pub at: Cell<[f32; 2]>,
    size: Cell<[f32; 2]>,
    /// It moved, or it is new.
    moved: Cell<bool>,
    /// Who had the focus when it opened.
    pub before: RefCell<Option<crate::input::Held>>,
}

impl Popup {
    pub fn size(&self) -> [f32; 2] {
        self.size.get()
    }
}

impl Window {
    pub fn new(i: usize) -> Rc<Self> {
        let n = crate::unit::unit().unit.globals.len();
        let grounds: Vec<_> = (0..n).map(|i| ground(global_tree(i))).collect();
        let globals: Rc<[Node]> = grounds.iter().map(|g| g.base).collect();
        let told = graph::allocate(TOLD, NONE);
        graph::set(told + SCALE, Value::Num(1.0));
        graph::set(told + SCHEME, Value::Num(0.0));
        graph::set(told + STILL, Value::Bool(false));
        let w = Rc::new_cyclic(|w: &Weak<Self>| Self {
            me: w.clone(),
            global_trees: grounds
                .into_iter()
                .enumerate()
                .map(|(i, g)| Tree::new(global_tree(i), g, Vec::new(), globals.clone(), w.clone(), 0, NONE))
                .collect(),
            globals: globals.clone(),
            tree: RefCell::default(),
            popups: RefCell::default(),
            told,
            size: Cell::default(),
            whole: Cell::new(true),
            region: RefCell::default(),
            awake: Cell::new(false),
            id: Cell::default(),
            shown: Default::default(),
            input: Default::default(),
        });
        w.global_trees.iter().for_each(|t| t.init());
        let def = crate::unit::tree(crate::unit::unit().unit.windows[i]);
        let t = Tree::new(def, ground(def), Vec::new(), globals, Rc::downgrade(&w), 0, NONE);
        *w.tree.borrow_mut() = Some(t.clone());
        crate::screen::attach(&w);
        t.init();
        w
    }

    /// While someone else has it too.
    pub fn me(&self) -> Option<Rc<Self>> {
        self.me.upgrade()
    }

    pub fn scale(&self) -> f32 {
        graph::num(self.told + SCALE) as f32
    }
    pub fn color_scheme(&self) -> u32 {
        graph::num(self.told + SCHEME) as u32
    }
    pub fn reduced_motion(&self) -> bool {
        graph::flag(self.told + STILL)
    }
    pub fn set_color_scheme(&self, v: u32) {
        graph::set(self.told + SCHEME, Value::Num(v as f64));
    }
    pub fn set_reduced_motion(&self, v: bool) {
        graph::set(self.told + STILL, Value::Bool(v));
    }

    /// Its size in pixels.
    pub fn pixels(&self) -> [i32; 2] {
        self.size.get()
    }
    /// Everything has to be painted again.
    pub fn repaint(&self) {
        self.whole.set(true);
    }
    /// Its size in units.
    pub fn logical_size(&self) -> [f32; 2] {
        let s = self.scale();
        self.size.get().map(|v| v as f32 / s)
    }
    pub fn resize(&self, size: [i32; 2], scale: f32) {
        graph::set(self.told + SCALE, Value::Num(scale as f64));
        self.size.set(size);
        self.whole.set(true);
        if let Some(t) = &*self.tree.borrow() {
            let [w, h] = self.logical_size();
            t.set(0, item::window::WIDTH, Value::Num(w as f64));
            t.set(0, item::window::HEIGHT, Value::Num(h as f64));
        }
    }

    pub fn is_awake(&self) -> bool {
        self.awake.get()
    }

    /// On screen or not. Asleep, its rows are not kept up to date.
    pub fn set_awake(&self, on: bool) {
        if self.awake.replace(on) || !on {
            return;
        }
        self.whole.set(true);
        self.settle();
        self.popups.borrow().clone().iter().for_each(|p| p.tree.settle());
    }

    /// Creates and removes what an `if` or a `for` shows, now: to measure the
    /// window before it is shown, or right after something changed.
    pub fn settle(&self) {
        let tree = self.tree.borrow().clone();
        tree.iter().for_each(|t| t.settle());
    }

    /// Whether something has to be painted, once the elements know it
    /// (`paint::mark_dirty`).
    pub fn wants_paint(&self) -> bool {
        self.whole.get()
            || !self.region.borrow().is_empty()
            || self.tree.borrow().iter().any(|t| paint::needed(t, 0))
            || self.popups.borrow().iter().any(|p| p.moved.get() || paint::needed(&p.tree, 0))
    }

    /// What it was painted on has to be painted again.
    pub fn tree_gone(&self, t: &Tree) {
        paint::drawn(t, &mut self.region.borrow_mut());
    }

    /// Brings everything up to date and says which parts have to be painted.
    pub fn prepare(self: &Rc<Self>) -> Region {
        tree::settle();
        self.place_popups();
        tree::settle();
        self.follow_focus();
        tree::settle();
        paint::mark_dirty();
        graph::untracked(|| {
            let whole = self.whole.take();
            let mut region = self.region.take();
            let mut u = Update::new(self.size.get(), self.scale(), &mut region);
            if let Some(t) = &*self.tree.borrow() {
                u.tree(t, [0.0; 2], whole);
            }
            for p in &*self.popups.borrow() {
                u.tree(&p.tree, p.at.get(), p.moved.take() || whole);
            }
            let all = Rect::new(0, 0, self.size.get()[0], self.size.get()[1]);
            if whole {
                region.add(all);
            }
            region.within(&all)
        })
    }

    /// What it has, for looking into it.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        let trees = self.tree.borrow().clone().into_iter().map(|t| (t, [0.0; 2]));
        let popups = self.popups.borrow().clone();
        for (t, at) in trees.chain(popups.iter().map(|p| (p.tree.clone(), p.at.get()))) {
            graph::untracked(|| paint::describe(&t, 0, at, 0, &mut out));
        }
        out
    }

    /// Paints some areas, as everything was when it was prepared.
    pub fn paint(&self, pixels: &mut [Pixel], stride: usize, region: &Region) {
        if region.is_empty() {
            return;
        }
        crate::text::begin_frame();
        graph::untracked(|| {
            let canvas = Canvas { pixels, stride, region: region.areas() };
            let mut p = Painter::new(self.size.get(), self.scale(), canvas);
            if let Some(t) = &*self.tree.borrow() {
                p.tree(t, [0.0; 2]);
            }
            for x in &*self.popups.borrow() {
                p.tree(&x.tree, x.at.get());
            }
        });
    }

    /// The size of the popups, and their place when it changes.
    fn place_popups(&self) {
        let all = self.popups.borrow().clone();
        for p in all {
            let size = popup_size(&p.tree, false);
            if size != p.size.get() || self.whole.get() {
                self.place(&p, size);
            }
        }
    }

    fn place(&self, p: &Popup, size: [f32; 2]) {
        graph::untracked(|| {
            p.size.set(size);
            let (Some(t), Some(owner)) = (p.anchor.0.upgrade(), p.owner.upgrade()) else { return };
            let own = p.tree.run(0, owner.def.popups[p.number as usize].position, &[]);
            let (x, y) = (own.field(0).f32(), own.field(1).f32());
            let (at, g, base) = (t.absolute(p.anchor.1), t.geometry(p.anchor.1), self.origin(&t));
            let place = [base[0] + at[0] + g[0] + x, base[1] + at[1] + g[1] + y];
            // Inside the window.
            let all = self.logical_size();
            let place = std::array::from_fn(|i| {
                let fits = place[i] >= 0.0 && place[i] + size[i] <= all[i];
                if fits { place[i] } else { place[i].min(all[i] - size[i].min(all[i])).max(0.0) }
            });
            if p.at.replace(place) != place {
                p.moved.set(true);
            }
        });
    }

    /// Where the window or popup a tree is in starts.
    pub fn origin(&self, t: &Rc<Tree>) -> [f32; 2] {
        let top = t.top();
        self.popups.borrow().iter().find(|p| Rc::ptr_eq(&p.tree, &top)).map_or([0.0; 2], |p| p.at.get())
    }

    pub fn close(self: &Rc<Self>, p: &Rc<Popup>) {
        let i = self.popups.borrow().iter().position(|o| Rc::ptr_eq(o, p));
        let Some(i) = i else { return };
        let p = self.popups.borrow_mut().remove(i);
        paint::Update::new(self.size.get(), self.scale(), &mut self.region.borrow_mut()).withdraw(&p.tree, 0);
        graph::untracked(|| self.focus_from_popup(&p));
        if let Some((n, t)) = &p.open {
            if t.strong_count() > 0 {
                graph::set(*n, Value::Bool(false));
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        drop(graph::release(self.told, TOLD));
    }
}

/// The size a popup has. `new`: its own one counts.
fn popup_size(t: &Rc<Tree>, new: bool) -> [f32; 2] {
    let size = [(item::window::WIDTH, false), (item::window::HEIGHT, true)].map(|(k, vertical)| {
        let room = t.room(vertical);
        let own = if new { t.num(0, k) } else { 0.0 };
        let v = room.limit(if own > 0.0 { own } else { room.wanted });
        t.set(0, k, Value::Num(v as f64));
        v
    });
    size
}

pub fn show_popup(t: &Rc<Tree>, popup: u32, anchor: (Rc<Tree>, u32), open: Option<Node>, policy: u32) {
    let Some(w) = t.window() else { return };
    close_popup(t, popup);
    let def = &t.def.popups[popup as usize];
    let d = crate::unit::tree(def.tree);
    let tree = Tree::new(d, ground(d), t.ups_for(def.inst), t.globals.clone(), t.window.clone(), t.depth + 1, NONE);
    let p = Rc::new(Popup {
        owner: Rc::downgrade(t),
        number: popup,
        anchor: (Rc::downgrade(&anchor.0), anchor.1),
        open: open.and_then(|n| {
            let n = graph::resolve(n);
            Some((n, Rc::downgrade(&graph::owner(n)?)))
        }),
        policy,
        at: Cell::default(),
        size: Cell::default(),
        moved: Cell::new(true),
        before: RefCell::default(),
        tree,
    });
    graph::untracked(|| {
        p.tree.settle();
        let size = popup_size(&p.tree, true);
        w.place(&p, size);
        // One at a time from the same element.
        let same: Vec<_> = w
            .popups
            .borrow()
            .iter()
            .filter(|o| o.anchor.1 == anchor.1 && o.anchor.0.ptr_eq(&p.anchor.0))
            .cloned()
            .collect();
        same.iter().for_each(|o| w.close(o));
        *p.before.borrow_mut() = w.focus_to_popup();
        if let Some((n, _)) = &p.open {
            graph::set(*n, Value::Bool(true));
        }
        w.popups.borrow_mut().push(p.clone());
        p.tree.init();
    });
}

pub fn close_popup(t: &Rc<Tree>, popup: u32) {
    let Some(w) = t.window() else { return };
    let me = Rc::downgrade(t);
    let found = w.popups.borrow().iter().find(|p| p.number == popup && p.owner.ptr_eq(&me)).cloned();
    if let Some(p) = found {
        w.close(&p);
    }
}
