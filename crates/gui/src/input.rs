//! The keyboard: what is held, who has the focus, and who hears each key. The
//! mouse is in `pointer`.

use crate::defs::{REPEATER, item};
use crate::graph;
use crate::pointer::{Pointer, clips};
use crate::scroll;
use crate::timer::{Timer, Times};
use crate::tree::{self, Tree};
use crate::value::{SharedText, Value};
use crate::window::{Popup, Window};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Half of the time the caret takes to blink, and whether it does, as the
/// desktop says.
struct Caret {
    time: Cell<Duration>,
    blinks: Cell<bool>,
}
thread_local!(static CARET: Caret = const {
    Caret { time: Cell::new(Duration::from_millis(500)), blinks: Cell::new(true) }
});

pub fn set_blink_time(d: Duration) {
    CARET.with(|c| c.time.set(d));
}
pub fn set_blinking(on: bool) {
    CARET.with(|c| c.blinks.set(on));
}

/// The keys that write nothing.
pub mod key {
    pub const BACKSPACE: char = '\u{8}';
    pub const TAB: char = '\u{9}';
    pub const RETURN: char = '\u{a}';
    pub const SHIFT: char = '\u{10}';
    pub const CONTROL: char = '\u{11}';
    pub const ALT: char = '\u{12}';
    pub const ALT_GR: char = '\u{13}';
    pub const CAPS_LOCK: char = '\u{14}';
    pub const SHIFT_R: char = '\u{15}';
    pub const CONTROL_R: char = '\u{16}';
    pub const META: char = '\u{17}';
    pub const META_R: char = '\u{18}';
    pub const BACKTAB: char = '\u{19}';
    pub const ESCAPE: char = '\u{1b}';
    pub const DELETE: char = '\u{7f}';
    pub const UP: char = '\u{f700}';
    pub const DOWN: char = '\u{f701}';
    pub const LEFT: char = '\u{f702}';
    pub const RIGHT: char = '\u{f703}';
    pub const F1: char = '\u{f704}';
    pub const INSERT: char = '\u{f727}';
    pub const HOME: char = '\u{f729}';
    pub const END: char = '\u{f72b}';
    pub const PAGE_UP: char = '\u{f72c}';
    pub const PAGE_DOWN: char = '\u{f72d}';
    pub const SCROLL_LOCK: char = '\u{f72f}';
    pub const PAUSE: char = '\u{f730}';
    pub const SYS_REQ: char = '\u{f731}';
    pub const STOP: char = '\u{f734}';
    pub const MENU: char = '\u{f735}';
    pub const BACK: char = '\u{f748}';
}

#[derive(Clone)]
pub struct Item {
    pub tree: Rc<Tree>,
    pub node: u32,
}

/// An element that may not exist any more.
#[derive(Clone)]
pub struct Held {
    tree: Weak<Tree>,
    node: u32,
}

impl PartialEq for Held {
    fn eq(&self, o: &Self) -> bool {
        self.node == o.node && self.tree.ptr_eq(&o.tree)
    }
}

impl Held {
    pub fn new(t: &Rc<Tree>, node: u32) -> Self {
        Self { tree: Rc::downgrade(t), node }
    }
    pub fn get(&self) -> Option<Item> {
        Some(Item { tree: self.tree.upgrade()?, node: self.node })
    }
    pub fn is(&self, t: &Rc<Tree>, node: u32) -> bool {
        self.node == node && std::ptr::eq(self.tree.as_ptr(), Rc::as_ptr(t))
    }
}

impl Item {
    pub fn held(&self) -> Held {
        Held::new(&self.tree, self.node)
    }
    pub fn class(&self) -> u32 {
        self.tree.node(self.node).class
    }
    pub fn up(&self) -> Option<Self> {
        self.tree.parent(self.node).map(|(tree, node)| Self { tree, node })
    }
    /// Where it is, in the space it is placed in.
    pub fn frame(&self) -> [f32; 4] {
        crate::pointer::frame(&self.tree, self.node)
    }
}

// ---------------------------------------------------------------- modifiers

