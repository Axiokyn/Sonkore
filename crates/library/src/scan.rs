//! The library scan (the rescan's worker): the watched folders walked as
//! earlier Sonkore versions walked them, files unchanged since the last scan
//! (same date and size) kept as they are, the others read again, on several
//! threads; then the short ones left out and the library order.

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::ffi::CString;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sonkore_core::paths::within;

use crate::collate::utf16_cmp;
use crate::cue;
use crate::meta::{TrackMeta, lower};
use crate::metadata;
use crate::moves::{self, Moves};

/// What a scan works from: a copy of the library's state.
pub(crate) struct ScanInput {
    pub folders: Vec<String>,
    pub extras: Vec<String>,
    pub hidden: HashSet<String>,
    pub excluded_folders: Vec<String>,
    pub min_duration: f64,
    pub known: HashMap<String, TrackMeta>,
    /// Tracks that left the library since the app started (their folder was
    /// removed, or added again somewhere else).
    pub left: Vec<TrackMeta>,
    pub threads: usize,
}

pub(crate) struct ScanResult {
    pub tracks: Vec<TrackMeta>,
    pub directories: Vec<String>,
    /// Folders of the library renamed: (as it was, as it is now).
    pub renamed: Vec<(String, String)>,
    /// Folders of the library that are gone, every track of theirs found in
    /// another folder of the library.
    pub replaced: Vec<String>,
    /// Folders of the library that cannot be read now (a drive that is not
    /// connected, a folder moved elsewhere): their tracks are kept.
    pub away: Vec<String>,
    /// Where the tracks that are gone from their place are now.
    pub moves: Moves,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Readable: the process may read it.
#[cfg(unix)]
pub(crate) fn readable(path: &str) -> bool {
    match CString::new(path) {
        // SAFETY: a NUL-terminated path; access only reads it.
        Ok(c) => unsafe { libc::access(c.as_ptr(), libc::R_OK) == 0 },
        Err(_) => false,
    }
}

/// Readable: on Windows, what can be looked at.
#[cfg(not(unix))]
pub(crate) fn readable(path: &str) -> bool {
    fs::metadata(path).is_ok()
}

/// Hidden: a leading dot, and on Windows the hidden attribute.
fn hidden(name: &str, entry: &fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if entry.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0) {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = entry;
    name.starts_with('.')
}

/// The canonical path: "" when it does not resolve. On
/// Windows in the stored form too: "C:/Music", not "\\?\C:\Music".
pub(crate) fn canonical(path: &str) -> String {
    fs::canonicalize(path).ok().and_then(|p| p.to_str().map(sonkore_core::paths::stored_path)).unwrap_or_default()
}

/// One entry of a folder listing.
pub(crate) struct Entry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_link: bool,
}

/// A folder's readable entries, without "." and "..": no hidden entries, by
/// name (code units), last first. Names that are not UTF-8
/// are left out. None when the folder cannot be listed.
fn try_list_dir(dir: &str, reversed: bool) -> Option<Vec<Entry>> {
    let mut out: Vec<Entry> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if hidden(&name, &e) {
                return None;
            }
            let path = if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") };
            let is_link = e.file_type().ok()?.is_symlink();
            // (Follows links; a broken one is neither a file nor a folder.)
            let meta = match fs::metadata(&path) {
                Ok(m) => m,
                Err(_) if is_link => return Some(Entry { path, name, is_dir: false, is_file: false, is_link }),
                Err(_) => return None,
            };
            // (A folder that may not be read is kept: what was known in it stays.)
            if !meta.is_dir() && !readable(&path) {
                return None;
            }
            Some(Entry { path, name, is_dir: meta.is_dir(), is_file: meta.is_file(), is_link })
        })
        .collect();
    out.sort_by(|a, b| utf16_cmp(&a.name, &b.name));
    if reversed {
        out.reverse();
    }
    Some(out)
}

/// `try_list_dir`, a folder that cannot be listed being empty.
pub(crate) fn list_dir(dir: &str, reversed: bool) -> Vec<Entry> {
    try_list_dir(dir, reversed).unwrap_or_default()
}

/// Where a link leads, there or not.
fn link_target(dir: &str, link: &str) -> Option<String> {
    let target = fs::read_link(link).ok()?;
    let target = Path::new(dir).join(target);
    Some(crate::library::clean_path(target.to_str()?))
}

