//! The properties of the interface: their values, what each one was worked
//! out from, and the animations between one value and the next.
//!
//! A property is a node. Reading one while another is being worked out makes
//! the second depend on the first; changing a node marks what depends on it,
//! and nothing is worked out again until someone reads it.

use crate::anim::Anim;
use crate::scroll::Glide;
use crate::tree::Tree;
use crate::value::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

pub type Node = u32;
pub const NONE: Node = u32::MAX;
/// The time of the animations; it changes once a frame.
pub const TICK: Node = 0;
/// The language of the texts.
pub const LANGUAGE: Node = 1;

pub mod flag {
    pub const DIRTY: u32 = 1;
    /// It has code that gives its value.
    pub const BOUND: u32 = 2;
    pub const CONST: u32 = 4;
    /// Its changes are animated: `aux` is the animation.
    pub const ANIMATED: u32 = 8;
    /// On its way to a value someone set: `aux` is the animation.
    pub const MOVING: u32 = 16;
    /// It is another node: `aux`.
    pub const LINK: u32 = 32;
    pub const BUSY: u32 = 64;
    /// Not properties: what has to happen when something changes.
    pub const CHANGE: u32 = 128;
    pub const PAINT: u32 = 256;
    pub const REP: u32 = 512;
    pub const EFFECT: u32 = CHANGE | PAINT | REP;
}
use flag::*;

/// What a node starts with.
#[derive(Default)]
pub struct Start {
    pub value: Value,
    pub flags: u32,
    pub code: u32,
    pub inst: u32,
}

struct Cell {
    value: Value,
    /// Nodes that read this one, and their epoch when they did.
    readers: Vec<(Node, u32)>,
    flags: u32,
    /// Changes each time it is worked out: older notes in `readers` are void.
    epoch: u32,
    owner: u32,
    inst: u32,
    code: u32,
    aux: u32,
}

#[derive(Default)]
struct Graph {
    cells: Vec<Cell>,
    /// Blocks of nodes of trees that are gone, by size.
    free: HashMap<u32, Vec<Node>>,
    owners: Vec<Weak<Tree>>,
    free_owners: Vec<u32>,
    anims: Vec<Option<Box<Anim>>>,
    free_anims: Vec<u32>,
    /// The node being worked out, or NONE.
    current: Node,
    epoch: u32,
    changes: Vec<(Node, u32)>,
    paints: Vec<(Node, u32)>,
    reps: Vec<(Node, u32)>,
    time: u64,
    moving: bool,
    stack: Vec<Node>,
}

thread_local! {
    static GRAPH: RefCell<Graph> = RefCell::new({
        let mut g = Graph { current: NONE, ..Default::default() };
        let first = g.block(2, NONE);
        debug_assert_eq!(first, TICK);
        g
    });
}

fn with<R>(f: impl FnOnce(&mut Graph) -> R) -> R {
    GRAPH.with(|g| f(&mut g.borrow_mut()))
}

/// The same for what is dropped: the thread may be ending.
fn leaving<R: Default>(f: impl FnOnce(&mut Graph) -> R) -> R {
    GRAPH.try_with(|g| f(&mut g.borrow_mut())).unwrap_or_default()
}

impl Graph {
    fn block(&mut self, n: u32, owner: u32) -> Node {
        if let Some(at) = self.free.get_mut(&n).and_then(|f| f.pop()) {
            for c in &mut self.cells[at as usize..(at + n) as usize] {
                c.owner = owner;
            }
            return at;
        }
        let at = self.cells.len() as u32;
        self.cells.extend((0..n).map(|_| Cell {
            value: Value::Void,
            readers: Vec::new(),
            flags: 0,
            epoch: 0,
            owner,
            inst: 0,
            code: NONE,
            aux: NONE,
        }));
        at
    }

    fn cell(&mut self, n: Node) -> &mut Cell {
        &mut self.cells[n as usize]
    }

    fn resolve(&self, n: Node) -> Node {
        let c = &self.cells[n as usize];
        if c.flags & LINK != 0 { c.aux } else { n }
    }