/// The keys that change what others do, each side on its own.
#[derive(Clone, Copy, Default)]
struct Keys {
    alt: bool,
    alt_gr: bool,
    control: [bool; 2],
    meta: [bool; 2],
    shift: [bool; 2],
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Modifiers {
    pub alt: bool,
    pub control: bool,
    pub meta: bool,
    pub shift: bool,
}

thread_local!(static KEYS: Cell<Keys> = const { Cell::new(Keys {
    alt: false, alt_gr: false, control: [false; 2], meta: [false; 2], shift: [false; 2],
}) });

impl Keys {
    /// Whether that key is one of these.
    fn update(&mut self, c: char, pressed: bool) -> bool {
        let k = match c {
            key::ALT => &mut self.alt,
            key::ALT_GR => &mut self.alt_gr,
            key::CONTROL => &mut self.control[0],
            key::CONTROL_R => &mut self.control[1],
            key::META => &mut self.meta[0],
            key::META_R => &mut self.meta[1],
            key::SHIFT => &mut self.shift[0],
            key::SHIFT_R => &mut self.shift[1],
            _ => return false,
        };
        *k = pressed;
        true
    }
}

pub fn modifiers() -> Modifiers {
    let k = KEYS.with(Cell::get);
    Modifiers { alt: k.alt, control: k.control != [false; 2], meta: k.meta != [false; 2], shift: k.shift != [false; 2] }
}

/// The ones a key is pressed with. In Windows Ctrl+Alt can be Alt Gr: it is
/// if the key does not write what it would alone.
fn modifiers_for(text: &str, plain: &str) -> Modifiers {
    let mut m = modifiers();
    if cfg!(windows) && m.control && m.alt && !KEYS.with(Cell::get).alt_gr {
        let writes = if plain.is_empty() {
            text.chars().any(|c| !c.is_ascii_alphanumeric())
        } else {
            plain.to_lowercase() != text.to_lowercase()
        };
        if writes {
            (m.alt, m.control) = (false, false);
        }
    }
    m
}

/// The desktop says which ones are held: the others were let go somewhere
/// else.
pub fn release_all_but(held: Modifiers) {
    let mut k = KEYS.with(Cell::get);
    k.alt &= held.alt;
    for (keys, on) in [(&mut k.control, held.control), (&mut k.meta, held.meta), (&mut k.shift, held.shift)] {
        if !on {
            *keys = [false; 2];
        }
    }
    KEYS.with(|c| c.set(k));
}

impl Modifiers {
    pub fn value(self) -> Value {
        Value::structure([self.alt, self.control, self.meta, self.shift].map(Value::Bool))
    }
}

// ---------------------------------------------------------------- the state

/// What a window remembers of the mouse and the keyboard.
#[derive(Default)]
pub struct Input {
    pub pointer: RefCell<Pointer>,
    focus: RefCell<Option<Held>>,
    /// The caret is seen now; it blinks.
    caret: Cell<bool>,
    blink: Timer,
    /// The desktop knows that a text is being written, and where.
    writing: Cell<Option<[f32; 4]>>,
}

// ---------------------------------------------------------------- the focus

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reason {
    Program,
    Tab,
    Click,
    Window,
    Popup,
}

/// Whether an element takes the focus, or lets it go.
fn focus_event(w: &Rc<Window>, i: &Item, on: bool, reason: Reason) -> bool {
    use item::focus::*;
    let (t, n) = (&i.tree, i.node);
    match i.class() {
        item::FIELD => crate::field::focus(w, i, on, reason),
        item::LISTENER => {
            let refuses = || match reason {
                Reason::Tab => !t.flag(n, ON_TAB),
                Reason::Click => !t.flag(n, ON_CLICK),
                _ => false,
            };
            if on && (!t.flag(n, ENABLED) || refuses()) {
                return false;
            }
            t.set(n, HAS_KEYS, Value::Bool(on));
            true
        }
        _ => false,
    }
}

impl Item {
    /// Whether any of it is seen; with `moving`, whether it can be, once what
    /// is around moves its content.
    fn is_seen(&self, moving: bool) -> bool {
        let [x, y, w, h] = self.frame();
        // From here on, in the space of each one around it.
        let mut area = [[x, x + w], [y, y + h]];
        for i in std::iter::successors(self.up(), Self::up) {
            let [x, y, w, h] = i.frame();
            let size = [w, h];
            if clips(&i.tree, i.node) {
                if w <= 0.0 || h <= 0.0 {
                    return false;
                }
                for (a, size) in area.iter_mut().zip(size) {
                    *a = match moving && i.class() == item::MOVER {
                        // It can be brought to any place of it.
                        true => [0.0, size],
                        false => [a[0].max(0.0), a[1].min(size)],
                    };
                    if a[0] > a[1] {
                        return false;
                    }
                }
            }
            area = [area[0].map(|v| v + x), area[1].map(|v| v + y)];
        }
        area.iter().all(|a| a[1] >= 0.0)
    }

