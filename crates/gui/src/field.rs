//! Texts that are written: the caret, the selection, the keys, the clipboard
//! and what can be undone.

use crate::defs::item::input as prop;
use crate::graph;
use crate::input::{Item, Key, Reason, key};
use crate::items::State;
use crate::pointer::{Answer, Event, Kind, LEFT, MIDDLE};
use crate::scroll;
use crate::text::{self, Marks, Text};
use crate::tree::Tree;
use crate::value::{SharedText, Value};
use crate::window::Window;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// Where what is copied goes.
pub trait Clipboard {
    /// `primary`: what is merely selected, for the middle button.
    fn text(&self, primary: bool) -> Option<String>;
    fn set_text(&self, primary: bool, text: &str);
}

/// Only for this program: for tests, or if the desktop has none.
#[derive(Default)]
struct Pocket([RefCell<Option<String>>; 2]);

impl Clipboard for Pocket {
    fn text(&self, primary: bool) -> Option<String> {
        self.0[primary as usize].borrow().clone()
    }
    fn set_text(&self, primary: bool, text: &str) {
        *self.0[primary as usize].borrow_mut() = Some(text.into());
    }
}

thread_local!(static CLIPBOARD: RefCell<Rc<dyn Clipboard>> = RefCell::new(Rc::new(Pocket::default())));

pub fn set_clipboard(c: Rc<dyn Clipboard>) {
    CLIPBOARD.with(|x| *x.borrow_mut() = c);
}
/// Lets go of the one of the desktop, also when the program is ending.
pub fn forget_clipboard() {
    let _ = CLIPBOARD.try_with(|x| x.replace(Rc::new(Pocket::default())));
}
fn clipboard() -> Rc<dyn Clipboard> {
    CLIPBOARD.with(|c| c.borrow().clone())
}

/// Something that was written or deleted.
#[derive(Clone)]
struct Change {
    at: usize,
    text: String,
    /// Before it.
    cursor: usize,
    anchor: usize,
    written: bool,
}

/// What a text that is written remembers.
#[derive(Default)]
pub struct Field {
    /// Its letters, chosen.
    pub shaped: Option<Box<Text>>,
    /// The text the rest is about.
    text: SharedText,
    cursor: usize,
    /// The caret belongs to the line above.
    above: bool,
    /// Where the selection started.
    anchor: usize,
    /// Where the caret would like to be when it goes up and down.
    column: f32,
    /// Which click it is, while the button is held.
    pressed: u8,
    focused: bool,
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// Letters that are being put together, and which are selected.
    composed: String,
    composed_part: Option<(usize, usize)>,
}

impl Field {
    /// The text changed outside.
    fn align(&mut self, text: &SharedText) {
        if self.text == *text {
            return;
        }
        self.text = text.clone();
        self.undo.clear();
        self.redo.clear();
        self.cursor = whole_letter(text, self.cursor);
        self.anchor = whole_letter(text, self.anchor);
        self.above = false;
    }
    fn selected(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn composing(&self) -> Range<usize> {
        self.cursor..self.cursor + self.composed.len()
    }
    /// The byte of the text for one of what is seen.
    fn real(&self, seen: usize) -> usize {
        let c = self.composing();
        if seen <= c.start { seen } else { seen.max(c.end) - c.len() }
    }

    fn remember(&mut self, c: Change) {
        self.redo.clear();
        let Some(last) = self.undo.last_mut().filter(|l| l.written == c.written) else {
            self.undo.push(c);
            return;
        };
        if c.written && c.at == last.at + last.text.len() && c.text != "\n" && last.text != "\n" {
            last.text += &c.text;
        } else if !c.written && c.at + c.text.len() == last.at {
            last.at = c.at;
            last.text.insert_str(0, &c.text);
        } else {
            self.undo.push(c);
        }
    }
}

/// The end of the letter a byte is in, or itself between two of them.
fn whole_letter(text: &str, at: usize) -> usize {
    let at = text.ceil_char_boundary(at.min(text.len()));
    let mut c = GraphemeCursor::new(at, text.len(), true);
    match c.is_boundary(text, 0) {
        Ok(true) => at,
        _ => c.next_boundary(text, 0).ok().flatten().unwrap_or(text.len()),
    }
}

fn next_word(text: &str, from: usize) -> usize {
    let mut all = text.unicode_word_indices();
    all.find(|(i, w)| i + w.len() >= from).map_or(text.len(), |(i, w)| i + w.len())
}
fn previous_word(text: &str, from: usize) -> usize {
    text.unicode_word_indices().take_while(|(i, _)| *i <= from).last().map_or(0, |(i, _)| i)
}
fn word_at(text: &str, at: usize) -> Range<usize> {
    let mut all = text.unicode_word_indices().map(|(i, w)| i..i + w.len());
    match all.find(|w| w.end >= at) {
        Some(w) if w.start <= at => w,
        _ => previous_word(text, at)..next_word(text, at),
    }
}
fn next_break(text: &str, from: usize) -> usize {
    text.as_bytes().iter().skip(from).position(|c| *c == b'\n').map_or(text.len(), |i| from + i)
}
fn previous_break(text: &str, from: usize) -> usize {
    text.as_bytes()[..from.min(text.len())].iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1)
}

