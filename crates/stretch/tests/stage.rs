//! The stage under any use: random settings, blocks and calls give
//! finite sound, and a settled one does not allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use sonkore_stretch::{Stage, StretchControl};

struct Counting;

thread_local! {
    static ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
static UNUSED: AtomicUsize = AtomicUsize::new(0);

fn count() {
    if ALLOCATIONS.try_with(|a| a.set(a.get() + 1)).is_err() {
        UNUSED.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: all is the system's; only a counter is added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn unit(&mut self) -> f64 {
        self.below(1 << 40) as f64 / (1u64 << 40) as f64
    }
}

fn change(r: &mut Random, c: &StretchControl) {
    match r.below(5) {
        0 => c.set_pitch_semitones(r.unit() * 60.0 - 30.0),
        1 => c.set_tempo(0.2 + r.unit() * 6.0),
        2 => c.set_rate(0.2 + r.unit() * 6.0),
        3 => {
            c.set_pitch_semitones(0.0);
            c.set_tempo(1.0);
            c.set_rate(1.0);
        }
        _ => c.set_enabled(r.below(4) != 0),
    }
}

#[test]
fn random_use() {
    std::thread::scope(|s| {
        for seed in 1..=8u64 {
            s.spawn(move || {
                let mut r = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                for round in 0..4 {
                    let rate = [8000, 22050, 44100, 48000, 96000, 192_000, 384_000][r.below(7) as usize];
                    let ch = 1 + r.below(6) as usize;
                    let c = Arc::new(StretchControl::new());
                    c.set_enabled(true);
                    let mut stage = Stage::new(c.clone(), rate, ch);
                    let mut out = Vec::new();
                    for _ in 0..40 {
                        if r.below(4) == 0 {
                            change(&mut r, &c);
                        }
                        stage.sync();
                        let frames = r.below(3000) as usize;
                        let block: Vec<f64> = (0..frames * ch).map(|_| r.unit() * 2.0 - 1.0).collect();
                        out.clear();
                        stage.process(&block, &mut out);
                        match r.below(30) {
                            0 => stage.clear(),
                            1 => stage.finish(&mut out),
                            2 => stage.settle(&mut out),
                            _ => {}
                        }
                        assert_eq!(out.len() % ch, 0);
                        assert!(out.iter().all(|v| v.abs() < 64.0), "seed {seed} round {round}");
                        assert!(stage.held() >= 0.0 && stage.held().is_finite());
                    }
                }
            });
        }
    });
}

#[test]
fn no_allocation_once_it_runs() {
    for (pitch, tempo, rate, ch) in [
        (3.0, 1.0, 1.0, 2),
        (-4.0, 1.3, 1.0, 2),
        (0.0, 0.7, 1.2, 1),
        (0.0, 1.0, 0.9, 2),
        (2.0, 1.0, 0.9, 6),
        (12.0, 0.8, 1.0, 2),
    ] {
        let c = Arc::new(StretchControl::new());
        c.set_enabled(true);
        c.set_pitch_semitones(pitch);
        c.set_tempo(tempo);
        c.set_rate(rate);
        let mut stage = Stage::new(c, 48000, ch);
        let block: Vec<f64> = (0..1024 * ch).map(|i| ((i * 7919) % 1000) as f64 / 2000.0).collect();
        let mut out = Vec::new();
        let mut run = |blocks: usize| {
            for _ in 0..blocks {
                stage.sync();
                out.clear();
                stage.process(&block, &mut out);
            }
        };
        run(60);
        let before = ALLOCATIONS.get();
        run(400);
        assert_eq!(ALLOCATIONS.get() - before, 0, "pitch {pitch} tempo {tempo} rate {rate}, {ch} channels");
    }
}

#[test]
fn built_only_while_it_works() {
    let c = Arc::new(StretchControl::new());
    let mut stage = Stage::new(c.clone(), 44100, 2);
    c.set_tempo(1.1);
    stage.sync();
    assert!(!stage.is_built(), "off: nothing built");
    c.set_enabled(true);
    stage.sync();
    assert!(stage.is_built());
    let mut out = Vec::new();
    stage.process(&vec![0.25; 44100 * 2], &mut out);
    assert!(stage.held() > 0.0);
    stage.settle(&mut out);
    assert_eq!((stage.is_built(), stage.held()), (false, 0.0));
    // All of it came out, the last half window easing into the source.
    let bad: Vec<_> = out.iter().enumerate().filter(|(_, v)| (*v - 0.25).abs() >= 0.01).map(|(i, v)| (i, *v)).collect();
    assert!(bad.is_empty(), "{} of {}: {:?} {:?}", bad.len(), out.len(), bad.first(), bad.last());
    assert!(((out.len() / 2) as f64 - 44100.0 / 1.1).abs() < 1024.0, "{}", out.len() / 2);
}
