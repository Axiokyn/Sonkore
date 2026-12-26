//! Elements whose content moves: with the wheel, a touchpad or a finger, and
//! by itself after that.
//!
//! Everything that moves by itself does it in the same way: at each moment its
//! speed is a fixed part of what it has left to go. It leaves at once, slows
//! down all the way, and what is added on the way joins without a jump.

use crate::defs::item::mover as key;
use crate::graph::{self, Node};
use crate::input::Item;
use crate::items::State;
use crate::tree::Tree;
use crate::value::Value;
use crate::window::Window;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const MS: u64 = 1_000_000;

/// In how many milliseconds it does two thirds of what it has left, for a
/// wheel, for something thrown, and to take something into view.
const WHEEL: f32 = 55.0;
const THROWN: f32 = 325.0;
const SHOWN: f32 = 60.0;
/// With less than this left, in units, it has arrived.
const THERE: f32 = 0.5;

/// The speed of a hand is the one of its last movements.
const HAND: u64 = 100 * MS;
/// If it was still this long before letting go, it throws nothing.
const STOPPED: u64 = 50 * MS;
/// Slower than this, in units a second, neither.
const SLOW: f32 = 50.0;

/// What moves by itself. It adds to whatever the place is, so that the place
/// can be corrected on the way.
#[derive(Debug)]
pub struct Glide {
    /// How far it goes in all, and in what time (see the constants).
    whole: f32,
    pace: f32,
    since: u64,
    gone: f32,
    /// How much is seen, and the size of the content.
    seen: f32,
    content: Option<Node>,
    over: bool,
}

impl Glide {
    fn left(&self, now: u64) -> f32 {
        if self.over {
            return 0.0;
        }
        self.whole * (-(now.saturating_sub(self.since) as f32 / MS as f32) / self.pace).exp()
    }

    /// The next place, given the one it is in, and whether that is the last.
    pub fn step(&mut self, place: f32, now: u64) -> (f32, bool) {
        if self.over {
            return (place, true);
        }
        let left = self.left(now);
        self.over = left.abs() < THERE;
        let gone = if self.over { self.whole } else { self.whole - left };
        let next = place + gone - std::mem::replace(&mut self.gone, gone);
        // There is nothing to see past the ends.
        let last = (self.seen - self.content.map_or(0.0, |n| graph::num(n) as f32)).min(0.0);
        let end = if self.whole > 0.0 { 0.0 } else { last };
        if (next - end) * self.whole >= 0.0 {
            self.over = true;
            return (end, true);
        }
        (next, self.over)
    }
}

/// What an element whose content moves remembers.
#[derive(Default)]
pub struct Mover {
    glides: [Option<Rc<RefCell<Glide>>>; 2],
    /// What a hand did last: when, and how far.
    trail: VecDeque<(u64, [f32; 2])>,
}

impl Mover {
    fn note(&mut self, by: [f32; 2]) {
        let now = graph::now();
        while self.trail.front().is_some_and(|t| now - t.0 > HAND) {
            self.trail.pop_front();
        }
        self.trail.push_back((now, by));
    }

    /// Units a second.
    fn speed(&self) -> [f32; 2] {
        let (Some(first), Some(last)) = (self.trail.front(), self.trail.back()) else { return [0.0; 2] };
        let time = (last.0 - first.0) as f32 / (1000 * MS) as f32;
        if graph::now() - last.0 > STOPPED || time <= 0.0 {
            return [0.0; 2];
        }
        // The first one was done before the time that is counted.
        let sum = |i: usize| self.trail.iter().skip(1).map(|t| t.1[i]).sum::<f32>();
        [sum(0) / time, sum(1) / time]
    }
}

const PLACE: [u32; 2] = [key::X, key::Y];
const CONTENT: [u32; 2] = [key::WIDTH, key::HEIGHT];

/// An element whose content moves, and how much of it is seen.
pub struct Pane<'a> {
    t: &'a Rc<Tree>,
    node: u32,
    seen: [f32; 2],
}

impl<'a> Pane<'a> {
    pub fn new(i: &'a Item) -> Self {
        Self::of(&i.tree, i.node)
    }
    fn of(t: &'a Rc<Tree>, node: u32) -> Self {
        let [_, _, w, h] = t.geometry(node);
        Self { t, node, seen: [w, h] }
    }