/// Where the caret can go.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Next,
    Previous,
    NextWord,
    PreviousWord,
    /// Only one character: an accent goes before its letter.
    PreviousChar,
    Down,
    Up,
    LineStart,
    LineEnd,
    ParagraphStart,
    ParagraphEnd,
    Start,
    End,
}

/// What a key does.
enum Order {
    Go(Way),
    Delete(Way),
}

fn order(k: &Key) -> Option<Order> {
    use Order::*;
    let m = k.modifiers;
    if m.control && !m.alt && !m.meta {
        match k.first {
            key::LEFT => return Some(Go(Way::PreviousWord)),
            key::RIGHT => return Some(Go(Way::NextWord)),
            key::UP => return Some(Go(Way::ParagraphStart)),
            key::DOWN => return Some(Go(Way::ParagraphEnd)),
            key::HOME => return Some(Go(Way::Start)),
            key::END => return Some(Go(Way::End)),
            key::BACKSPACE => return Some(Delete(Way::PreviousWord)),
            key::DELETE => return Some(Delete(Way::NextWord)),
            _ => {}
        }
    }
    Some(match k.first {
        key::LEFT => Go(Way::Previous),
        key::RIGHT => Go(Way::Next),
        key::UP => Go(Way::Up),
        key::DOWN => Go(Way::Down),
        key::HOME => Go(Way::LineStart),
        key::END => Go(Way::LineEnd),
        key::BACKSPACE => Delete(Way::PreviousChar),
        key::DELETE => Delete(Way::Next),
        _ => return None,
    })
}

/// Calls `f` with what an element remembers, up to date with its text.
fn with<R>(t: &Tree, node: u32, f: impl FnOnce(&mut Field) -> R) -> R {
    let now = t.string(node, prop::TEXT);
    let mut s = t.states[node as usize].borrow_mut();
    if !matches!(&*s, State::Field(_)) {
        *s = State::Field(Box::new(Field { text: now.clone(), ..Default::default() }));
    }
    let State::Field(x) = &mut *s else { unreachable!() };
    x.align(&now);
    f(x)
}

/// What is seen of a text: with the letters that are being put together.
pub fn seen(t: &Tree, node: u32) -> SharedText {
    with(t, node, |f| {
        if f.composed.is_empty() {
            return f.text.clone();
        }
        let (a, b) = f.text.split_at(f.cursor);
        [a, &f.composed, b].concat().into()
    })
}

/// What is selected of it, and where the caret is.
pub fn marks(t: &Tree, node: u32) -> Marks {
    let on = t.flag(node, prop::ENABLED);
    let width = t.num(node, prop::CURSOR_WIDTH);
    let blinks = t.window().is_some_and(|w| w.is_caret_seen());
    with(t, node, |f| {
        if !f.composed.is_empty() {
            let part = f.composed_part.map(|(a, b)| f.cursor + a..f.cursor + b);
            let end = f.composing().end;
            return Marks { caret: part.as_ref().map(|p| (p.end, f.above, width)), selected: part.unwrap_or(end..end) };
        }
        let selected = f.selected();
        let shown = selected.is_empty() && on && f.focused && blinks;
        Marks { selected, caret: shown.then_some((f.cursor, f.above, width)) }
    })
}