    /// The node being worked out depends on `n`.
    fn track(&mut self, n: Node) {
        if self.current == NONE {
            return;
        }
        let me = (self.current, self.epoch);
        let c = &self.cells[n as usize];
        if c.flags & CONST != 0 || c.readers.last() == Some(&me) {
            return;
        }
        if c.readers.len() == c.readers.capacity() && c.readers.len() >= 8 {
            let mut r = std::mem::take(&mut self.cells[n as usize].readers);
            r.sort_unstable();
            r.dedup();
            r.retain(|(n, e)| self.cells[*n as usize].epoch == *e);
            self.cells[n as usize].readers = r;
        }
        self.cells[n as usize].readers.push(me);
    }

    /// Everything that read `n` has to be worked out again.
    fn mark(&mut self, n: Node) {
        let mut stack = std::mem::take(&mut self.stack);
        stack.push(n);
        let before = self.changes.len();
        while let Some(n) = stack.pop() {
            let mut readers = std::mem::take(&mut self.cells[n as usize].readers);
            // Backwards: the first to read is the first in the queues.
            let from = stack.len();
            for (r, epoch) in readers.drain(..) {
                let c = &self.cells[r as usize];
                if c.epoch != epoch {
                    continue;
                }
                if c.flags & ANIMATED != 0 {
                    // Before looking at whether it was marked: while it moves
                    // the clock marks it too.
                    let aux = c.aux as usize;
                    let source = self.anims[aux].as_ref().map_or(NONE, |a| a.source);
                    if self.cells[source as usize].flags & DIRTY != 0 {
                        let time = self.time;
                        self.anims[aux].as_mut().unwrap().restart(time);
                    }
                }
                let c = &mut self.cells[r as usize];
                if c.flags & CHANGE != 0 {
                    // One that was waiting goes to the front.
                    c.flags |= DIRTY;
                    self.changes.push((r, epoch));
                    continue;
                }
                if c.flags & DIRTY != 0 {
                    continue;
                }
                c.flags |= DIRTY;
                match c.flags & EFFECT {
                    0 => stack.push(r),
                    PAINT => self.paints.push((r, epoch)),
                    _ => self.reps.push((r, epoch)),
                }
            }
            stack[from..].reverse();
            self.cells[n as usize].readers = readers;
        }
        self.stack = stack;
        // What was marked last runs first.
        let new = self.changes.len() - before;
        self.changes.rotate_right(new);
    }

    fn glides(&self, n: Node) -> bool {
        let c = &self.cells[n as usize];
        // One that is not in its place is moving right now.
        c.flags & MOVING != 0 && self.anims[c.aux as usize].as_ref().is_none_or(|a| a.is_glide())
    }

    fn drop_anim(&mut self, n: Node) -> Option<Box<Anim>> {
        let c = self.cell(n);
        if c.flags & (ANIMATED | MOVING) == 0 {
            return None;
        }
        c.flags &= !(ANIMATED | MOVING);
        let aux = std::mem::replace(&mut c.aux, NONE);
        self.free_anims.push(aux);
        self.anims[aux as usize].take()
    }

    fn add_anim(&mut self, n: Node, a: Box<Anim>, flag: u32) {
        let i = self.free_anims.pop().unwrap_or_else(|| {
            self.anims.push(None);
            self.anims.len() as u32 - 1
        });
        self.anims[i as usize] = Some(a);
        let c = self.cell(n);
        c.aux = i;
        c.flags |= flag;
    }
}

/// A block of nodes for `owner`.
pub fn allocate(n: u32, owner: u32) -> Node {
    with(|g| g.block(n, owner))
}