    /// Something around it is not shown.
    fn is_hidden(&self) -> bool {
        use item::clip::*;
        let hides = |i: &Self| i.class() == item::CLIP && i.tree.flag(i.node, VISIBILITY) && i.tree.flag(i.node, CLIP);
        std::iter::successors(Some(self.clone()), Self::up).any(|i| hides(&i))
    }
}

/// Everything in a tree that can have the focus, in the order it is written.
fn focusable(t: &Rc<Tree>, all: &mut Vec<Held>, start: &Held, found: &mut Option<usize>) {
    for (i, n) in t.def.nodes.iter().enumerate() {
        let i = i as u32;
        if start.is(t, i) {
            *found = Some(all.len());
        }
        match n.class {
            REPEATER => t.each_row(n.geom, |row| focusable(row, all, start, found)),
            item::LISTENER | item::FIELD => all.push(Held::new(t, i)),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// That one, or the next one that wants it.
    From,
    Next,
    Previous,
}

impl Window {
    pub fn focused(&self) -> Option<Item> {
        self.input.focus.borrow().as_ref().and_then(Held::get)
    }
    pub fn has_focus(&self, i: &Item) -> bool {
        self.input.focus.borrow().as_ref().is_some_and(|f| f.is(&i.tree, i.node))
    }

    pub fn ask_focus(self: &Rc<Self>, t: &Rc<Tree>, node: u32, on: bool) {
        graph::untracked(|| self.set_focus(&Item { tree: t.clone(), node }, on, Reason::Program));
    }

    fn take_focus(self: &Rc<Self>, reason: Reason) -> Option<Item> {
        let old = self.input.focus.take()?.get()?;
        focus_event(self, &old, false, reason);
        Some(old)
    }

    pub fn set_focus(self: &Rc<Self>, i: &Item, on: bool, reason: Reason) {
        if self.input.focus.borrow().as_ref().is_some_and(|f| f.tree.strong_count() > 0) && self.has_focus(i) == on {
            return;
        }
        self.take_focus(reason);
        if on {
            self.move_focus(i, Way::From, reason);
        }
    }

    fn move_focus(self: &Rc<Self>, start: &Item, way: Way, mut reason: Reason) {
        let (mut all, mut found) = (Vec::new(), None);
        let me = start.held();
        focusable(&start.tree.top(), &mut all, &me, &mut found);
        let Some(at) = found else { return };
        // The first one of the ones after it.
        let own = all.get(at).is_some_and(|h| *h == me) as usize;
        let mut after = all.split_off(at);
        let itself: Vec<Held> = after.drain(..own).collect();
        let order: Vec<Held> = match way {
            Way::From => itself.into_iter().chain(after).chain(all).collect(),
            Way::Next => after.into_iter().chain(all).chain(itself).collect(),
            Way::Previous => all.into_iter().rev().chain(after.into_iter().rev()).chain(itself).collect(),
        };
        for h in order {
            let Some(i) = h.get() else { continue };
            if h != me && reason == Reason::Program {
                reason = Reason::Tab;
            }
            let can = match reason {
                Reason::Program => true,
                reason => i.is_seen(reason == Reason::Tab),
            };
            if !can {
                continue;
            }
            *self.input.focus.borrow_mut() = Some(h);
            if focus_event(self, &i, true, reason) {
                scroll::into_view(self, &i, i.frame(), true);
                return;
            }
        }
        *self.input.focus.borrow_mut() = None;
    }

    fn tab(self: &Rc<Self>, way: Way) {
        match self.take_focus(Reason::Tab) {
            Some(old) => self.move_focus(&old, way, Reason::Tab),
            None => {
                let top = self.popups.borrow().last().map(|p| p.tree.clone());
                let Some(tree) = top.or_else(|| self.tree.borrow().clone()) else { return };
                self.move_focus(&Item { tree, node: 0 }, if way == Way::Next { Way::From } else { way }, Reason::Tab);
            }
        }
    }

    /// The desktop gives the keyboard to this window, or to another.
    pub fn set_active(self: &Rc<Self>, on: bool) {
        graph::untracked(|| {
            if let Some(i) = self.focused() {
                focus_event(self, &i, on, Reason::Window);
            }
            if !on {
                KEYS.with(|k| k.set(Keys::default()));
            }
        });
        tree::settle();
    }

    /// Whoever has the focus may be hidden, somewhere else, or gone.
    pub fn follow_focus(self: &Rc<Self>) {
        graph::untracked(|| {
            let i = self.focused();
            if i.as_ref().is_some_and(Item::is_hidden) {
                self.take_focus(Reason::Program);
            }
            match i.filter(|i| self.has_focus(i)) {
                Some(i) if i.class() == item::FIELD => {
                    if self.input.writing.get().is_some() {
                        crate::field::tell_place(self, &i);
                    }
                }
                _ => self.stop_writing(),
            }
        });
    }

    /// A text is being written there, from the start of the window.
    pub fn write_at(&self, at: [f32; 4], again: bool) {
        if self.input.writing.replace(Some(at)) != Some(at) || again {
            self.screen().set_writing(Some(at));
        }
    }
    pub fn stop_writing(&self) {
        self.input.blink.stop();
        if self.input.writing.take().is_some() {
            self.screen().set_writing(None);
        }
    }

    /// The caret is seen from now on, and blinks.
    pub fn show_caret(self: &Rc<Self>) {
        self.input.caret.set(true);
        let (time, blinks) = CARET.with(|c| (c.time.get(), c.blinks.get()));
        if !blinks {
            return self.input.blink.stop();
        }
        let w = Rc::downgrade(self);
        self.input.blink.start(Times::Forever, time, move || {
            let Some(w) = w.upgrade() else { return };
            w.input.caret.set(!w.input.caret.get());
            if let Some(i) = w.focused() {
                graph::wake(i.tree.paint_node(i.node));
            }
        });
    }
    pub fn hide_caret(&self) {
        self.input.blink.stop();
    }
    pub fn is_caret_seen(&self) -> bool {
        self.input.caret.get()
    }

    /// A popup takes the focus. Who had it.
    pub fn focus_to_popup(self: &Rc<Self>) -> Option<Held> {
        self.take_focus(Reason::Popup).map(|i| i.held())
    }
    /// And gives it back.
    pub fn focus_from_popup(self: &Rc<Self>, p: &Popup) {
        if let Some(i) = p.before.borrow_mut().take().and_then(|h| h.get()) {
            self.set_focus(&i, true, Reason::Popup);
        } else if self.focused().is_some_and(|i| Rc::ptr_eq(&i.tree.top(), &p.tree)) {
            self.take_focus(Reason::Popup);
        }
    }

    /// Nobody keeps the focus where it can never be seen.
    pub fn drop_lost_focus(self: &Rc<Self>) {
        if self.focused().is_some_and(|i| !i.is_seen(true)) {
            self.take_focus(Reason::Tab);
        }
    }

    // ------------------------------------------------------------ the keyboard

    /// A key was pressed or let go. `text`: what it writes, or its code;
    /// `plain`: what it would write alone, if it is known.
    pub fn key(self: &Rc<Self>, text: &str, plain: &str, pressed: bool, repeat: bool) -> bool {
        tree::settle();
        let took = graph::untracked(|| self.do_key(text, plain, pressed, repeat));
        tree::settle();
        took
    }

    fn do_key(self: &Rc<Self>, text: &str, plain: &str, pressed: bool, repeat: bool) -> bool {
        let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
        let text: SharedText = nfc.normalize(text).as_ref().into();
        let first = text.chars().next().unwrap_or_default();
        let mut keys = KEYS.with(Cell::get);
        if keys.update(first, pressed) {
            KEYS.with(|k| k.set(keys));
        }
        let modifiers = modifiers_for(&text, plain);
        let k = Key { text, first, repeat, modifiers };
        self.drop_lost_focus();
        let mut i = self.focused();
        while let Some(who) = i {
            let took = match who.class() {
                item::FIELD => pressed && crate::field::key(self, &who, &k),
                item::LISTENER => {
                    use item::focus::*;
                    pressed && who.tree.call(who.node, KEY_TYPED, &[k.value()]).num() as u32 == 1
                }
                _ => false,
            };
            if took {
                return true;
            }
            i = who.up();
        }
        let m = k.modifiers;
        if !pressed {
            return false;
        }
        if !(m.control || m.meta || m.alt) {
            let back = first == key::BACKTAB || (first == key::TAB && m.shift);
            if back || first == key::TAB {
                self.tab(if back { Way::Previous } else { Way::Next });
                return true;
            }
        }
        if first == key::ESCAPE {
            let top = self.popups.borrow().last().cloned();
            top.iter().filter(|p| p.policy < 2).for_each(|p| self.close(p));
            return true;
        }
        false
    }

    /// Letters that are being put together, not written yet.
    pub fn compose(self: &Rc<Self>, text: &str, selected: Option<(usize, usize)>) {
        graph::untracked(|| {
            if let Some(i) = self.focused().filter(|i| i.class() == item::FIELD) {
                crate::field::compose(self, &i, text, selected);
            }
        });
        tree::settle();
    }
    /// They are written.
    pub fn commit(self: &Rc<Self>, text: &str) {
        graph::untracked(|| {
            if let Some(i) = self.focused().filter(|i| i.class() == item::FIELD) {
                crate::field::commit(self, &i, text);
            }
        });
        tree::settle();
    }
}

/// A key as the elements hear it.
pub struct Key {
    pub text: SharedText,
    pub first: char,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

impl Key {
    pub fn value(&self) -> Value {
        Value::structure([self.modifiers.value(), Value::Bool(self.repeat), Value::Str(self.text.clone())])
    }
}

pub fn select(t: &Rc<Tree>, node: u32, from: i32, to: i32) {
    if let Some(w) = t.window() {
        graph::untracked(|| crate::field::select(&w, &Item { tree: t.clone(), node }, from, to));
    }
}
pub fn select_all(t: &Rc<Tree>, node: u32) {
    if let Some(w) = t.window() {
        graph::untracked(|| crate::field::select_all(&w, &Item { tree: t.clone(), node }));
    }
}
