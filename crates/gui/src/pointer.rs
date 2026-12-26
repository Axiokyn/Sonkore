//! The mouse, the wheel and the fingers: who hears each thing they do.
//!
//! For every event the window looks at what there is under it, the one in
//! front first. Moving tells the first one that cares, and it and whatever is
//! around it know that the mouse is there. A press is offered one by one until
//! someone keeps it; that one hears everything until the button is let go. A
//! wheel is offered in the same way.

use crate::defs::{NONE, REPEATER, TreeDef, item};
use crate::graph;
use crate::input::{Held, Item, Reason, modifiers};
use crate::scroll::Pane;
use crate::timer::{Timer, Times};
use crate::tree::{self, Tree};
use crate::value::Value;
use crate::window::{Popup, Window};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const OTHER: u32 = 0;
pub const LEFT: u32 = 1;
pub const MIDDLE: u32 = 3;

/// The arrow for writing, among the ones of the design language.
const WRITING: u32 = 7;

const MS: u64 = 1_000_000;
/// A finger on something that can move may be about to move it: what is under
/// it waits this long to hear the press.
const DOUBT: Duration = Duration::from_millis(100);
/// It moves it if it goes this far, in units, within this time.
const FAR: f32 = 8.0;
const SOON: u64 = 500 * MS;
/// While the wheel turns with the mouse still, it moves the same thing even
/// if another one that moves comes under the mouse.
const SAME_TURN: u64 = 800 * MS;
const STILL: f32 = 2.0;
/// The presses of a double click are this close.
const NEAR: f32 = 10.0;

const HALF: Duration = Duration::from_millis(500);
thread_local!(static CLICK_TIME: Cell<Duration> = const { Cell::new(HALF) });

/// The most time between the clicks of a double one, as the desktop says.
pub fn set_click_time(d: Duration) {
    CLICK_TIME.with(|t| t.set(d));
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Press,
    Release,
    Move,
    Wheel(Turn),
    /// It is not here any more. It has no place.
    Leave,
}

/// The parts of what a wheel or a touchpad does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Turn {
    /// One of a wheel: things glide.
    Notch,
    /// The fingers touch the touchpad, move on it, and leave it.
    Begin,
    Follow,
    End,
    /// Things move at once, and nothing else.
    Jump,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Event {
    pub kind: Kind,
    /// In units, from the element that hears it.
    pub at: [f32; 2],
    pub button: u32,
    /// How many presses there were before this one, one right after another.
    pub clicks: u8,
    /// Which finger; 0: the mouse.
    pub finger: i32,
    /// How far a wheel moves things.
    pub by: [f32; 2],
}

impl Event {
    pub fn new(kind: Kind, at: [f32; 2]) -> Self {
        Self { kind, at, button: OTHER, clicks: 0, finger: 0, by: [0.0; 2] }
    }
    pub fn button(kind: Kind, at: [f32; 2], button: u32) -> Self {
        Self { button, ..Self::new(kind, at) }
    }
    pub fn wheel(at: [f32; 2], by: [f32; 2], turn: Turn) -> Self {
        Self { by, ..Self::new(Kind::Wheel(turn), at) }
    }
}

/// What an element does with an event.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    /// Nothing: it is for others.
    Pass,
    Took,
    /// And everything until the button is let go is for it.
    Kept,
}