    fn content(&self, i: usize) -> f32 {
        self.t.num(self.node, CONTENT[i])
    }
    fn place(&self) -> [f32; 2] {
        PLACE.map(|k| self.t.num(self.node, k))
    }
    /// The closest place without anything empty.
    fn inside(&self, i: usize, place: f32) -> f32 {
        place.max(self.seen[i] - self.content(i)).min(0.0)
    }
    fn set(&self, i: usize, place: f32) {
        self.t.set(self.node, PLACE[i], Value::Num(place as f64));
    }

    fn with<R>(&self, f: impl FnOnce(&mut Mover) -> R) -> R {
        let mut s = self.t.states[self.node as usize].borrow_mut();
        if !matches!(&*s, State::Mover(_)) {
            *s = State::Mover(Box::default());
        }
        let State::Mover(m) = &mut *s else { unreachable!() };
        f(m)
    }

    /// Whether there is more than what is seen, in the way of `by`.
    pub fn moves(&self, by: [f32; 2]) -> bool {
        (0..2).any(|i| by[i] != 0.0 && self.content(i) > self.seen[i])
    }

    /// A hand takes it: it stops where it is.
    pub fn hold(&self) {
        // Its place, before it stops being worked out.
        self.place();
        PLACE.iter().filter_map(|k| self.t.prop(self.node, *k)).for_each(graph::stop);
        self.with(|m| *m = Mover::default());
        self.with(|m| m.note([0.0; 2]));
    }

    /// Moves it at once, with a hand.
    pub fn push(&self, by: [f32; 2]) {
        let at = self.place();
        self.with(|m| {
            m.glides = [None, None];
            m.note(by);
        });
        for i in (0..2).filter(|i| by[*i] != 0.0) {
            self.set(i, self.inside(i, at[i] + by[i]));
        }
    }

    fn start(&self, i: usize, whole: f32, pace: f32) {
        let Some(n) = self.t.prop(self.node, PLACE[i]) else { return };
        let content = self.t.prop(self.node, CONTENT[i]);
        let g = Glide { whole, pace, since: graph::now(), gone: 0.0, seen: self.seen[i], content, over: false };
        let g = Rc::new(RefCell::new(g));
        graph::glide(n, g.clone());
        self.with(|m| m.glides[i] = Some(g));
    }

    /// A wheel moves it, little by little. What is left of the turn before is
    /// done too, unless this one is the other way.
    pub fn glide(&self, w: &Window, by: [f32; 2]) {
        if w.reduced_motion() {
            return self.push(by);
        }
        for i in (0..2).filter(|i| by[*i] != 0.0) {
            let left = self.with(|m| m.glides[i].take()).map_or(0.0, |g| g.borrow().left(graph::now()));
            self.place();
            self.start(i, if left * by[i] > 0.0 { by[i] + left } else { by[i] }, WHEEL);
        }
    }

    /// The hand lets it go: it goes on alone.
    pub fn let_go(&self, w: &Window) {
        let speed = self.with(|m| {
            let speed = m.speed();
            m.trail.clear();
            speed
        });
        for i in (0..2).filter(|i| speed[*i].abs() > SLOW && !w.reduced_motion()) {
            // At that speed, slowing down as it does, it gets this far.
            self.start(i, speed[i] * THROWN / 1000.0, THROWN);
        }
    }

    /// Moves it so that an area of the content is seen, or as much as fits.
    /// Gives where the content will be.
    fn show(&self, w: &Window, area: [f32; 4], smooth: bool) -> [f32; 2] {
        let at = self.place();
        let mut to = at;
        for i in 0..2 {
            to[i] = self.inside(i, showing(area[i], area[i + 2], self.seen[i], at[i]));
            if to[i] == at[i] {
                continue;
            }
            self.with(|m| m.glides[i] = None);
            if smooth && !w.reduced_motion() {
                self.start(i, to[i] - at[i], SHOWN);
            } else {
                self.set(i, to[i]);
            }
        }
        to
    }
}