/// Gives the block back. What it held is dropped by the caller, once the
/// graph can be used again.
#[must_use]
pub fn release(at: Node, n: u32) -> impl Drop {
    let held = leaving(|g| {
        let mut held = Vec::with_capacity(n as usize);
        for i in at..at + n {
            if let Some(a) = g.drop_anim(i) {
                held.push((Value::Void, Some(a)));
            }
            let c = g.cell(i);
            c.epoch = c.epoch.wrapping_add(1);
            c.flags = 0;
            c.owner = NONE;
            c.code = NONE;
            c.aux = NONE;
            c.readers = Vec::new();
            held.push((std::mem::take(&mut c.value), None));
        }
        g.free.entry(n).or_default().push(at);
        held
    });
    struct Held(#[allow(dead_code)] Vec<(Value, Option<Box<Anim>>)>);
    impl Drop for Held {
        fn drop(&mut self) {}
    }
    Held(held)
}

pub fn add_owner() -> u32 {
    with(|g| {
        g.free_owners.pop().unwrap_or_else(|| {
            g.owners.push(Weak::new());
            g.owners.len() as u32 - 1
        })
    })
}

pub fn set_owner(i: u32, t: Weak<Tree>) {
    let old = with(|g| std::mem::replace(&mut g.owners[i as usize], t));
    drop(old);
}

pub fn remove_owner(i: u32) {
    let old = leaving(|g| {
        g.free_owners.push(i);
        std::mem::take(&mut g.owners[i as usize])
    });
    drop(old);
}

pub fn owner(n: Node) -> Option<Rc<Tree>> {
    let w = with(|g| {
        let o = g.cells[n as usize].owner;
        (o != NONE).then(|| g.owners[o as usize].clone())
    });
    w?.upgrade()
}

pub fn start(at: Node, all: impl Iterator<Item = Start>) {
    with(|g| {
        for (c, s) in g.cells[at as usize..].iter_mut().zip(all) {
            debug_assert!(matches!(c.value, Value::Void) && c.flags == 0);
            c.value = s.value;
            c.flags = s.flags;
            c.code = s.code;
            c.inst = s.inst;
        }
    });
}

/// `n` is another property from now on.
pub fn link(n: Node, to: Node) {
    with(|g| {
        let to = g.resolve(to);
        let c = g.cell(n);
        c.flags = LINK;
        c.aux = to;
    });
}

/// The binding of `n` moves to `source`, and `n` follows it animated.
pub fn animate(n: Node, source: Node, code: u32, inst: u32) {
    with(|g| {
        let c = &g.cells[n as usize];
        let (flags, own, at) = (c.flags, c.code, c.inst);
        let value = c.value.clone();
        let s = g.cell(source);
        (s.flags, s.code, s.inst, s.value) = (flags & !ANIMATED, own, at, value);
        g.add_anim(n, Box::new(Anim::follow(source, code, inst)), ANIMATED);
    });
}

pub fn resolve(n: Node) -> Node {
    with(|g| g.resolve(n))
}

pub fn code(n: Node) -> (u32, u32) {
    with(|g| {
        let c = &g.cells[n as usize];
        (c.code, c.inst)
    })
}

pub fn has(n: Node, flags: u32) -> bool {
    with(|g| {
        let n = g.resolve(n);
        g.cells[n as usize].flags & flags != 0
    })
}

/// Reads a node through `f`, without copying its value.
pub fn read<R>(n: Node, f: impl FnOnce(&Value) -> R) -> R {
    let mut f = Some(f);
    let r = with(|g| {
        let n = g.resolve(n);
        g.track(n);
        let c = &g.cells[n as usize];
        // One that needs itself sees what it had.
        if c.flags & DIRTY == 0 || c.flags & BUSY != 0 { Ok((f.take().unwrap())(&c.value)) } else { Err(n) }
    });
    match r {
        Ok(r) => r,
        Err(n) => {
            evaluate(n);
            with(|g| (f.take().unwrap())(&g.cells[n as usize].value))
        }
    }
}

pub fn get(n: Node) -> Value {
    read(n, Value::clone)
}
pub fn num(n: Node) -> f64 {
    read(n, Value::num)
}
pub fn flag(n: Node) -> bool {
    read(n, Value::bool)
}

/// The value as it was last seen, without working it out or depending on it.
pub fn peek(n: Node) -> Value {
    with(|g| {
        let n = g.resolve(n);
        g.cells[n as usize].value.clone()
    })
}

/// Depends on a node without reading it.
pub fn depend(n: Node) {
    with(|g| {
        let n = g.resolve(n);
        g.track(n);
    });
}

fn evaluate(n: Node) {
    enum How {
        Nothing,
        Code(u32, u32),
        Anim(Box<Anim>, Value),
    }
    // The animation is taken out while it runs: its code may touch others.
    let (how, epoch) = with(|g| {
        let c = g.cell(n);
        c.flags = c.flags & !DIRTY | BUSY;
        c.epoch = c.epoch.wrapping_add(1);
        let epoch = c.epoch;
        let how = if c.flags & (ANIMATED | MOVING) != 0 {
            let (aux, value) = (c.aux as usize, c.value.clone());
            How::Anim(g.anims[aux].take().unwrap(), value)
        } else if c.flags & BOUND != 0 {
            How::Code(c.code, c.inst)
        } else {
            How::Nothing
        };
        (how, epoch)
    });
    let value = match how {
        How::Nothing => None,
        How::Code(code, inst) => owner(n).map(|t| tracking(n, epoch, || t.run(inst, code, &[]))),
        How::Anim(mut a, value) => {
            let (value, done) = tracking(n, epoch, || a.step(n, value));
            with(|g| {
                let c = g.cell(n);
                let aux = c.aux as usize;
                let one_shot = c.flags & MOVING != 0;
                g.anims[aux] = Some(a);
                if done && one_shot { g.drop_anim(n) } else { None }
            });
            Some(value)
        }
    };
    let old = with(|g| {
        let c = g.cell(n);
        c.flags &= !BUSY;
        value.map(|v| std::mem::replace(&mut c.value, v))
    });
    drop(old);
}

/// Whatever `f` reads, `n` depends on it.
fn tracking<R>(n: Node, epoch: u32, f: impl FnOnce() -> R) -> R {
    struct Back(Node, u32);
    impl Drop for Back {
        fn drop(&mut self) {
            with(|g| (g.current, g.epoch) = (self.0, self.1));
        }
    }
    let _back = with(|g| Back(std::mem::replace(&mut g.current, n), std::mem::replace(&mut g.epoch, epoch)));
    f()
}

/// Runs `f` as what `n` stands for: from here on it depends on what `f`
/// reads, and on nothing else.
pub fn observe<R>(n: Node, f: impl FnOnce() -> R) -> R {
    let epoch = with(|g| {
        let c = g.cell(n);
        c.flags &= !DIRTY;
        c.epoch = c.epoch.wrapping_add(1);
        c.epoch
    });
    tracking(n, epoch, f)
}

/// Adds what `f` reads to what `n` already depends on.
pub fn observe_more<R>(n: Node, f: impl FnOnce() -> R) -> R {
    let epoch = with(|g| g.cell(n).epoch);
    tracking(n, epoch, f)
}

/// Runs `f` without anybody depending on what it reads.
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    tracking(NONE, 0, f)
}

