//! Covers for the interface: decoded off the
//! interface's thread at the size they are drawn (physical pixels, corners
//! rounded) by sonkore-library's cache, which hands each one over once; kept
//! here as the interface's images, bounded in bytes; the views ask again when one
//! arrives.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gui::{Image, PixelBuffer, PixelRgba, Timer, Times};
use sonkore_library::covers::CoverCache;

struct Covers {
    cache: CoverCache,
    /// The decoded pictures as the interface's images (shared, not copied per row).
    images: RefCell<Images>,
    listeners: RefCell<Vec<Rc<dyn Fn()>>>,
    scale: Cell<f32>,
    timer: Timer,
    pending: Cell<bool>,
    scale_timer: Timer,
    /// The library's tracks when last told (`library_now`).
    tracks: Cell<usize>,
}

thread_local! {
    static COVERS: Rc<Covers> = {
        // Decoded pictures not yet taken (a screenful scrolled past before
        // its covers arrived): 24 MB at most, 2 decoders.
        let cache = CoverCache::new(24 << 20, 2);
        cache.set_ready(|_path| {
            let _ = gui::on_main_thread(|| COVERS.with(|c| c.arrived()));
        });
        Rc::new(Covers {
            cache,
            images: RefCell::new(Images::default()),
            listeners: RefCell::new(Vec::new()),
            scale: Cell::new(1.0),
            timer: Timer::default(),
            pending: Cell::new(false),
            scale_timer: Timer::default(),
            tracks: Cell::new(0),
        })
    };
}

impl Covers {
    /// Covers come in bursts (a screenful): the views refresh once for them.
    fn arrived(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let me = Rc::downgrade(self);
        self.timer.start(Times::Once, Duration::from_millis(60), move || {
            let Some(c) = me.upgrade() else { return };
            c.pending.set(false);
            let listeners: Vec<Rc<dyn Fn()>> = c.listeners.borrow().clone();
            for l in listeners {
                l();
            }
        });
    }
}

/// The window's scale (covers are decoded at the pixels they cover).
pub fn set_scale(scale: f32) {
    COVERS.with(|c| c.scale.set(scale.max(0.5)));
}

/// Follows the scale `scale` reports (the screen's is known once the window
/// is on it, and changes when it moves to another): the views ask again.
pub fn follow_scale(scale: impl Fn() -> Option<f32> + 'static) {
    COVERS.with(|c| {
        let me = Rc::downgrade(c);
        c.scale_timer.start(Times::Forever, Duration::from_millis(500), move || {
            let (Some(c), Some(s)) = (me.upgrade(), scale()) else { return };
            let s = s.max(0.5);
            if (c.scale.get() - s).abs() > 1e-3 {
                c.scale.set(s);
                c.images.borrow_mut().clear();
                c.arrived();
            }
        });
    });
}

/// `path`'s cover `side` × `side` logical pixels, corners rounded by
/// `radius`; None while it is decoded (then `on_arrival` listeners run) or
/// when there is none.
pub fn get(path: &str, side: f32, radius: f32) -> Option<Image> {
    if path.is_empty() || side <= 0.0 {
        return None;
    }
    COVERS.with(|c| {
        let s = c.scale.get();
        let (px, r) = ((side * s).round() as u32, (radius * s).round() as u32);
        let key = (path.to_owned(), px, r);
        if let Some(img) = c.images.borrow_mut().get(&key) {
            return Some(img);
        }
        let picture = c.cache.take(path, px, r)?;
        let buffer = PixelBuffer::<PixelRgba>::clone_from_slice(picture.as_raw(), picture.width(), picture.height());
        let image = Image::from_premultiplied(premultiply(buffer));
        c.images.borrow_mut().insert(key, image.clone());
        Some(image)
    })
}