/// The place closest to `at` where all between `from` and `to` is seen; if it
/// does not fit, where nothing else is.
fn showing(from: f32, to: f32, seen: f32, at: f32) -> f32 {
    let (first, last) = (-from, seen - to);
    at.clamp(first.min(last), first.max(last))
}

/// Nothing is seen past the end of the content.
pub fn keep_inside(t: &Rc<Tree>, node: u32) {
    use graph::flag::{ANIMATED, BOUND, MOVING};
    let p = Pane::of(t, node);
    let at = p.place();
    for i in 0..2 {
        let (place, n) = (p.inside(i, at[i]), t.prop(node, PLACE[i]));
        if place != at[i] && n.is_some_and(|n| !graph::has(n, BOUND | ANIMATED | MOVING)) {
            p.set(i, place);
        }
    }
}

/// Moves whatever is around an element until an area of the space it is in
/// (x, y, width, height) is seen.
pub fn into_view(w: &Window, item: &Item, [x, y, width, height]: [f32; 4], smooth: bool) {
    let mut area = [x, y, x + width, y + height];
    let by = |a: [f32; 4], [x, y]: [f32; 2]| [a[0] + x, a[1] + y, a[2] + x, a[3] + y];
    let mut current = item.up();
    while let Some(i) = current {
        if i.class() == crate::defs::item::MOVER {
            let p = Pane::new(&i);
            let content = by(area, p.place().map(|v| -v));
            // From here on, as it will be.
            area = by(content, p.show(w, content, smooth));
        }
        let [x, y, ..] = i.frame();
        area = by(area, [x, y]);
        current = i.up();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glide(whole: f32, pace: f32) -> Glide {
        Glide { whole, pace, since: 0, gone: 0.0, seen: 1e6, content: None, over: false }
    }

    #[test]
    fn it_slows_down_and_arrives() {
        for (whole, pace) in [(60.0, WHEEL), (-900.0, THROWN), (7.0, SHOWN)] {
            // Far from both ends.
            let mut g = Glide { seen: -1e4, ..glide(whole, pace) };
            let (mut at, mut last, mut frames) = (-5e3, f32::MAX, 0);
            loop {
                frames += 1;
                let (next, over) = g.step(at, frames * 16 * MS);
                let step = (next - at) * whole.signum();
                assert!(step > 0.0 && (step < last + 1e-2 || over), "{step} after {last}");
                (at, last) = (next, step);
                if over {
                    break;
                }
            }
            assert!((at + 5e3 - whole).abs() < 0.1, "{at}");
            // As long as it takes to have half a unit left.
            assert!(frames < 1 + (pace * (whole.abs() / THERE).ln() / 16.0) as u64 + 1);
        }
    }

    #[test]
    fn it_ends_where_the_content_does() {
        let mut g = glide(100.0, WHEEL);
        assert_eq!(g.step(-10.0, 30 * MS), (0.0, true));
        let mut g = glide(-100.0, WHEEL);
        assert_eq!(g.step(-3.0, 30 * MS), (0.0, true));
        assert_eq!(g.left(40 * MS), 0.0);
    }

    #[test]
    fn a_hand_throws_as_fast_as_it_went() {
        graph::advance(5000 * MS);
        let mut m = Mover::default();
        for by in [40.0, -10.0, -10.0, -10.0] {
            graph::advance(graph::now() + 10 * MS);
            m.note([0.0, by]);
        }
        assert_eq!(m.speed(), [0.0, -1000.0]);
        graph::advance(graph::now() + 60 * MS);
        assert_eq!(m.speed(), [0.0; 2]);
    }

    #[test]
    fn the_least_that_has_to_move() {
        // Already seen, below, above, and bigger than what is seen.
        assert_eq!(showing(10.0, 20.0, 100.0, 0.0), 0.0);
        assert_eq!(showing(110.0, 130.0, 100.0, 0.0), -30.0);
        assert_eq!(showing(110.0, 130.0, 100.0, -200.0), -110.0);
        assert_eq!(showing(0.0, 300.0, 100.0, -100.0), -100.0);
        assert_eq!(showing(0.0, 300.0, 100.0, -250.0), -200.0);
    }
}
