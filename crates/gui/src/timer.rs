//! Things to do later.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Times {
    Once,
    Forever,
}

type Work = Rc<RefCell<Box<dyn FnMut()>>>;

struct Entry {
    id: u64,
    interval: Duration,
    mode: Times,
    running: bool,
    work: Option<Work>,
}

#[derive(Default)]
struct Timers {
    all: Vec<Entry>,
    /// When each running one ends, sooner first.
    queue: Vec<(Instant, u64)>,
    last: u64,
    running: bool,
}

thread_local!(static TIMERS: RefCell<Timers> = RefCell::default());

impl Timers {
    fn entry(&mut self, id: u64) -> Option<&mut Entry> {
        let i = self.all.binary_search_by_key(&id, |e| e.id).ok()?;
        Some(&mut self.all[i])
    }

    fn stop(&mut self, id: u64) {
        self.queue.retain(|q| q.1 != id);
        if let Some(e) = self.entry(id) {
            e.running = false;
        }
    }

    fn run(&mut self, id: u64) {
        self.stop(id);
        let Some(e) = self.entry(id) else { return };
        e.running = true;
        let at = now() + e.interval;
        let i = self.queue.partition_point(|q| q.0 < at);
        self.queue.insert(i, (at, id));
    }

    fn add(&mut self, mode: Times, interval: Duration, work: Box<dyn FnMut()>) -> u64 {
        self.last += 1;
        let id = self.last;
        let work = Some(Rc::new(RefCell::new(work)));
        self.all.push(Entry { id, interval, mode, running: false, work });
        self.run(id);
        id
    }

    fn remove(&mut self, id: u64) -> Option<Entry> {
        self.stop(id);
        let i = self.all.binary_search_by_key(&id, |e| e.id).ok()?;
        Some(self.all.remove(i))
    }
}

fn with<R>(f: impl FnOnce(&mut Timers) -> R) -> R {
    TIMERS.with(|t| f(&mut t.borrow_mut()))
}

thread_local! {
    static START: Instant = Instant::now();
    /// Who tells the time, if it is not the system: the app's own pictures.
    static TELLS: RefCell<Option<Rc<dyn Fn() -> Duration>>> = const { RefCell::new(None) };
}

/// Now, as timers and animations see it.
pub fn now() -> Instant {
    let start = START.with(|s| *s);
    match TELLS.with(|t| t.borrow().clone()) {
        Some(tell) => start + tell(),
        None => Instant::now(),
    }
}

/// Nanoseconds since the start.
pub fn clock() -> u64 {
    now().duration_since(START.with(|s| *s)).as_nanos() as u64
}

/// From now on the time since the start is what this says.
pub fn ask_the_time(tell: impl Fn() -> Duration + 'static) {
    TELLS.with(|t| *t.borrow_mut() = Some(Rc::new(tell)));
}

/// From now on time only passes when this is called.
pub fn set_clock(since_start: Duration) {
    ask_the_time(move || since_start);
}

/// Calls something after a while, once or every so often. Dropping it stops it.
#[derive(Default)]
pub struct Timer(Cell<u64>);

impl Timer {
    pub fn start(&self, mode: Times, interval: Duration, work: impl FnMut() + 'static) {
        let old = with(|t| t.remove(self.0.get()));
        self.0.set(with(|t| t.add(mode, interval, Box::new(work))));
        drop(old);
    }

    pub fn once(interval: Duration, work: impl FnOnce() + 'static) {
        let mut work = Some(work);
        let id = Rc::new(Cell::new(0));
        let me = id.clone();
        let once = move || {
            if let Some(w) = work.take() {
                w();
            }
            drop(with(|t| t.remove(me.get())));
        };
        id.set(with(|t| t.add(Times::Once, interval, Box::new(once))));
    }

    pub fn stop(&self) {
        with(|t| t.stop(self.0.get()));
    }

    /// Counts again from the beginning.
    pub fn restart(&self) {
        with(|t| t.run(self.0.get()));
    }

    pub fn running(&self) -> bool {
        with(|t| t.entry(self.0.get()).is_some_and(|e| e.running))
    }

    pub fn interval(&self) -> Duration {
        with(|t| t.entry(self.0.get()).map_or(Duration::ZERO, |e| e.interval))
    }

    pub fn set_interval(&self, interval: Duration) {
        with(|t| {
            let id = self.0.get();
            let Some(e) = t.entry(id) else { return };
            e.interval = interval;
            if e.running {
                t.run(id);
            }
        });
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let id = self.0.get();
        if id != 0 {
            // The thread may be ending.
            drop(TIMERS.try_with(|t| t.borrow_mut().remove(id)));
        }
    }
}

/// When the next one ends.
pub fn next() -> Option<Instant> {
    with(|t| t.queue.first().map(|q| q.0))
}

/// Calls those whose time has come.
pub fn run_expired() -> bool {
    let due: Vec<u64> = with(|t| {
        let now = now();
        if t.running || t.queue.first().is_none_or(|q| q.0 > now) {
            return Vec::new();
        }
        t.running = true;
        let n = t.queue.partition_point(|q| q.0 <= now);
        let due: Vec<u64> = t.queue.drain(..n).map(|q| q.1).collect();
        for id in &due {
            let Some(e) = t.entry(*id) else { continue };
            e.running = false;
            if e.mode == Times::Forever {
                t.run(*id);
            }
        }
        due
    });
    if due.is_empty() {
        return false;
    }
    struct End;
    impl Drop for End {
        fn drop(&mut self) {
            with(|t| t.running = false);
        }
    }
    let _end = End;
    for id in due {
        // Stopped or gone because of the one before: a stopped one still runs, as it was due.
        let work = with(|t| t.entry(id).and_then(|e| e.work.clone()));
        if let Some(w) = work {
            if let Ok(mut w) = w.try_borrow_mut() {
                w();
            }
        }
    }
    true
}
