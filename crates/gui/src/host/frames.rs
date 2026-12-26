//! For looking into what is painted: SONKORE_FRAME_DUMP=folder keeps the
//! frames, SONKORE_FRAME_STATS says how long they take every two seconds
//! (SONKORE_FRAME_STATS=each: each one), and SONKORE_FULL_REPAINT paints each
//! one whole.

use crate::draw::{Pixel, Rect, Region};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

fn is_set(name: &'static str, kept: &'static OnceLock<bool>) -> bool {
    *kept.get_or_init(|| std::env::var_os(name).is_some())
}

pub fn always_whole() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    is_set("SONKORE_FULL_REPAINT", &ON)
}

struct Frame {
    name: String,
    size: [i32; 2],
    pixels: Vec<Pixel>,
}

struct Dump {
    folder: PathBuf,
    out: Sender<Frame>,
    count: u32,
    /// When each window was kept the last time.
    last: HashMap<String, Instant>,
}

thread_local!(static DUMP: RefCell<Option<Dump>> = RefCell::new(Dump::new()));

impl Dump {
    fn new() -> Option<Self> {
        let folder = PathBuf::from(std::env::var_os("SONKORE_FRAME_DUMP")?);
        let _ = std::fs::create_dir_all(&folder);
        let (out, frames) = channel::<Frame>();
        let to = folder.clone();
        std::thread::spawn(move || {
            for f in frames {
                let Ok(mut file) = std::fs::File::create(to.join(&f.name)) else { continue };
                let [w, h] = f.size;
                let head = format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n");
                let mut bytes = head.into_bytes();
                bytes.extend(f.pixels.iter().flat_map(|p| {
                    let [b, g, r, a] = p.to_le_bytes();
                    [r, g, b, a]
                }));
                let _ = file.write_all(&bytes);
            }
        });
        Some(Self { folder, out, count: 0, last: HashMap::new() })
    }
}

/// Every frame goes to the log; one each 100 ms of each window is kept.
pub fn dump(window: &str, scale: f32, age: usize, all: Rect, pixels: &[Pixel], region: &Region) {
    DUMP.with(|d| {
        let mut d = d.borrow_mut();
        let Some(d) = &mut *d else { return };
        let (now, n) = (Instant::now(), d.count);
        d.count += 1;
        let slot: String = window.chars().filter(|c| c.is_alphanumeric()).collect();
        let due = d.last.get(&slot).is_none_or(|t| now.duration_since(*t) >= Duration::from_millis(100));
        let mut name = String::new();
        if due && n < 400 {
            d.last.insert(slot.clone(), now);
            name = format!("{n:05}-{slot}-age{age}.pam");
            let _ =
                d.out.send(Frame { name: name.clone(), size: [all.width(), all.height()], pixels: pixels.to_vec() });
        }
        let log = std::fs::OpenOptions::new().create(true).append(true).open(d.folder.join("frames.log"));
        if let Ok(mut log) = log {
            let (w, h) = (all.width(), all.height());
            let _ = writeln!(log, "{n} {window:?} {w}x{h} scale {scale} age {age} {name} {}", list(region));
        }
    });
}

fn list(region: &Region) -> String {
    let all: Vec<_> = region.areas().iter().map(|r| (r.x0, r.y0, r.width(), r.height())).collect();
    format!("{all:?}")
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u32,
    total: Duration,
    parts: [Duration; 2],
    longest: Duration,
    pixels: i64,
    ages: [u32; 4],
}

thread_local!(static STATS: RefCell<Stats> = RefCell::default());

/// One more frame: how long it took, and of that, working out what changed
/// and painting it.
pub fn count(total: Duration, parts: [Duration; 2], age: usize, painted: &Region) {
    static ON: OnceLock<bool> = OnceLock::new();
    static EACH: OnceLock<Option<Instant>> = OnceLock::new();
    if !is_set("SONKORE_FRAME_STATS", &ON) {
        return;
    }
    let each = EACH.get_or_init(|| std::env::var("SONKORE_FRAME_STATS").is_ok_and(|v| v == "each").then(Instant::now));
    if let Some(start) = each {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let (at, took) = (ms(start.elapsed()), ms(total));
        eprintln!("frame at {at:.1} took {took:.2} age {age} {}", list(painted));
    }
    STATS.with(|s| {
        let mut s = s.borrow_mut();
        let now = Instant::now();
        let since = *s.since.get_or_insert(now);
        s.frames += 1;
        s.total += total;
        s.parts = [s.parts[0] + parts[0], s.parts[1] + parts[1]];
        s.longest = s.longest.max(total);
        s.pixels += painted.areas().iter().map(Rect::area).sum::<i64>();
        s.ages[age.min(3)] += 1;
        let time = now.duration_since(since).as_secs_f32();
        if time < 2.0 {
            return;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0 / s.frames as f64;
        eprintln!(
            "frames {} in {time:.1} s: present {:.2} ms, render {:.2} ms, prepare {:.2} ms, longest {:.2} ms, {} px a frame, ages {:?}",
            s.frames,
            ms(s.total),
            ms(s.parts[1]),
            ms(s.parts[0]),
            s.longest.as_secs_f64() * 1000.0,
            s.pixels / s.frames as i64,
            s.ages
        );
        eprintln!("  last frame's regions: {}", list(painted));
        *s = Stats { since: Some(now), ..Stats::default() };
    });
}