pub fn is_tracking() -> bool {
    with(|g| g.current != NONE)
}

/// Gives a property a value; the binding or animation it had is gone. One that
/// glides goes on from there.
pub fn set(n: Node, value: Value) {
    let old = with(|g| {
        let n = g.resolve(n);
        if g.glides(n) {
            let c = g.cell(n);
            if c.value == value {
                return (value, None);
            }
            let old = std::mem::replace(&mut c.value, value);
            g.mark(n);
            return (old, None);
        }
        let anim = g.drop_anim(n);
        let c = g.cell(n);
        c.flags &= !(BOUND | DIRTY);
        c.epoch = c.epoch.wrapping_add(1);
        let old = if c.value != value {
            let old = std::mem::replace(&mut c.value, value);
            g.mark(n);
            old
        } else {
            value
        };
        (old, anim)
    });
    drop(old);
}

/// The binding or the animation of a property is gone; its value stays.
pub fn stop(n: Node) {
    let old = with(|g| {
        let n = g.resolve(n);
        let anim = g.drop_anim(n);
        let c = g.cell(n);
        c.flags &= !(BOUND | DIRTY);
        c.epoch = c.epoch.wrapping_add(1);
        anim
    });
    drop(old);
}

/// Its value moves as `how` says from here on.
pub fn glide(n: Node, how: Rc<RefCell<Glide>>) {
    start_anim(resolve(n), Anim::glide(how));
}

/// Sets a value nobody has seen yet, without looking at whether it changes.
pub fn set_handler(n: Node, value: Value) {
    let old = with(|g| {
        let n = g.resolve(n);
        std::mem::replace(&mut g.cell(n).value, value)
    });
    drop(old);
}

/// Leaves a value in a node that is not a property.
pub fn set_quietly(n: Node, value: Value) {
    let old = with(|g| std::mem::replace(&mut g.cell(n).value, value));
    drop(old);
}

/// An effect has just been done: what it changed itself is not news.
pub fn settled(n: Node) {
    with(|g| g.cell(n).flags &= !DIRTY);
}