/// Where the selection starts, and where the caret is.
pub fn selection(t: &Tree, node: u32) -> (usize, usize) {
    with(t, node, |f| (f.anchor, f.cursor))
}

/// One of these texts, with everything it needs to change.
struct Here<'a> {
    w: &'a Rc<Window>,
    i: &'a Item,
}

impl Here<'_> {
    fn with<R>(&self, f: impl FnOnce(&mut Field) -> R) -> R {
        with(&self.i.tree, self.i.node, f)
    }
    fn flag(&self, k: u32) -> bool {
        self.i.tree.flag(self.i.node, k)
    }
    fn call(&self, k: u32, args: &[Value]) -> Value {
        self.i.tree.call(self.i.node, k, args)
    }
    fn repaint(&self) {
        graph::wake(self.i.tree.paint_node(self.i.node));
    }

    fn put(&self, text: String) {
        let text: SharedText = text.into();
        self.with(|f| f.text = text.clone());
        self.i.tree.set(self.i.node, prop::TEXT, Value::Str(text));
    }

    fn caret_at(&self, at: usize, above: bool) -> [f32; 4] {
        let (t, n) = (&self.i.tree, self.i.node);
        let (space, width) = (t.space(n), t.num(n, prop::CURSOR_WIDTH));
        t.with_text(n, |x| x.caret(&space, at, above, width))
    }
    fn caret(&self) -> [f32; 4] {
        let (at, above) = self.with(|f| (f.cursor, f.above));
        self.caret_at(at, above)
    }
    fn byte_at(&self, p: [f32; 2]) -> (usize, bool) {
        let (t, n) = (&self.i.tree, self.i.node);
        let space = t.space(n);
        let (at, above) = t.with_text(n, |x| x.byte_at(&space, p[0], p[1]));
        (self.with(|f| f.real(at)), above)
    }

    /// Moves the caret. `tell`: it is seen, and the desktop knows.
    fn go(&self, at: usize, above: bool, keep_column: bool, tell: bool) {
        self.with(|f| (f.cursor, f.above) = (at, above));
        let c = self.caret_at(at, above);
        if !keep_column {
            self.with(|f| f.column = c[0]);
        }
        self.repaint();
        if tell && self.with(|f| f.focused) {
            let g = self.i.tree.geometry(self.i.node);
            scroll::into_view(self.w, self.i, [c[0] + g[0], c[1] + g[1], c[2], c[3]], false);
            self.write(false);
        }
    }

    /// Tells the desktop where it is written.
    fn write(&self, again: bool) {
        if self.flag(prop::READ_ONLY) || !self.with(|f| f.focused) {
            return;
        }
        let (c, t) = (self.caret(), &self.i.tree);
        let (at, g, base) = (t.absolute(self.i.node), t.geometry(self.i.node), self.w.origin(t));
        let at = [base[0] + at[0] + g[0] + c[0], base[1] + at[1] + g[1] + c[1], c[2], c[3]];
        self.w.write_at(at, again);
    }

    fn walk(&self, way: Way, select: bool, tell: bool) {
        let (text, selected, cursor, column) = self.with(|f| (f.text.clone(), f.selected(), f.cursor, f.column));
        if text.is_empty() {
            return;
        }
        let mut letters = GraphemeCursor::new(cursor, text.len(), true);
        let alone = selected.is_empty() || select;
        let seen = |x: f32, dy: f32| {
            let c = self.caret();
            self.byte_at([x, c[1] + c[3] / 2.0 + dy])
        };
        let line = || text::letter_size(&self.i.tree.style(self.i.node), ' ')[1];
        let here = |at: usize| (at, false);
        let (at, above) = match way {
            Way::Next if alone => here(letters.next_boundary(&text, 0).ok().flatten().unwrap_or(text.len())),
            Way::Next => here(selected.end),
            Way::Previous if alone => here(letters.prev_boundary(&text, 0).ok().flatten().unwrap_or(0)),
            Way::Previous => here(selected.start),
            Way::PreviousChar => here(text[..cursor].char_indices().next_back().map_or(0, |c| c.0)),
            Way::NextWord => here(next_word(&text, cursor + 1)),
            Way::PreviousWord => here(previous_word(&text, cursor.saturating_sub(1))),
            Way::Down => seen(column, line()),
            Way::Up => seen(column, -line()),
            Way::LineStart => seen(0.0, 0.0),
            Way::LineEnd => seen(f32::MAX, 0.0),
            Way::ParagraphStart => here(previous_break(&text, cursor.saturating_sub(1))),
            Way::ParagraphEnd => here(next_break(&text, cursor + 1)),
            Way::Start => here(0),
            Way::End => here(text.len()),
        };
        if !select {
            self.with(|f| f.anchor = at);
        }
        self.go(at, above, matches!(way, Way::Up | Way::Down), tell);
        self.show_caret();
    }

    fn show_caret(&self) {
        if self.with(|f| f.focused) {
            self.w.show_caret();
            self.repaint();
        }
    }

    fn delete_selected(&self, tell: bool) {
        let (text, s, cursor, anchor) = self.with(|f| (f.text.clone(), f.selected(), f.cursor, f.anchor));
        if s.is_empty() {
            return;
        }
        self.put([&text[..s.start], &text[s.end..]].concat());
        self.with(|f| {
            f.anchor = s.start;
            f.remember(Change { at: s.start, text: text[s.clone()].into(), cursor, anchor, written: false });
            (f.cursor, f.above) = (s.start, false);
        });
        self.repaint();
        if tell {
            self.go(s.start, false, false, true);
            self.call(prop::EDITED, &[]);
        }
    }

    /// Writes where the caret is, instead of what is selected.
    fn insert(&self, new: &str) {
        if new.is_empty() {
            return;
        }
        let (cursor, anchor) = self.with(|f| (f.cursor, f.anchor));
        self.delete_selected(false);
        let (text, at) = self.with(|f| (f.text.clone(), f.cursor));
        self.with(|f| f.remember(Change { at, text: new.into(), cursor, anchor, written: true }));
        self.put([&text[..at], new, &text[at..]].concat());
        self.with(|f| f.anchor = at + new.len());
        self.go(at + new.len(), false, false, true);
    }

    /// The same from somewhere else: a single line has no breaks.
    fn insert_all(&self, new: &str) {
        if new.is_empty() {
            return;
        }
        if self.flag(prop::SINGLE_LINE) && new.contains('\n') {
            self.insert(&new.replace('\n', " "));
        } else {
            self.insert(new);
        }
        self.call(prop::EDITED, &[]);
    }

    fn undo(&self, again: bool) {
        let Some(c) = self.with(|f| if again { f.redo.pop() } else { f.undo.pop() }) else { return };
        let text = self.with(|f| f.text.clone());
        let new = if c.written == again {
            [&text[..c.at], &c.text, &text[c.at..]].concat()
        } else {
            [&text[..c.at], &text[c.at + c.text.len()..]].concat()
        };
        self.put(new);
        let after = c.at + if c.written { c.text.len() } else { 0 };
        let (cursor, anchor) = if again { (after, after) } else { (c.cursor, c.anchor) };
        self.with(|f| {
            f.anchor = anchor;
            if again { f.undo.push(c) } else { f.redo.push(c) }
        });
        self.go(cursor, false, false, true);
        self.call(prop::EDITED, &[]);
    }

    fn copy(&self, primary: bool) {
        let part: String = self.with(|f| f.text[f.selected()].into());
        if !part.is_empty() {
            clipboard().set_text(primary, &part);
        }
    }
    fn paste(&self, primary: bool) {
        if let Some(text) = clipboard().text(primary) {
            self.compose("", None);
            self.insert_all(&text);
        }
    }

    /// Selects the whole words, or the paragraphs, it already touches.
    fn grow(&self, part: impl Fn(&str, usize) -> Range<usize>) {
        let (text, anchor, cursor) = self.with(|f| (f.text.clone(), f.anchor, f.cursor));
        let (a, c) = (part(&text, anchor), part(&text, cursor));
        let (a, c) = if anchor <= cursor { (a.start, c.end) } else { (a.end, c.start) };
        self.with(|f| f.anchor = a);
        self.go(c, false, false, true);
    }
    fn grow_for(&self, clicks: u8) {
        match clicks {
            1 => self.grow(word_at),
            2 => self.grow(|t, at| previous_break(t, at)..next_break(t, at)),
            _ => {}
        }
    }

    fn ask_focus(&self) {
        if self.with(|f| f.focused) {
            self.write(true);
        } else {
            self.w.set_focus(self.i, true, Reason::Click);
        }
    }

    fn compose(&self, text: &str, part: Option<(usize, usize)>) {
        self.with(|f| {
            f.composed = text.into();
            f.composed_part = part.filter(|p| p.0 <= p.1 && text.is_char_boundary(p.0) && text.is_char_boundary(p.1));
        });
        self.repaint();
    }
}