/// A folder that can be read and has something in it.
pub(crate) fn has_entries(dir: &str) -> bool {
    fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// A folder of the library that is there to be scanned. An empty one whose
/// tracks were added after its last change is the mount point of a drive that
/// is not connected (deleting its files would have changed it later).
fn available(folder: &str, known: &HashMap<String, TrackMeta>) -> bool {
    if has_entries(folder) {
        return true;
    }
    if fs::read_dir(folder).is_err() {
        return false;
    }
    let last_added = known.iter().filter(|(p, _)| within(folder, p).is_some()).map(|(_, t)| t.added).max();
    let changed = fs::metadata(folder).and_then(|m| m.modified()).ok();
    let changed = changed.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
    last_added.is_none_or(|added| changed >= added)
}

fn is_cue(path: &str) -> bool {
    cue::is_sheet(path)
}

/// A candidate: a known entry to keep, or a file to read.
enum Item {
    Keep(TrackMeta),
    Read { path: String, added: Option<i64> },
}

struct Walker<'a> {
    input: &'a ScanInput,
    seen: HashSet<String>,
    /// The dates of CD image tracks, by sheet (each sheet read once).
    cue_stamps: HashMap<String, Option<metadata::CueStamps>>,
    items: Vec<Item>,
    processed: &'a AtomicUsize,
    progress: &'a (dyn Fn(usize) + Sync),
}

impl Walker<'_> {
    /// What was known inside `folder` stays, except the folders skipped since.
    fn keep_known(&mut self, folder: &str) {
        let skipped = |p: &str| self.input.excluded_folders.iter().any(|f| within(f, p).is_some());
        let mut kept: Vec<&TrackMeta> = self
            .input
            .known
            .iter()
            .filter(|(k, _)| {
                within(folder, k).is_some() && !self.input.hidden.contains(*k) && !self.seen.contains(*k) && !skipped(k)
            })
            .map(|(_, t)| t)
            .collect();
        kept.sort_by(|a, b| a.path.cmp(&b.path));
        for t in kept {
            self.seen.insert(t.path.clone());
            self.items.push(Item::Keep(t.clone()));
        }
    }

    /// A file met during the walk.
    fn consider(&mut self, path: &str) {
        if self.seen.contains(path) || self.input.hidden.contains(path) {
            return;
        }
        self.seen.insert(path.to_string());
        let known = self.input.known.get(path);
        // A CD image track is unchanged while neither its sheet nor its
        // image file is (the newer of the two dates).
        let cue_track = cue::is_track_path(path);
        let (size, modified) = metadata::file_stamp(path);
        let stamp = if cue_track { self.cue_stamp(path) } else { modified };
        match known {
            Some(k) if k.modified == stamp && (cue_track || k.file_size == size) => {
                // Unreadable ones were kept by older versions: left out.
                if k.sample_rate > 0 && k.channels > 0 {
                    self.items.push(Item::Keep(k.clone()));
                }
                let n = self.processed.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_multiple_of(64) {
                    (self.progress)(n);
                }
            }
            _ => self.items.push(Item::Read { path: path.to_string(), added: known.map(|k| k.added) }),
        }
    }

    /// A CD image track's date (-1 when its sheet does not read), each
    /// sheet read once per scan.
    fn cue_stamp(&mut self, path: &str) -> i64 {
        let Some((sheet, number)) = cue::split_track_path(path) else {
            return -1;
        };
        match self.cue_stamps.entry(sheet).or_insert_with_key(|s| metadata::cue_stamps(s)) {
            Some(stamps) => stamps.of(number),
            None => -1,
        }
    }
}

/// The library order: album artist (else artist), year, album, disc,
/// track, path; case aside, code unit order.
pub(crate) fn sort_tracks(tracks: &mut Vec<TrackMeta>) {
    struct Key {
        artist: Vec<u16>,
        year: i32,
        album: Vec<u16>,
        disc: i32,
        track: i32,
        path: Vec<u16>,
    }
    let keys: Vec<Key> = tracks
        .iter()
        .map(|t| Key {
            artist: lower(t.album_or_track_artist()).encode_utf16().collect(),
            year: t.year,
            album: lower(&t.album).encode_utf16().collect(),
            disc: t.disc_no,
            track: t.track_no,
            path: t.path.encode_utf16().collect(),
        })
        .collect();
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&keys[a], &keys[b]);
        x.artist
            .cmp(&y.artist)
            .then(x.year.cmp(&y.year))
            .then_with(|| x.album.cmp(&y.album))
            .then(x.disc.cmp(&y.disc))
            .then(x.track.cmp(&y.track))
            .then_with(|| x.path.cmp(&y.path))
    });
    crate::sort::apply_order(tracks, &order);
}

