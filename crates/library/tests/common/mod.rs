//! What the library's tests share: music made on the spot and a library of
//! its own for each test.
#![allow(dead_code)] // (each test file uses its part)

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sonkore_library::{Event, Library, LibraryFiles};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

static CLEANED: Once = Once::new();

/// The folders of runs that ended (kept until the next one, to look at what
/// a test left): some 80 MB each time.
fn remove_old(base: &Path) {
    if !cfg!(target_os = "linux") {
        return; // (/proc says which runs are over)
    }
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut parts = name.rsplitn(3, '-');
        let number = |p: Option<&str>| p.and_then(|p| p.parse::<u32>().ok());
        let (Some(_), Some(pid), Some(_)) = (number(parts.next()), number(parts.next()), parts.next()) else {
            continue;
        };
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// A fresh folder under the target dir.
pub fn scratch(name: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    CLEANED.call_once(|| remove_old(&base));
    let dir = base.join(format!("{name}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A 16-bit stereo WAV: a sine of `amp` (full scale 1), with LIST/INFO
/// tags (INAM title, IART artist, IPRD album, ITRK track).
pub fn wav(path: &Path, seconds: f64, amp: f64, tags: &[(&str, &str)]) {
    let rate = 44100u32;
    let frames = (seconds * rate as f64) as u32;
    let mut data = Vec::with_capacity(frames as usize * 4);
    for i in 0..frames {
        let v = (amp * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / rate as f64).sin() * 32767.0).round() as i16;
        data.extend_from_slice(&v.to_le_bytes());
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut info = b"INFO".to_vec();
    for (id, value) in tags {
        let mut v = value.as_bytes().to_vec();
        v.push(0);
        info.extend_from_slice(id.as_bytes());
        info.extend_from_slice(&(v.len() as u32).to_le_bytes());
        if v.len() % 2 == 1 {
            v.push(0);
        }
        info.extend_from_slice(&v);
    }
    let mut out = b"RIFF".to_vec();
    let mut body = b"WAVE".to_vec();
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes());
    body.extend_from_slice(&2u16.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    body.extend_from_slice(&(rate * 4).to_le_bytes());
    body.extend_from_slice(&4u16.to_le_bytes());
    body.extend_from_slice(&16u16.to_le_bytes());
    if !tags.is_empty() {
        body.extend_from_slice(b"LIST");
        body.extend_from_slice(&(info.len() as u32).to_le_bytes());
        body.extend_from_slice(&info);
    }
    body.extend_from_slice(b"data");
    body.extend_from_slice(&(data.len() as u32).to_le_bytes());
    body.extend_from_slice(&data);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(path, out).unwrap();
}

/// A library in `dir`, settings there too (no startup scan).
pub fn library(dir: &Path) -> Library {
    let settings = dir.join("sonkore.conf");
    if !settings.exists() {
        fs::write(&settings, "[library]\nrescanOnStartup=false\n").unwrap();
    }
    Library::open(LibraryFiles::in_dir(&dir.join("data"), &settings))
}

/// A path as the library stores it (with '/' on Windows too).
pub fn s(p: &Path) -> String {
    sonkore_core::paths::stored_path(&p.to_string_lossy())
}

pub fn wait(lib: &mut Library) -> Vec<Event> {
    lib.wait_idle(Duration::from_secs(60))
}

/// A small music folder: an album of three, a loose folder, a CD image.
pub fn music(dir: &Path) -> PathBuf {
    let m = dir.join("Music");
    for n in 1..=3 {
        wav(
            &m.join(format!("Band/Record/{n:02}.wav")),
            1.0,
            0.25,
            &[("INAM", &format!("Song {n}")), ("IART", "Band"), ("IPRD", "Record"), ("ITRK", &n.to_string())],
        );
    }
    wav(&m.join("Loose/track 10.wav"), 1.0, 0.25, &[]);
    wav(&m.join("Loose/track 2.wav"), 1.0, 0.25, &[("IART", "Other")]);
    wav(&m.join("Image/disc.wav"), 6.0, 0.25, &[]);
    fs::write(
        m.join("Image/disc.cue"),
        "PERFORMER \"Cue Band\"\nTITLE \"Cue Album\"\nFILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 00:02:00\n",
    )
    .unwrap();
    m
}