pub fn mouse(w: &Rc<Window>, i: &Item, e: &Event) -> Answer {
    let h = Here { w, i };
    match e.kind {
        Kind::Press if e.button == LEFT => {
            let (at, above) = h.byte_at(e.at);
            h.with(|f| f.pressed = e.clicks % 3 + 1);
            if !crate::input::modifiers().shift {
                h.with(|f| f.anchor = at);
            }
            h.ask_focus();
            match e.clicks % 3 {
                0 => h.go(at, above, false, true),
                n => h.grow_for(n),
            }
            return Answer::Kept;
        }
        Kind::Press if e.button == MIDDLE => {
            h.ask_focus();
            return Answer::Kept;
        }
        Kind::Release if e.button == LEFT => {
            h.with(|f| f.pressed = 0);
            h.copy(true);
        }
        Kind::Release if e.button == MIDDLE => {
            if !h.flag(prop::READ_ONLY) {
                let (at, above) = h.byte_at(e.at);
                h.with(|f| f.anchor = at);
                h.go(at, above, false, true);
                h.paste(true);
            }
        }
        Kind::Leave => h.with(|f| f.pressed = 0),
        Kind::Move => {
            let pressed = h.with(|f| f.pressed);
            if pressed > 0 {
                let (at, above) = h.byte_at(e.at);
                h.go(at, above, false, pressed == 1);
                h.grow_for(pressed - 1);
                return Answer::Kept;
            }
        }
        _ => return Answer::Pass,
    }
    Answer::Took
}

