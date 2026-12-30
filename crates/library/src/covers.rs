//! Covers: a track's picture, square, `side` pixels, its corners rounded by
//! `radius`: embedded artwork first (FLAC PICTURE / ID3 APIC / MP4 covr…),
//! then cover.jpg & co. in its folder, then a cover fetched from the
//! internet (OnlineArt, asked for when there is nothing on disk).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use axiokyn_base::picture::{self, Picture};

use crate::metadata;

/// Where online covers come from, for `load_cover`: the track's cached
/// cover file, or None (asking for it when it is new). Set by the owner of
/// an `OnlineArt`.
type OnlineLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

static ONLINE: OnceLock<Mutex<Option<OnlineLookup>>> = OnceLock::new();

/// Lets `load_cover` use (and ask for) covers from the internet.
pub fn set_online_lookup(f: Option<OnlineLookup>) {
    *ONLINE.get_or_init(|| Mutex::new(None)).lock().unwrap() = f;
}

fn online_cover(path: &str) -> Option<String> {
    let f = ONLINE.get()?.lock().unwrap().clone()?;
    f(path)
}

/// The pixels a cover can have (some 7000 × 7000). They come in files from
/// anywhere, where a few bytes can say that there are many more: one of 343
/// took 1.4 GB.
const MOST_PIXELS: u64 = 50_000_000;

fn read(file: &[u8]) -> Option<Picture> {
    picture::read_within(file, MOST_PIXELS)
}

fn load_source(path: &str) -> Option<Picture> {
    let embedded = metadata::embedded_cover(path);
    if !embedded.is_empty()
        && let Some(img) = read(&embedded)
    {
        return Some(img);
    }
    let dir = match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => path[..i].to_string(),
        None => ".".to_string(),
    };
    let file = metadata::folder_cover(&dir).or_else(|| online_cover(path))?;
    read(&std::fs::read(file).ok()?)
}

/// The centre square of `source` at side × side, corners rounded. Cut
/// first, then scaled: a long thin picture is never scaled whole.
fn square_cover(source: &Picture, side: u32, radius: u32) -> Picture {
    let (w, h, side) = (source.width as usize, source.height as usize, side as usize);
    let cut = w.min(h);
    let (left, top) = ((w - cut) / 2, (h - cut) / 2);
    // The same both ways: it is a square.
    let shares = shares(cut, side);
    let mut rgba = Vec::with_capacity(side * side * 4);
    let mut row = vec![[0f32; 4]; cut];
    for (from, by) in &shares {
        row.fill([0.0; 4]);
        for (y, by) in by.iter().enumerate() {
            let line = &source.rgba.as_chunks::<4>().0[(top + from + y) * w + left..][..cut];
            for (sum, pixel) in row.iter_mut().zip(line) {
                for (sum, v) in sum.iter_mut().zip(pixel) {
                    *sum += *v as f32 * by;
                }
            }
        }
        for (from, by) in &shares {
            let mut sum = [0f32; 4];
            for (pixel, by) in row[*from..].iter().zip(by) {
                for (sum, v) in sum.iter_mut().zip(pixel) {
                    *sum += v * by;
                }
            }
            rgba.extend(sum.map(|v| v.round() as u8));
        }
    }
    let mut square = Picture { width: side as u32, height: side as u32, rgba };
    if radius > 0 {
        round_corners(&mut square, radius as f32);
    }
    square
}

/// For each of `to` pixels, the first of `from` it is made of and how much of
/// each: the nearer the more (a triangle as wide as what it covers, or as two
/// pixels when it grows).
fn shares(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let step = from as f32 / to as f32;
    let wide = step.max(1.0);
    let one = |i: usize| {
        let middle = (i as f32 + 0.5) * step;
        let first = ((middle - wide).floor().max(0.0) as usize).min(from - 1);
        let last = ((middle + wide).ceil() as usize).clamp(first + 1, from);
        let near = |k: usize| (1.0 - ((k as f32 + 0.5 - middle) / wide).abs()).max(0.0);
        let all: f32 = (first..last).map(near).sum();
        (first, (first..last).map(|k| near(k) / all).collect())
    };
    (0..to).map(one).collect()
}

/// Antialiased rounded corners: each corner pixel keeps the part of it
/// inside the circle (4 × 4 samples).
fn round_corners(img: &mut Picture, r: f32) {
    let (w, h) = (img.width, img.height);
    let span = r.ceil() as u32;
    for y in 0..h {
        for x in 0..w {
            let in_x = x < span || x + span >= w;
            let in_y = y < span || y + span >= h;
            if !(in_x && in_y) {
                continue;
            }
            let (cx, cy) = (if x < span { r } else { w as f32 - r }, if y < span { r } else { h as f32 - r });
            let mut inside = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                    let dx = if (x < span && px < cx) || (x >= span && px > cx) { px - cx } else { 0.0 };
                    let dy = if (y < span && py < cy) || (y >= span && py > cy) { py - cy } else { 0.0 };
                    if dx * dx + dy * dy <= r * r {
                        inside += 1;
                    }
                }
            }
            let alpha = &mut img.rgba[(y * w + x) as usize * 4 + 3];
            *alpha = ((*alpha as u32 * inside + 8) / 16) as u8;
        }
    }
}