/// What there is behind a callback.
pub enum Callee {
    Nothing,
    /// It is running already.
    Busy,
    Handler(crate::value::Handler),
    Code(u32, u32),
}

pub fn begin_call(n: Node) -> (Callee, u32) {
    with(|g| {
        let n = g.resolve(n);
        let c = g.cell(n);
        if c.flags & BUSY != 0 {
            return (Callee::Busy, c.epoch);
        }
        c.flags |= BUSY;
        let callee = match &c.value {
            Value::Handler(h) => Callee::Handler(h.clone()),
            _ if c.flags & BOUND != 0 => Callee::Code(c.code, c.inst),
            _ => Callee::Nothing,
        };
        (callee, c.epoch)
    })
}

pub fn end_call(n: Node, epoch: u32) {
    with(|g| {
        let n = g.resolve(n);
        let c = g.cell(n);
        // The tree may be gone, and its nodes be others' by now.
        if c.epoch == epoch {
            c.flags &= !BUSY;
        }
    });
}

/// Goes to a value little by little.
pub fn set_animated(n: Node, value: Value, details: Value) {
    let n = resolve(n);
    let from = untracked(|| peek(n));
    start_anim(n, Anim::towards(from, value, &details, now()));
}

fn start_anim(n: Node, a: Anim) {
    let old = with(|g| {
        let old = g.drop_anim(n);
        g.add_anim(n, Box::new(a), MOVING);
        let c = g.cell(n);
        c.flags = c.flags & !BOUND | DIRTY;
        c.epoch = c.epoch.wrapping_add(1);
        g.mark(n);
        old
    });
    drop(old);
}

/// Everything that read `n` has to look again.
pub fn mark(n: Node) {
    with(|g| {
        let n = g.resolve(n);
        g.mark(n)
    });
}

/// Puts an effect in its queue, as if something it read had changed.
pub fn wake(n: Node) {
    with(|g| {
        let c = g.cell(n);
        if c.flags & DIRTY != 0 {
            return;
        }
        c.flags |= DIRTY;
        let entry = (n, c.epoch);
        match c.flags & EFFECT {
            CHANGE => g.changes.push(entry),
            PAINT => g.paints.push(entry),
            REP => g.reps.push(entry),
            _ => {}
        }
    });
}

fn valid(g: &Graph, (n, epoch): (Node, u32)) -> bool {
    let c = &g.cells[n as usize];
    c.epoch == epoch && c.flags & DIRTY != 0
}

/// What waits in a queue. Before doing each one, ask if it is [`due`].
pub fn take_changes() -> Vec<(Node, u32)> {
    with(|g| std::mem::take(&mut g.changes))
}
pub fn take_paints() -> Vec<(Node, u32)> {
    with(|g| std::mem::take(&mut g.paints))
}
pub fn take_reps() -> Vec<(Node, u32)> {
    with(|g| std::mem::take(&mut g.reps))
}

/// It still has something to do: it was not done, and it still exists.
pub fn due(entry: (Node, u32)) -> bool {
    with(|g| valid(g, entry) && (g.cells[entry.0 as usize].flags & CHANGE == 0 || !g.changes.contains(&entry)))
}

/// Something is waiting to be drawn or worked out.
pub fn pending() -> bool {
    with(|g| {
        let any = |q: &Vec<(Node, u32)>| q.iter().any(|x| valid(g, *x));
        any(&g.changes) || any(&g.paints) || any(&g.reps)
    })
}

/// The time of the animations, in nanoseconds; who asks depends on it.
pub fn tick() -> u64 {
    with(|g| {
        g.track(TICK);
        g.time
    })
}

pub fn now() -> u64 {
    with(|g| g.time)
}

/// Moves the clock of the animations.
pub fn advance(time: u64) {
    with(|g| {
        if time != g.time {
            g.time = time;
            g.moving = false;
            g.mark(TICK);
        }
    });
}

/// Some animation needs another frame.
pub fn is_moving() -> bool {
    with(|g| g.moving)
}

pub fn keep_moving() {
    with(|g| g.moving = true);
}

/// How many nodes exist and how many are free, to look for leaks.
pub fn count() -> (usize, usize) {
    with(|g| (g.cells.len(), g.free.iter().map(|(n, f)| *n as usize * f.len()).sum()))
}