/// Runs a scan. `progress(n)` is called now and then with the files gone
/// through; None when cancelled.
pub(crate) fn run(input: ScanInput, cancel: &AtomicBool, progress: &(dyn Fn(usize) + Sync)) -> Option<ScanResult> {
    let processed = AtomicUsize::new(0);
    let mut w = Walker {
        input: &input,
        seen: HashSet::new(),
        cue_stamps: HashMap::new(),
        items: Vec::new(),
        processed: &processed,
        progress,
    };
    let mut directories = Vec::new();
    let mut renamed = Vec::new();
    let mut away = Vec::new();
    let mut moves = Moves::default();
    // Folders that are gone, and not because of a drive that is not connected.
    let mut gone_roots: Vec<String> = Vec::new();

    let mut visited: HashSet<String> = HashSet::new(); // canonical paths: each real folder once
    for folder in &input.folders {
        let mut folder = folder.clone();
        if !available(&folder, &input.known) {
            let gone = fs::metadata(&folder).is_err() && !moves::drive_away(&folder);
            match moves::renamed(&folder, &input.known).filter(|_| gone) {
                Some(new) => {
                    moves.add_folder(&folder, &new);
                    renamed.push((folder, new.clone()));
                    folder = new;
                }
                None => {
                    // An unplugged drive, an unmounted share, a folder moved
                    // out of sight: what was known stays.
                    w.keep_known(&folder);
                    if gone {
                        gone_roots.push(folder.clone());
                    }
                    away.push(folder);
                    continue;
                }
            }
        }
        // Depth first, following linked folders except links back up to
        // the root or above it, and folders already read. Real folders go
        // first, so music reachable both ways is listed under its real path.
        let root_canonical = canonical(&folder);
        let mut pending = vec![folder.clone()];
        let mut linked: Vec<String> = Vec::new();
        while !pending.is_empty() || !linked.is_empty() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let dir = pending.pop().or_else(|| linked.pop()).unwrap();
            let canon = canonical(&dir);
            if canon.is_empty() || visited.contains(&canon) {
                continue;
            }
            if dir != folder && (root_canonical == canon || within(&canon, &root_canonical).is_some()) {
                continue;
            }
            if input.excluded_folders.contains(&dir) || input.excluded_folders.contains(&canon) {
                continue;
            }
            visited.insert(canon);
            let Some(entries) = try_list_dir(&dir, true) else {
                w.keep_known(&dir);
                continue;
            };
            directories.push(dir.clone());
            // The mount point of a drive that is not connected, inside a
            // folder of the library.
            if entries.is_empty() && dir != folder && !available(&dir, &input.known) {
                w.keep_known(&dir);
                away.push(dir);
                continue;
            }
            // CD images: the sheet's tracks stand for the image file.
            let mut images: Vec<String> = Vec::new();
            for e in &entries {
                if e.is_file && is_cue(&e.path) {
                    for track in metadata::cue_tracks(&e.path, Some(&mut images)) {
                        w.consider(&track);
                    }
                }
            }
            for e in &entries {
                if e.is_dir {
                    if e.is_link { linked.push(e.path.clone()) } else { pending.push(e.path.clone()) }
                } else if !e.is_file {
                    // A link to a folder on a drive that is not connected.
                    if e.is_link && link_target(&dir, &e.path).is_some_and(|t| moves::drive_away(&t)) {
                        w.keep_known(&e.path);
                        away.push(e.path.clone());
                    }
                } else if metadata::is_audio_file(&e.path) && !images.contains(&e.path) {
                    w.consider(&e.path);
                }
            }
        }
    }
    for path in &input.extras {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if fs::metadata(path).is_ok() || cue::is_track_path(path) {
            w.consider(path);
        }
    }

    let (items, seen) = (w.items, w.seen);
    // The files to read, on several threads.
    let to_read: Vec<usize> =
        items.iter().enumerate().filter(|(_, i)| matches!(i, Item::Read { .. })).map(|(n, _)| n).collect();
    let next = AtomicUsize::new(0);
    let read: Vec<std::sync::Mutex<Option<TrackMeta>>> = to_read.iter().map(|_| std::sync::Mutex::new(None)).collect();
    let threads = input.threads.clamp(1, 32).min(to_read.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= to_read.len() {
                        return;
                    }
                    let Item::Read { path, added } = &items[to_read[k]] else {
                        continue;
                    };
                    let mut t = TrackMeta::default();
                    // Files that are not audio after all (empty, damaged, a text
                    // file named .wav) would only fail when played: left out.
                    if metadata::read_into(path, &mut t) && t.sample_rate > 0 && t.channels > 0 {
                        t.added = added.unwrap_or_else(now_ms);
                        *read[k].lock().unwrap() = Some(t);
                    }
                    let n = processed.fetch_add(1, Ordering::Relaxed) + 1;
                    if n.is_multiple_of(64) {
                        progress(n);
                    }
                }
            });
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut read = read.into_iter().map(|m| m.into_inner().unwrap());
    let mut tracks = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Item::Keep(t) => tracks.push(t),
            Item::Read { .. } => {
                if let Some(Some(t)) = read.next() {
                    tracks.push(t);
                }
            }
        }
    }
    // What is gone from its place, found in another: its date and loudness go
    // with it, and it is not listed at the old place any more.
    let mut gone: Vec<TrackMeta> = input
        .known
        .values()
        .chain(input.left.iter().filter(|t| !input.known.contains_key(&t.path)))
        .filter(|t| match gone_roots.iter().any(|r| within(r, &t.path).is_some()) {
            true => true,
            false => !seen.contains(&t.path) && !moves::exists(&t.path),
        })
        .cloned()
        .collect();
    // (Those of the library first: with equal copies, one that left before
    // does not take the place of one that is gone now.)
    gone.sort_by(|a, b| {
        let left = |t: &TrackMeta| !input.known.contains_key(&t.path);
        (left(a), &a.path).cmp(&(left(b), &b.path))
    });
    if !gone.is_empty() {
        let old: HashSet<&str> = gone.iter().map(|t| t.path.as_str()).collect();
        let present: Vec<TrackMeta> = tracks.iter().filter(|t| !old.contains(t.path.as_str())).cloned().collect();
        let just_found = |p: &str| !input.known.contains_key(p);
        let mut found: HashMap<&str, &TrackMeta> = HashMap::new();
        for (g, p) in moves::pair(&gone, &present, just_found) {
            moves.add(&gone[g].path, &present[p].path);
            if just_found(&present[p].path) {
                found.insert(&present[p].path, &gone[g]);
            }
        }
        for t in &mut tracks {
            let Some(was) = found.get(t.path.as_str()) else { continue };
            t.added = was.added;
            if was.rg_analyzed && !t.rg_analyzed {
                t.rg_track_gain = was.rg_track_gain;
                t.rg_track_peak = was.rg_track_peak;
                t.rg_album_gain = was.rg_album_gain;
                t.rg_album_peak = was.rg_album_peak;
                t.rg_analyzed = true;
            }
        }
        let there: HashSet<&str> = present.iter().map(|t| t.path.as_str()).collect();
        tracks.retain(|t| {
            !old.contains(t.path.as_str()) || moves.of(&t.path).is_none_or(|p| !there.contains(p.as_str()))
        });
    }
    let left_in = |r: &String| tracks.iter().any(|t| within(r, &t.path).is_some());
    let had = |r: &String| input.known.keys().any(|p| within(r, p).is_some());
    let replaced: Vec<String> = gone_roots.into_iter().filter(|r| had(r) && !left_in(r)).collect();
    away.retain(|r| !replaced.contains(r));
    // Short files (jingles, effects): out, unless their length is unknown.
    if input.min_duration > 0.0 {
        tracks.retain(|t| !(t.duration > 0.0 && t.duration < input.min_duration));
    }
    sort_tracks(&mut tracks);
    Some(ScanResult { tracks, directories, renamed, replaced, away, moves })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cue_sheet_is_read_once_for_the_stamps_of_its_tracks() {
        let dir = std::env::temp_dir().join(format!("sonkore-scan-cue-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("disc.wav"), b"RIFF").unwrap();
        let mut sheet = String::from("FILE \"disc.wav\" WAVE\n");
        for n in 1..=6 {
            sheet += &format!("  TRACK {n:02} AUDIO\n    INDEX 01 0{n}:00:00\n");
        }
        fs::write(dir.join("disc.cue"), sheet).unwrap();
        let folder = sonkore_core::paths::stored_path(&dir.to_string_lossy());
        let input = ScanInput {
            folders: vec![folder],
            extras: Vec::new(),
            hidden: HashSet::new(),
            excluded_folders: Vec::new(),
            min_duration: 0.0,
            known: HashMap::new(),
            left: Vec::new(),
            threads: 1,
        };
        // The walk runs on this thread (the files are read on others).
        let before = cue::PARSES.with(|n| n.get());
        run(input, &AtomicBool::new(false), &|_| {}).unwrap();
        let parses = cue::PARSES.with(|n| n.get()) - before;
        let _ = fs::remove_dir_all(&dir);
        // Once for its tracks, once for their dates.
        assert_eq!(parses, 2);
    }
}