/// A track's cover, square, `side` pixels (8–2048), corners rounded by
/// `radius`; None when there is none. Safe from any thread.
pub fn load_cover(path: &str, side: u32, radius: u32) -> Option<Picture> {
    let side = side.clamp(8, 2048);
    let source = load_source(path)?;
    Some(square_cover(&source, side, radius.min(side / 2)))
}

/// A cache of decoded covers bounded in bytes, by `path@<side>r<radius>`.
struct Lru {
    map: HashMap<String, Arc<Picture>>,
    order: VecDeque<String>,
    bytes: usize,
    max: usize,
}

impl Lru {
    fn remove(&mut self, k: &str) -> Option<Arc<Picture>> {
        let v = self.map.remove(k)?;
        self.bytes -= v.rgba.len().max(1);
        self.order.retain(|o| o != k);
        Some(v)
    }
    fn insert(&mut self, k: String, v: Arc<Picture>) {
        let cost = v.rgba.len().max(1);
        if cost > self.max {
            return;
        }
        if let Some(old) = self.map.insert(k.clone(), v) {
            self.bytes -= old.rgba.len().max(1);
            self.order.retain(|o| o != &k);
        }
        self.bytes += cost;
        self.order.push_back(k);
        while self.bytes > self.max {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(v) = self.map.remove(&oldest) {
                self.bytes -= v.rgba.len().max(1);
            }
        }
    }
    fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let gone: Vec<String> = self.map.keys().filter(|k| !keep(k)).cloned().collect();
        for k in gone {
            if let Some(v) = self.map.remove(&k) {
                self.bytes -= v.rgba.len().max(1);
            }
            self.order.retain(|o| o != &k);
        }
    }
}

fn key(path: &str, side: u32, radius: u32) -> String {
    format!("{path}@{side}r{radius}")
}

fn key_path(k: &str) -> &str {
    &k[..k.rfind('@').unwrap_or(k.len())]
}

struct CacheState {
    lru: Lru,
    none: HashSet<String>,
    pending: HashSet<String>,
    arrived: bool,
}

type Ready = Arc<dyn Fn(&str) + Send + Sync>;

/// Covers decoded off the interface's thread at the size they are shown,
/// kept in a cache bounded in bytes: `cover`
/// answers at once, with the picture when it is ready, and the `ready`
/// callback (any thread) follows when it is.
pub struct CoverCache {
    state: Arc<Mutex<CacheState>>,
    jobs: Sender<(String, String, u32, u32)>,
    ready: Arc<Mutex<Option<Ready>>>,
}

impl CoverCache {
    /// `max_bytes`: 12 MB in the app; `threads` decoding at once.
    pub fn new(max_bytes: usize, threads: usize) -> CoverCache {
        let state = Arc::new(Mutex::new(CacheState {
            lru: Lru { map: HashMap::new(), order: VecDeque::new(), bytes: 0, max: max_bytes },
            none: HashSet::new(),
            pending: HashSet::new(),
            arrived: false,
        }));
        let ready: Arc<Mutex<Option<Ready>>> = Arc::new(Mutex::new(None));
        let (jobs, rx) = mpsc::channel::<(String, String, u32, u32)>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..threads.max(1) {
            let rx = rx.clone();
            let state = state.clone();
            let ready = ready.clone();
            thread::Builder::new()
                .name("sonkore-covers".into())
                .spawn(move || {
                    loop {
                        let job = rx.lock().unwrap().recv();
                        let Ok((k, path, side, radius)) = job else {
                            return;
                        };
                        let image = load_cover(&path, side, radius);
                        {
                            let mut st = state.lock().unwrap();
                            st.pending.remove(&k);
                            match image {
                                Some(img) => {
                                    st.lru.insert(k, Arc::new(img));
                                    st.arrived = true;
                                }
                                None => {
                                    st.none.insert(k);
                                    continue;
                                }
                            }
                        }
                        let cb = ready.lock().unwrap().clone();
                        if let Some(cb) = cb {
                            cb(&path);
                        }
                    }
                })
                .expect("cover thread");
        }
        CoverCache { state, jobs, ready }
    }

    /// Called (from a decoding thread) when a track's cover is ready.
    pub fn set_ready(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        *self.ready.lock().unwrap() = Some(Arc::new(f));
    }

