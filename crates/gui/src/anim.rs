//! Values that go somewhere little by little.

use crate::graph::{self, Node};
use crate::scroll::Glide;
use crate::value::Value;
use std::cell::RefCell;
use std::rc::Rc;

/// How a value goes to another one, as the design says it.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Motion {
    curve: Curve,
    /// In nanoseconds; 0: it is there at once.
    time: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Curve {
    Even,
    /// Fast first, and slower as it arrives.
    Slowing,
}

impl Motion {
    /// The fields are the ones of `defs::MOTION`.
    fn read(v: &Value) -> Self {
        Self {
            curve: if v.field(0).num() as u32 == 0 { Curve::Even } else { Curve::Slowing },
            time: (v.field(1).num().max(0.0) * 1e6) as u64,
        }
    }

    /// How much of the way it has done after a time; `None` when it is all.
    fn done(&self, after: u64) -> Option<f32> {
        if after >= self.time {
            return None;
        }
        let t = (after as f64 / self.time as f64) as f32;
        Some(match self.curve {
            Curve::Even => t,
            Curve::Slowing => 1.0 - (1.0 - t) * (1.0 - t),
        })
    }
}

/// A trip from one value to another.
struct Trip {
    from: Value,
    to: Value,
    since: u64,
    motion: Motion,
}

impl Trip {
    /// Where it is now, and whether it has arrived.
    fn now(&self) -> (Value, bool) {
        match self.motion.done(graph::tick().saturating_sub(self.since)) {
            Some(part) => (self.from.between(&self.to, part), false),
            None => (self.to.clone(), true),
        }
    }
}

enum Way {
    /// It goes to a value, once.
    Trip(Trip),
    /// It goes wherever a binding says, each time that changes. `code`, run
    /// in the instance `inst`, says how.
    Follow { code: u32, inst: u32, trip: Option<Trip>, changed: Option<u64> },
    /// It adds to whatever the value is.
    Glide(Rc<RefCell<Glide>>),
}

pub struct Anim {
    /// The node with the binding it follows, if it does.
    pub source: Node,
    way: Way,
}

impl Anim {
    /// Follows the binding in `source`; `code` says how.
    pub fn follow(source: Node, code: u32, inst: u32) -> Self {
        Self { source, way: Way::Follow { code, inst, trip: None, changed: None } }
    }

    /// From one value to another, once.
    pub fn towards(from: Value, to: Value, motion: &Value, now: u64) -> Self {
        let trip = Trip { from, to, since: now, motion: Motion::read(motion) };
        Self { source: graph::NONE, way: Way::Trip(trip) }
    }

    pub fn glide(how: Rc<RefCell<Glide>>) -> Self {
        Self { source: graph::NONE, way: Way::Glide(how) }
    }
    pub fn is_glide(&self) -> bool {
        matches!(self.way, Way::Glide(_))
    }

    /// What it follows has changed; the first time counts.
    pub fn restart(&mut self, now: u64) {
        if let Way::Follow { changed, .. } = &mut self.way {
            changed.get_or_insert(now);
        }
    }

    /// The value now, given the one it had, and whether it has arrived.
    pub fn step(&mut self, me: Node, value: Value) -> (Value, bool) {
        let (value, there) = match &mut self.way {
            Way::Trip(t) => t.now(),
            Way::Glide(g) => {
                let (v, there) = g.borrow_mut().step(value.f32(), graph::tick());
                (Value::Num(v as f64), there)
            }
            Way::Follow { code, inst, trip, changed } => {
                // It depends on it, whatever it is doing.
                let to = graph::get(self.source);
                if let Some(since) = changed.take() {
                    // Already on its way there: it goes on.
                    if trip.as_ref().is_none_or(|t| t.to != to) {
                        let how = graph::owner(me).map(|t| t.run(*inst, *code, &[]));
                        let motion = Motion::read(&how.unwrap_or_default());
                        *trip = Some(Trip { from: value, to: to.clone(), since, motion });
                    }
                }
                match trip {
                    Some(t) => {
                        let now = t.now();
                        if now.1 {
                            *trip = None;
                        }
                        now
                    }
                    None => (to, true),
                }
            }
        };
        if !there {
            graph::keep_moving();
        }
        (value, there)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_takes_its_time() {
        for curve in [Curve::Even, Curve::Slowing] {
            let m = Motion { curve, time: 200 };
            let way: Vec<f32> = (0..200).step_by(10).map(|t| m.done(t).unwrap()).collect();
            assert_eq!(way[0], 0.0);
            assert!(way.windows(2).all(|w| w[0] < w[1]) && way[19] < 1.0);
            assert_eq!(way[10] > 0.6, curve == Curve::Slowing);
            assert_eq!(m.done(200), None);
        }
        assert_eq!(Motion { curve: Curve::Even, time: 0 }.done(0), None);
    }
}