/// A key was pressed. Whether it was for this text.
pub fn key(w: &Rc<Window>, i: &Item, k: &Key) -> bool {
    let h = Here { w, i };
    if !h.flag(prop::ENABLED) {
        return false;
    }
    if h.call(prop::KEY_TYPED, &[k.value()]).num() as u32 == 1 {
        return true;
    }
    let fixed = h.flag(prop::READ_ONLY);
    match order(k) {
        Some(Order::Go(way)) => {
            h.walk(way, k.modifiers.shift, true);
            return true;
        }
        Some(Order::Delete(_)) if fixed => return false,
        Some(Order::Delete(way)) => {
            if h.with(|f| f.selected().is_empty()) {
                h.walk(way, true, false);
            }
            h.delete_selected(true);
            return true;
        }
        None => {}
    }
    if k.first == key::RETURN && !fixed && h.flag(prop::SINGLE_LINE) {
        h.call(prop::ACCEPTED, &[]);
        return true;
    }
    let writes = |c: char| !('\u{f700}'..='\u{f7ff}').contains(&c) && (!c.is_control() || c == '\n');
    if k.text.is_empty() || !k.text.chars().all(writes) {
        return false;
    }
    if k.modifiers.control {
        // Lower case, so that Caps Lock does not matter.
        match (&*k.text.to_lowercase(), k.modifiers.shift) {
            ("a", false) => h.select_all(),
            ("c", false) => h.copy(false),
            ("v", false) if !fixed => h.paste(false),
            ("x", false) if !fixed => {
                h.copy(false);
                h.delete_selected(true);
            }
            ("z", false) if !fixed => h.undo(false),
            ("y", false) if !fixed && cfg!(windows) => h.undo(true),
            ("z", true) if !fixed && !cfg!(windows) => h.undo(true),
            _ => return false,
        }
        return true;
    }
    if fixed {
        return false;
    }
    h.insert(&k.text);
    h.show_caret();
    h.call(prop::EDITED, &[]);
    true
}