    /// The cover now if it is decoded, handed over: the cache lets it go
    /// (the interface keeps its own copy, in its own format; kept here too,
    /// every cover seen stayed in memory twice). Else None, and it is
    /// decoded (once) unless known to be missing.
    pub fn take(&self, path: &str, side: u32, radius: u32) -> Option<Arc<Picture>> {
        if path.is_empty() || side == 0 {
            return None;
        }
        let k = key(path, side, radius);
        let mut st = self.state.lock().unwrap();
        if let Some(hit) = st.lru.remove(&k) {
            return Some(hit);
        }
        if st.none.contains(&k) || st.pending.contains(&k) {
            return None;
        }
        st.pending.insert(k.clone());
        drop(st);
        let _ = self.jobs.send((k, path.to_string(), side, radius));
        None
    }

    /// Waits for what is being decoded, `most` at most. Whether some cover
    /// arrived since the last time. For pictures of the interface without a
    /// window.
    pub fn wait(&self, most: Duration) -> bool {
        let start = Instant::now();
        while !self.state.lock().unwrap().pending.is_empty() && start.elapsed() < most {
            thread::sleep(Duration::from_millis(1));
        }
        std::mem::take(&mut self.state.lock().unwrap().arrived)
    }

    /// Lets go of what was kept for tracks `keep` refuses (no longer in the
    /// library), without calling `ready`.
    pub fn retain(&self, keep: impl Fn(&str) -> bool) {
        let mut st = self.state.lock().unwrap();
        st.lru.retain(|k| keep(key_path(k)));
        st.none.retain(|k| keep(key_path(k)));
    }

    /// A cover arrived for these tracks: what was kept for them goes, and
    /// `ready` is called for each.
    pub fn forget(&self, paths: &[String]) {
        let set: HashSet<&str> = paths.iter().map(String::as_str).collect();
        {
            let mut st = self.state.lock().unwrap();
            st.lru.retain(|k| !set.contains(key_path(k)));
            st.none.retain(|k| !set.contains(key_path(k)));
        }
        let cb = self.ready.lock().unwrap().clone();
        if let Some(cb) = cb {
            for p in paths {
                cb(p);
            }
        }
    }
}

/// Whether a cover file can be decoded (for tools).
pub fn decodes(path: &Path) -> bool {
    std::fs::read(path).ok().is_some_and(|file| read(&file).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each column of the colour `of` gives.
    fn picture(width: u32, height: u32, of: impl Fn(u32) -> [u8; 4]) -> Picture {
        let row: Vec<u8> = (0..width).flat_map(of).collect();
        Picture { width, height, rgba: row.repeat(height as usize) }
    }

    #[test]
    fn a_cover_of_too_many_pixels_is_not_read() {
        // A GIF of 35 bytes, 7000 pixels high and as wide as it says.
        let gif = |wide: u16| {
            let mut file = b"GIF89a\0\0\x58\x1b\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0;".to_vec();
            file[6..8].copy_from_slice(&wide.to_le_bytes());
            file
        };
        assert_eq!(read(&gif(7000)).map(|p| (p.width, p.height)), Some((7000, 7000)));
        assert!(read(&gif(7200)).is_none());
    }

    #[test]
    fn centre_square_cut_before_scaling() {
        // 30 × 10: blue sides, the red centre square. Scaled whole first,
        // the blue ran into the square's edges (and a 3000 × 10 picture
        // became 153600 × 512 on the way).
        let red = [255, 0, 0, 255];
        let img = picture(30, 10, |x| if (10..20).contains(&x) { red } else { [0, 0, 255, 255] });
        for side in [8, 25] {
            let sq = square_cover(&img, side, 0);
            assert_eq!((sq.width, sq.height, sq.rgba.len()), (side, side, (side * side * 4) as usize));
            assert!(sq.rgba.as_chunks().0.iter().all(|p| *p == red), "{side}");
        }
        assert_eq!(square_cover(&picture(3000, 10, |_| [9, 9, 9, 255]), 512, 16).width, 512);
    }

    #[test]
    fn rounded_square() {
        let sq = square_cover(&picture(60, 40, |_| [255, 0, 0, 255]), 32, 8);
        assert_eq!((sq.width, sq.height), (32, 32));
        let alpha = |x: usize, y: usize| sq.rgba[(y * 32 + x) * 4 + 3];
        assert_eq!((alpha(0, 0), alpha(16, 16), alpha(16, 0)), (0, 255, 255));
    }

    #[test]
    fn growing_blends_the_neighbours() {
        let sq = square_cover(&picture(2, 2, |x| if x == 0 { [0, 0, 0, 255] } else { [200, 200, 200, 255] }), 4, 0);
        let first: Vec<u8> = sq.rgba.as_chunks::<4>().0[..4].iter().map(|p| p[0]).collect();
        assert_eq!(first, [0, 50, 150, 200]);
    }
}