fn minus(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn within(d: [f32; 2], far: f32) -> bool {
    d[0].hypot(d[1]) < far
}

fn holds(size: [f32; 2], at: [f32; 2]) -> bool {
    (0..2).all(|i| (0.0..size[i]).contains(&at[i]))
}

/// Where an element is, in the space it is placed in: x, y, width, height.
pub fn frame(t: &Rc<Tree>, node: u32) -> [f32; 4] {
    if node == 0 && t.rep == NONE && t.node(0).class == item::WINDOW {
        return [0.0, 0.0, t.num(0, item::window::WIDTH), t.num(0, item::window::HEIGHT)];
    }
    t.geometry(node)
}

/// Whether nothing of what it has inside is seen, or heard, out of it.
pub fn clips(t: &Rc<Tree>, node: u32) -> bool {
    match t.node(node).class {
        item::CLIP => t.flag(node, item::clip::CLIP),
        item::MOVER => true,
        _ => false,
    }
}

// ---------------------------------------------------------------- what there is under it

fn hears(class: u32) -> bool {
    matches!(class, item::TOUCH | item::LISTENER | item::MOVER | item::FIELD)
}

/// For each element of a tree, the ones right inside that hear something or
/// have someone inside who does, the ones in front first.
struct Listeners {
    inside: Vec<Box<[u32]>>,
    any: bool,
}

fn listeners(d: &'static TreeDef) -> Rc<Listeners> {
    thread_local!(static ALL: RefCell<HashMap<*const TreeDef, Rc<Listeners>>> = RefCell::default());
    if let Some(l) = ALL.with(|a| a.borrow().get(&std::ptr::from_ref(d)).cloned()) {
        return l;
    }
    let mut hear: Vec<bool> = vec![false; d.nodes.len()];
    let mut inside = vec![Box::default(); d.nodes.len()];
    // Whatever is inside has a higher number: it is known already.
    for i in (0..d.nodes.len()).rev() {
        let n = &d.nodes[i];
        if n.class == REPEATER {
            hear[i] = listeners(crate::unit::tree(d.reps[n.geom as usize].tree)).any;
            continue;
        }
        let next = |c: &usize| Some(d.nodes[*c].end as usize).filter(|c| *c < n.end as usize);
        let first = Some(i + 1).filter(|c| *c < n.end as usize);
        let mut all: Vec<u32> = std::iter::successors(first, next).filter(|c| hear[*c]).map(|c| c as u32).collect();
        all.reverse();
        hear[i] = hears(n.class) || !all.is_empty();
        inside[i] = all.into();
    }
    let l = Rc::new(Listeners { any: hear.first().is_some_and(|h| *h), inside });
    ALL.with(|a| a.borrow_mut().insert(std::ptr::from_ref(d), l.clone()));
    l
}

/// Someone under the mouse who hears.
struct Hit {
    item: Item,
    /// Where the mouse is, from it.
    at: [f32; 2],
    /// The closest one around it that is under the mouse too.
    around: Option<usize>,
}

#[derive(Default)]
struct Under {
    /// Each one after the one it is inside of.
    hits: Vec<Hit>,
    /// From the one in front to the one at the back.
    order: Vec<usize>,
}

impl Under {
    fn look(&mut self, t: &Rc<Tree>, node: u32, at: [f32; 2], around: Option<usize>) {
        let [x, y, w, h] = frame(t, node);
        let at = minus(at, [x, y]);
        let over = holds([w, h], at);
        if !over && clips(t, node) {
            return;
        }
        let me = (over && hears(t.node(node).class)).then(|| {
            self.hits.push(Hit { item: Item { tree: t.clone(), node }, at, around });
            self.hits.len() - 1
        });
        for &c in &listeners(t.def).inside[node as usize] {
            let n = t.node(c);
            if n.class != REPEATER {
                self.look(t, c, at, me.or(around));
                continue;
            }
            for row in (0..t.row_count(n.geom)).rev().filter_map(|i| t.row(n.geom, i)) {
                self.look(&row, 0, at, me.or(around));
            }
        }
        self.order.extend(me);
    }

    /// Who the mouse is for: the first one that cares.
    fn target(&self) -> Option<usize> {
        self.order.iter().copied().find(|i| self.hits[*i].item.cares())
    }

    /// One of them and those around it.
    fn from(&self, i: usize) -> impl Iterator<Item = &Hit> {
        std::iter::successors(Some(i), |i| self.hits[*i].around).map(|i| &self.hits[i])
    }
}

impl Item {
    /// Whether the mouse stops at it.
    fn cares(&self) -> bool {
        match self.class() {
            item::TOUCH => self.tree.flag(self.node, item::touch::ENABLED),
            item::FIELD => self.tree.flag(self.node, item::input::ENABLED),
            _ => false,
        }
    }

    fn arrow(&self) -> u32 {
        match self.class() {
            item::TOUCH => self.tree.num(self.node, item::touch::CURSOR) as u32,
            _ => WRITING,
        }
    }

    /// Where it starts in the window, also from a popup.
    fn origin(&self, w: &Window) -> [f32; 2] {
        let [x, y] = self.tree.absolute(self.node);
        let [ox, oy, ..] = frame(&self.tree, self.node);
        let top = self.tree.top();
        let [px, py] = w.popups.borrow().iter().find(|p| Rc::ptr_eq(&p.tree, &top)).map_or([0.0; 2], |p| p.at.get());
        [x + ox + px, y + oy + py]
    }
}

// ---------------------------------------------------------------- what is remembered

/// Who has the button that is held.
struct Owner {
    who: Held,
    button: u32,
}

/// A finger that can move something.
struct Drag {
    /// What it could move, from the inside out.
    panes: Vec<Held>,
    from: [f32; 2],
    since: u64,
    last: [f32; 2],
    /// What it is moving.
    moving: Option<Held>,
}

/// What a window remembers of the mouse.
#[derive(Default)]
pub struct Pointer {
    /// Those that know it is over them: who it is for, and then those around.
    over: Vec<Held>,
    owner: Option<Owner>,
    drag: Option<Drag>,
    /// A press nobody has heard yet, and when they will.
    doubt: Option<(Event, Timer)>,
    /// What the wheel moves, since when, and where the mouse was.
    turning: Option<(Held, u64, [f32; 2])>,
    clicks: Clicks,
    /// There was a popup when the button was pressed.
    popup_on_press: bool,
    arrow: u32,
}

#[derive(Default)]
struct Clicks {
    who: Option<Held>,
    count: u8,
    when: Option<Instant>,
    at: [f32; 2],
    button: u32,
}

impl Clicks {
    /// Counts a press: how many there were right before it.
    fn press(&mut self, e: &Event) -> u8 {
        let now = crate::timer::now();
        let soon = |t: Instant| now.saturating_duration_since(t) < CLICK_TIME.with(Cell::get);
        let again = self.when.is_some_and(soon) && self.button == e.button && within(minus(e.at, self.at), NEAR);
        self.count = if again { self.count.wrapping_add(1) } else { 0 };
        self.when = Some(now);
        if !again {
            self.at = e.at;
        }
        self.button = e.button;
        self.count
    }

    /// They count for who hears them: another one starts again.
    fn of(&mut self, who: &Held) -> u8 {
        if self.who.as_ref() != Some(who) {
            (self.who, self.count) = (Some(who.clone()), 0);
        }
        self.count
    }
}

// ---------------------------------------------------------------- what elements do

fn tell(i: &Item, what: u32, e: &Event) {
    use item::touch::MOUSE;
    if i.tree.prop(i.node, MOUSE).is_some() {
        let button = if matches!(e.kind, Kind::Press | Kind::Release) { e.button } else { OTHER };
        let e = Value::structure([Value::Num(button as f64), Value::Num(what as f64), modifiers().value()]);
        i.tree.call(i.node, MOUSE, &[e]);
    }
}

/// The values of what a touch area is told.
const CANCEL: u32 = 0;
const DOWN: u32 = 1;
const UP: u32 = 2;
const MOVE: u32 = 3;

/// It knows where the mouse is, and that it is over it.
fn hover(i: &Item, at: [f32; 2]) {
    use item::touch::*;
    if i.class() == item::TOUCH {
        i.tree.set(i.node, MOUSE_X, Value::Num(at[0] as f64));
        i.tree.set(i.node, MOUSE_Y, Value::Num(at[1] as f64));
        i.tree.set(i.node, UNDER_MOUSE, Value::Bool(true));
    }
}

fn leave(i: &Item) {
    if i.class() == item::TOUCH {
        i.tree.set(i.node, item::touch::UNDER_MOUSE, Value::Bool(false));
    }
}

/// A touch area hears an event. `owns`: the button that is held is for it.
fn touched(i: &Item, e: &Event, owns: bool) -> Answer {
    use item::touch::*;
    let (t, n) = (&i.tree, i.node);
    let main = e.button == LEFT;
    match e.kind {
        Kind::Press => {
            if main {
                t.set(n, PRESSED_X, Value::Num(e.at[0] as f64));
                t.set(n, PRESSED_Y, Value::Num(e.at[1] as f64));
                t.set(n, PRESSED, Value::Bool(true));
            }
            tell(i, DOWN, e);
            return Answer::Kept;
        }
        Kind::Release => {
            let [_, _, w, h] = t.geometry(n);
            if main && owns && holds([w, h], e.at) {
                t.call(n, CLICKED, &[]);
                if e.clicks % 2 == 1 {
                    t.call(n, CLICKED_TWICE, &[]);
                }
            }
            if main {
                t.set(n, PRESSED, Value::Bool(false));
            }
            tell(i, UP, e);
        }
        Kind::Move => {
            tell(i, MOVE, e);
            if owns {
                t.call(n, MOVED, &[]);
            }
        }
        Kind::Leave => {
            t.set(n, PRESSED, Value::Bool(false));
            tell(i, CANCEL, e);
        }
        Kind::Wheel(_) => {
            let v = Value::structure([Value::Num(e.by[0] as f64), Value::Num(e.by[1] as f64), modifiers().value()]);
            if t.call(n, WHEELED, &[v]).num() as u32 == 0 {
                return Answer::Pass;
            }
        }
    }
    Answer::Took
}

/// An element hears an event, with the place from where it starts.
fn hear(w: &Rc<Window>, i: &Item, e: &Event, owns: bool) -> Answer {
    match i.class() {
        item::TOUCH if i.cares() => touched(i, e, owns),
        item::FIELD if i.cares() => crate::field::mouse(w, i, e),
        item::LISTENER if e.kind == Kind::Press => {
            use item::focus::*;
            let wants = i.tree.flag(i.node, ENABLED) && i.tree.flag(i.node, ON_CLICK) && !w.has_focus(i);
            if !wants {
                return Answer::Pass;
            }
            w.set_focus(i, true, Reason::Click);
            Answer::Took
        }
        _ => Answer::Pass,
    }
}

// ---------------------------------------------------------------- the window

impl Window {
    /// The mouse, a finger or a wheel did something. Whether it was used.
    pub fn mouse(self: &Rc<Self>, e: Event) -> bool {
        graph::advance(crate::timer::clock());
        tree::settle();
        let took = graph::untracked(|| self.do_mouse(e));
        tree::settle();
        took
    }

    fn do_mouse(self: &Rc<Self>, mut e: Event) -> bool {
        self.drop_lost_focus();
        let mut s = self.input.pointer.take();
        match e.kind {
            Kind::Press => {
                e.clicks = s.clicks.press(&e);
                s.popup_on_press = !self.popups.borrow().is_empty();
            }
            Kind::Release => e.clicks = s.clicks.count,
            _ => {}
        }
        let closes = self.popup_that_closes(&e, s.popup_on_press);
        let took = match e.kind {
            Kind::Press => self.press(&mut s, &e),
            Kind::Release => self.release(&mut s, &e),
            Kind::Move => self.move_to(&mut s, &e),
            Kind::Wheel(turn) => self.turn(&mut s, &e, turn),
            Kind::Leave => self.left(&mut s),
        };
        self.keep_pointer(s);
        if let Some(p) = closes {
            self.close(&p);
        }
        took
    }

    /// Remembers it, and shows the arrow of who it is for.
    fn keep_pointer(&self, mut s: Pointer) {
        let who = s.owner.as_ref().map(|o| &o.who).or(s.over.first());
        let arrow = who.and_then(Held::get).map_or(0, |i| i.arrow());
        if s.doubt.is_none() && std::mem::replace(&mut s.arrow, arrow) != arrow {
            self.screen().set_cursor(arrow);
        }
        *self.input.pointer.borrow_mut() = s;
    }

    fn is_over(p: &Popup, at: [f32; 2]) -> bool {
        holds(p.size(), minus(at, p.at.get()))
    }

    /// The popup in front, if this event closes it.
    fn popup_that_closes(&self, e: &Event, there_was: bool) -> Option<Rc<Popup>> {
        let p = self.popups.borrow().last().cloned()?;
        let inside = Self::is_over(&p, e.at);
        let closes = match (e.kind, p.policy) {
            (Kind::Press, 0 | 1) => !inside,
            // The one that opened it is let go too: that one does not count.
            (Kind::Release, 0) => inside && there_was,
            _ => false,
        };
        closes.then_some(p)
    }

    /// While there is a popup, nothing else is under the mouse.
    fn under(&self, at: [f32; 2]) -> Under {
        let mut u = Under::default();
        let popup = self.popups.borrow().last().cloned();
        match popup {
            Some(p) if !Self::is_over(&p, at) => {}
            Some(p) => u.look(&p.tree, 0, minus(at, p.at.get()), None),
            None => {
                let root = self.tree.borrow().clone();
                root.iter().for_each(|t| u.look(t, 0, at, None));
            }
        }
        u
    }

    /// Tells who the mouse is over now, and who it is not over any more.
    fn point(&self, s: &mut Pointer, u: &Under) {
        let hits: Vec<&Hit> = match u.target() {
            Some(i) => u.from(i).filter(|h| h.item.cares()).collect(),
            None => Vec::new(),
        };
        hits.iter().for_each(|h| hover(&h.item, h.at));
        let new = hits.iter().map(|h| h.item.held()).collect();
        for h in std::mem::replace(&mut s.over, new) {
            if let Some(i) = h.get().filter(|_| !s.over.contains(&h)) {
                leave(&i);
            }
        }
    }

    /// Whoever had the button does not have it any more, without having let
    /// it go.
    fn cancel(self: &Rc<Self>, s: &mut Pointer) {
        if let Some(i) = s.owner.take().and_then(|o| o.who.get()) {
            match i.class() {
                item::TOUCH => drop(touched(&i, &Event::new(Kind::Leave, [0.0; 2]), true)),
                _ => drop(hear(self, &i, &Event::new(Kind::Leave, [0.0; 2]), true)),
            }
        }
    }

    /// Who has the button, if it is still there and wants it.
    fn owner(self: &Rc<Self>, s: &mut Pointer) -> Option<Item> {
        let i = s.owner.as_ref()?.who.get();
        if i.as_ref().is_none_or(|i| !i.cares()) {
            self.cancel(s);
            return None;
        }
        i
    }

    fn press(self: &Rc<Self>, s: &mut Pointer, e: &Event) -> bool {
        // Another button while one is held.
        if let Some(i) = self.owner(s) {
            let at = minus(e.at, i.origin(self));
            hear(self, &i, &Event { at, ..*e }, true);
            return true;
        }
        let u = self.under(e.at);
        if e.finger != 0 {
            let start = u.target().or(u.order.first().copied());
            let panes: Vec<Held> = start
                .into_iter()
                .flat_map(|i| u.from(i))
                .filter(|h| h.item.class() == item::MOVER)
                .map(|h| (Pane::new(&h.item), h.item.held()))
                .filter(|(p, _)| p.moves([1.0; 2]))
                .map(|(p, h)| {
                    p.hold();
                    h
                })
                .collect();
            if !panes.is_empty() {
                s.drag = Some(Drag { panes, from: e.at, since: graph::now(), last: e.at, moving: None });
                let (timer, w) = (Timer::default(), Rc::downgrade(self));
                timer.start(Times::Once, DOUBT, move || {
                    if let Some(w) = w.upgrade() {
                        w.end_doubt();
                    }
                });
                s.doubt = Some((*e, timer));
                return true;
            }
        }
        self.offer_press(s, e, &u)
    }

    fn offer_press(self: &Rc<Self>, s: &mut Pointer, e: &Event, u: &Under) -> bool {
        self.point(s, u);
        for h in u.order.iter().map(|i| &u.hits[*i]) {
            let held = h.item.held();
            let clicks = if s.clicks.who.as_ref() == Some(&held) { e.clicks } else { 0 };
            let answer = hear(self, &h.item, &Event { at: h.at, clicks, ..*e }, false);
            if answer == Answer::Pass {
                continue;
            }
            s.clicks.of(&held);
            if answer == Answer::Kept {
                s.owner = Some(Owner { who: held, button: e.button });
            }
            return true;
        }
        false
    }

    /// Whoever is under a finger hears its press now.
    fn hear_doubt(self: &Rc<Self>, s: &mut Pointer) {
        if let Some((e, _)) = s.doubt.take() {
            let u = self.under(e.at);
            self.offer_press(s, &e, &u);
        }
    }

    fn end_doubt(self: &Rc<Self>) {
        tree::settle();
        graph::untracked(|| {
            let mut s = self.input.pointer.take();
            self.hear_doubt(&mut s);
            self.keep_pointer(s);
        });
        tree::settle();
    }

    fn release(self: &Rc<Self>, s: &mut Pointer, e: &Event) -> bool {
        // It was only a touch.
        self.hear_doubt(s);
        if let Some(p) = s.drag.take().and_then(|d| d.moving).and_then(|h| h.get()) {
            Pane::new(&p).let_go(self);
            return true;
        }
        let owner = self.owner(s);
        if let Some(i) = &owner {
            let clicks = s.clicks.of(&i.held());
            let its = s.owner.as_ref().is_some_and(|o| o.button == e.button);
            hear(self, i, &Event { at: minus(e.at, i.origin(self)), clicks, ..*e }, its);
            if !its {
                return true;
            }
            s.owner = None;
        }
        // What it did may have changed what there is.
        tree::settle();
        self.move_to(s, &Event { kind: Kind::Move, button: OTHER, ..*e }) || owner.is_some()
    }

    fn move_to(self: &Rc<Self>, s: &mut Pointer, e: &Event) -> bool {
        if self.drag(s, e) || s.doubt.is_some() {
            return true;
        }
        if let Some(i) = self.owner(s) {
            for i in s.over.iter().filter_map(Held::get).filter(Item::cares) {
                hover(&i, minus(e.at, i.origin(self)));
            }
            hear(self, &i, &Event { at: minus(e.at, i.origin(self)), ..*e }, true);
            return true;
        }
        let u = self.under(e.at);
        self.point(s, &u);
        let target = u.target().map(|i| &u.hits[i]);
        target.is_some_and(|h| hear(self, &h.item, &Event { at: h.at, ..*e }, false) != Answer::Pass)
    }

    /// A finger moves what it can move, once it has gone far enough. Whether
    /// that is what it is doing.
    fn drag(self: &Rc<Self>, s: &mut Pointer, e: &Event) -> bool {
        let Some(d) = &mut s.drag else { return false };
        if d.moving.is_none() {
            let gone = minus(e.at, d.from);
            let way = gone.map(|v| if v.abs() > FAR { v } else { 0.0 });
            if graph::now() - d.since > SOON {
                s.drag = None;
                return false;
            }
            let moves = |h: &&Held| h.get().is_some_and(|i| Pane::new(&i).moves(way));
            let Some(pane) = d.panes.iter().find(moves).cloned() else { return false };
            // What was under the finger does not hear of it any more.
            (d.moving, d.last) = (Some(pane), e.at);
            s.doubt = None;
            self.cancel(s);
            self.point(s, &Under::default());
            return true;
        }
        let by = minus(e.at, std::mem::replace(&mut d.last, e.at));
        if let Some(i) = d.moving.as_ref().and_then(Held::get) {
            Pane::new(&i).push(by);
        }
        true
    }

    fn turn(self: &Rc<Self>, s: &mut Pointer, e: &Event, turn: Turn) -> bool {
        let mut e = *e;
        // Shift turns the wheel sideways.
        if modifiers().shift && !cfg!(target_os = "macos") {
            e.by.swap(0, 1);
        }
        if let Some(i) = self.owner(s) {
            hear(self, &i, &Event { at: minus(e.at, i.origin(self)), ..e }, true);
            return true;
        }
        let u = self.under(e.at);
        let panes = || u.order.iter().map(|i| &u.hits[*i]).filter(|h| h.item.class() == item::MOVER);
        let now = graph::now();
        match turn {
            Turn::Begin => {
                // The fingers stop whatever was gliding under them.
                panes().for_each(|h| Pane::new(&h.item).hold());
                s.turning = None;
            }
            Turn::End => {
                let last = s.turning.as_ref().and_then(|t| t.0.get());
                last.iter().for_each(|i| Pane::new(i).let_go(self));
                return last.is_some();
            }
            _ => {}
        }
        if e.by == [0.0; 2] {
            return false;
        }
        let same = |t: &&(Held, u64, [f32; 2])| {
            turn == Turn::Follow || (now - t.1 < SAME_TURN && within(minus(t.2, e.at), STILL))
        };
        let last = s.turning.as_ref().filter(same).and_then(|t| panes().find(|h| t.0.is(&h.item.tree, h.item.node)));
        for h in last.into_iter().chain(u.order.iter().map(|i| &u.hits[*i])) {
            if h.item.class() != item::MOVER {
                if hear(self, &h.item, &Event { at: h.at, ..e }, false) != Answer::Pass {
                    return true;
                }
                continue;
            }
            let pane = Pane::new(&h.item);
            if !pane.moves(e.by) {
                continue;
            }
            match turn {
                Turn::Notch => pane.glide(self, e.by),
                _ => pane.push(e.by),
            }
            s.turning = Some((h.item.held(), now, e.at));
            // Something else is under the mouse now.
            tree::settle();
            self.move_to(s, &Event::new(Kind::Move, e.at));
            return true;
        }
        false
    }

    fn left(self: &Rc<Self>, s: &mut Pointer) -> bool {
        (s.doubt, s.drag, s.turning) = (None, None, None);
        self.cancel(s);
        self.point(s, &Under::default());
        false
    }
}