impl Here<'_> {
    fn select_all(&self) {
        self.walk(Way::Start, false, false);
        self.walk(Way::End, true, true);
    }
}

/// It takes the focus, or lets it go.
pub fn focus(w: &Rc<Window>, i: &Item, on: bool, reason: Reason) -> bool {
    let h = Here { w, i };
    if on && !h.flag(prop::ENABLED) {
        return false;
    }
    h.with(|f| f.focused = on);
    i.tree.set(i.node, prop::HAS_KEYS, Value::Bool(on));
    h.repaint();
    if on {
        h.show_caret();
        h.write(true);
        if reason == Reason::Tab && !h.flag(prop::READ_ONLY) {
            h.select_all();
        }
        return true;
    }
    w.hide_caret();
    w.stop_writing();
    h.with(|f| {
        if !matches!(reason, Reason::Window | Reason::Popup) {
            f.anchor = f.cursor;
        }
        f.composed.clear();
    });
    true
}

/// The place where it is written may have moved.
pub fn tell_place(w: &Rc<Window>, i: &Item) {
    Here { w, i }.write(false);
}

pub fn compose(w: &Rc<Window>, i: &Item, text: &str, part: Option<(usize, usize)>) {
    let h = Here { w, i };
    if h.flag(prop::ENABLED) && !h.flag(prop::READ_ONLY) {
        h.compose(text, part);
    }
}

pub fn commit(w: &Rc<Window>, i: &Item, text: &str) {
    let h = Here { w, i };
    if h.flag(prop::ENABLED) && !h.flag(prop::READ_ONLY) {
        h.compose("", None);
        h.insert_all(text);
    }
}

pub fn select(w: &Rc<Window>, i: &Item, from: i32, to: i32) {
    let h = Here { w, i };
    let safe = |f: &Field, at: i32| f.text.ceil_char_boundary((at.max(0) as usize).min(f.text.len()));
    let to = h.with(|f| {
        f.anchor = safe(f, from);
        safe(f, to)
    });
    h.go(to, false, false, true);
    h.show_caret();
}
pub fn select_all(w: &Rc<Window>, i: &Item) {
    Here { w, i }.select_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let t = "uno dos,  tres";
        assert_eq!(next_word(t, 1), 3);
        assert_eq!(next_word(t, 4), 7);
        assert_eq!(next_word(t, 8), 14);
        assert_eq!(previous_word(t, 13), 10);
        assert_eq!(previous_word(t, 9), 4);
        assert_eq!(word_at(t, 5), 4..7);
        assert_eq!(word_at(t, 9), 4..14);
    }

    #[test]
    fn paragraphs() {
        let t = "ab\ncd";
        assert_eq!((previous_break(t, 4), next_break(t, 1)), (3, 2));
        assert_eq!((previous_break(t, 2), next_break(t, 4)), (0, 5));
    }

    /// What is written one letter at a time is undone at once.
    #[test]
    fn letters_are_undone_together() {
        let mut f = Field::default();
        let c = |at, text: &str, written| Change { at, text: text.into(), cursor: at, anchor: at, written };
        f.remember(c(0, "a", true));
        f.remember(c(1, "b", true));
        f.remember(c(1, "b", false));
        f.remember(c(0, "a", false));
        assert_eq!(f.undo.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["ab", "ab"]);
    }
}