/// The covers' images, bounded in bytes: the ones used longest ago go
/// first. Bounded by count (600), the album grid at 150 % kept ~75 MB of
/// covers after one scroll through 400 albums, and never gave it back.
struct Images {
    map: HashMap<(String, u32, u32), (Image, usize, u64)>,
    bytes: usize,
    tick: u64,
}

/// What the covers' images may take: a few screenfuls of the album grid.
const IMAGES_MAX_BYTES: usize = 24 << 20;

impl Default for Images {
    fn default() -> Self {
        Images { map: HashMap::new(), bytes: 0, tick: 0 }
    }
}

impl Images {
    fn get(&mut self, key: &(String, u32, u32)) -> Option<Image> {
        self.tick += 1;
        let entry = self.map.get_mut(key)?;
        entry.2 = self.tick;
        Some(entry.0.clone())
    }

    fn insert(&mut self, key: (String, u32, u32), image: Image) {
        self.tick += 1;
        let size = image.size();
        let cost = (size.width as usize * size.height as usize * 4).max(1);
        if let Some((_, old, _)) = self.map.insert(key, (image, cost, self.tick)) {
            self.bytes -= old;
        }
        self.bytes += cost;
        while self.bytes > IMAGES_MAX_BYTES && self.map.len() > 1 {
            let oldest = self.map.iter().min_by_key(|(_, (_, _, t))| *t).map(|(k, _)| k.clone());
            let Some(k) = oldest else { break };
            if let Some((_, b, _)) = self.map.remove(&k) {
                self.bytes -= b;
            }
        }
    }

    fn retain(&mut self, keep: impl Fn(&(String, u32, u32)) -> bool) {
        let bytes = &mut self.bytes;
        self.map.retain(|k, (_, b, _)| {
            let kept = keep(k);
            if !kept {
                *bytes -= *b;
            }
            kept
        });
    }

    fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }
}

fn premultiply(mut buffer: PixelBuffer<PixelRgba>) -> PixelBuffer<PixelRgba> {
    for p in buffer.pixels_mut() {
        if p.a != 255 {
            let a = p.a as u16;
            p.r = ((p.r as u16 * a + 127) / 255) as u8;
            p.g = ((p.g as u16 * a + 127) / 255) as u8;
            p.b = ((p.b as u16 * a + 127) / 255) as u8;
        }
    }
    buffer
}

/// The library has `count` tracks now, `paths`. When it has fewer than
/// before (a folder removed or left out, files deleted), the covers of
/// tracks no longer in it go; `keep` (the playing track, maybe a file from
/// outside) stays. Removing the user's whole music folder left the covers of
/// its albums in memory (27 MB; scenarios/memory-covers.txt).
pub fn library_now<'a>(count: usize, paths: impl Iterator<Item = &'a str>, keep: &'a str) {
    COVERS.with(|c| {
        let before = c.tracks.replace(count);
        if count >= before {
            return;
        }
        let set: std::collections::HashSet<&str> = paths.chain(std::iter::once(keep)).collect();
        c.images.borrow_mut().retain(|(path, _, _)| set.contains(path.as_str()));
        c.cache.retain(|path| set.contains(path));
    });
}

/// These tracks' covers changed (one downloaded): decoded again when shown.
pub fn forget(paths: &[String]) {
    COVERS.with(|c| {
        let set: std::collections::HashSet<&str> = paths.iter().map(String::as_str).collect();
        c.images.borrow_mut().retain(|(path, _, _)| !set.contains(path.as_str()));
        c.cache.forget(paths);
        c.arrived();
    });
}

/// Waits for the covers asked for, where no event loop tells of them
/// (screenshot.rs).
pub fn settle() {
    COVERS.with(|c| {
        if c.cache.wait(Duration::from_secs(3)) {
            c.arrived();
        }
    });
}

/// Runs `f` (on the interface's thread) when covers asked for have arrived.
pub fn on_arrival(f: impl Fn() + 'static) {
    COVERS.with(|c| c.listeners.borrow_mut().push(Rc::new(f)));
}
