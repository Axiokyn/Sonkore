//! Folders and files that changed place. A folder renamed or moved keeps its
//! favourites, dates and loudness: each track that is gone is paired with the
//! same recording somewhere else, and what is kept by path (favourites,
//! playlists, the queue, skipped folders) is looked up here.
//!
//! A folder on a drive that is not connected did not move: `drive_away` tells
//! both apart.

use std::collections::{HashMap, HashSet};
use std::fs;

use sonkore_core::paths::within;

use crate::cue;
use crate::meta::TrackMeta;

/// The file of a track is there (a CD image's track: its sheet).
pub(crate) fn exists(path: &str) -> bool {
    match cue::split_track_path(path) {
        Some((sheet, _)) => fs::metadata(sheet).is_ok(),
        None => fs::metadata(path).is_ok(),
    }
}

fn is_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Where what used to be at a path is now.
#[derive(Debug, Default)]
pub(crate) struct Moves {
    files: HashMap<String, String>,
    folders: HashMap<String, String>,
}

impl Moves {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.folders.is_empty()
    }

    /// A file that went from `old` to `new`, and its folders with it (as far
    /// up as their names are the same, and the one that changed).
    pub fn add(&mut self, old: &str, new: &str) {
        self.files.remove(new);
        self.files.insert(old.to_owned(), new.to_owned());
        let (mut o, mut n) = (old, new);
        while let (Some((of, _)), Some((nf, _))) = (o.rsplit_once('/'), n.rsplit_once('/')) {
            if of == nf || of.is_empty() || nf.is_empty() {
                break;
            }
            self.add_folder(of, nf);
            if name(of) != name(nf) {
                break;
            }
            (o, n) = (of, nf);
        }
    }

    pub fn add_folder(&mut self, old: &str, new: &str) {
        self.folders.remove(new);
        self.folders.insert(old.to_owned(), new.to_owned());
    }

    pub fn merge(&mut self, other: Moves) {
        for (old, new) in other.files {
            self.files.remove(&new);
            self.files.insert(old, new);
        }
        for (old, new) in other.folders {
            self.add_folder(&old, &new);
        }
    }

    /// Where the file or folder that was at `path` is now, when it is known
    /// and there; `path` itself is not there any more.
    pub fn of(&self, path: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut at = path.to_owned();
        // (Moved more than once: from place to place; never in circles.)
        for _ in 0..16 {
            at = self.step(&at)?;
            if exists(&at) {
                return Some(at);
            }
        }
        None
    }

    /// Where it went the last time it moved from `path`, there or not.
    pub fn step(&self, path: &str) -> Option<String> {
        if let Some(new) = self.files.get(path) {
            return Some(new.clone());
        }
        // The nearest folder above it that moved.
        let mut folder = path;
        loop {
            if let Some(new) = self.folders.get(folder) {
                return Some(format!("{new}{}", &path[folder.len()..]));
            }
            folder = folder.rsplit_once('/')?.0;
        }
    }
}

/// How alike two paths end: the parts they share from the file up.
fn shared_ending(a: &str, b: &str) -> usize {
    a.rsplit('/').zip(b.rsplit('/')).take_while(|(x, y)| x == y).count()
}

/// The same recording: the same size and length, under the same file name,
/// or untouched (same date and tags) under another.
fn same_recording(a: &TrackMeta, b: &TrackMeta) -> bool {
    if a.file_size != b.file_size || (a.duration - b.duration).abs() > 0.01 || a.sample_rate != b.sample_rate {
        return false;
    }
    let number = |t: &TrackMeta| cue::split_track_path(&t.path).map(|(_, n)| n);
    name(&a.path) == name(&b.path)
        || (a.modified == b.modified
            && number(a) == number(b)
            && a.artist == b.artist
            && a.album == b.album
            && a.track_no == b.track_no)
}

/// Pairs tracks that are gone with the same recordings among `present`:
/// (index in `gone`, index in `present`), each at most once. A copy just
/// found goes before one that was there already, then the path most alike.
pub(crate) fn pair(
    gone: &[TrackMeta],
    present: &[TrackMeta],
    just_found: impl Fn(&str) -> bool,
) -> Vec<(usize, usize)> {
    let sizes: HashSet<i64> = gone.iter().map(|t| t.file_size).collect();
    // What `same_recording` asks for first: the name or the date.
    let mut by_name: HashMap<(i64, &str), Vec<usize>> = HashMap::new();
    let mut by_date: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, t) in present.iter().enumerate().filter(|(_, t)| sizes.contains(&t.file_size)) {
        by_name.entry((t.file_size, name(&t.path))).or_default().push(i);
        by_date.entry((t.file_size, t.modified)).or_default().push(i);
    }
    // The likeliest pairs first: with several discs of the same length,
    // "CD1/01" goes to "CD1/01" whatever the order.
    let mut likely: Vec<(bool, usize, bool, usize, usize)> = Vec::new();
    for (g, old) in gone.iter().enumerate() {
        let named = by_name.get(&(old.file_size, name(&old.path))).into_iter().flatten();
        let dated = by_date.get(&(old.file_size, old.modified)).into_iter().flatten();
        for &p in named.chain(dated) {
            let new = &present[p];
            if same_recording(old, new) {
                let ending = shared_ending(&old.path, &new.path);
                likely.push((just_found(&new.path), ending, old.modified == new.modified, g, p));
            }
        }
    }
    likely.sort_by(|a, b| (b.0, b.1, b.2).cmp(&(a.0, a.1, a.2)).then((a.3, a.4).cmp(&(b.3, b.4))));
    let (mut old_used, mut new_used) = (HashSet::new(), HashSet::new());
    let mut pairs = Vec::new();
    for (_, _, _, g, p) in likely {
        if !old_used.contains(&g) && !new_used.contains(&p) {
            old_used.insert(g);
            new_used.insert(p);
            pairs.push((g, p));
        }
    }
    pairs
}

/// The nearest folder above `folder` that is there.
fn above(folder: &str) -> Option<&str> {
    let mut at = folder;
    loop {
        let (up, _) = at.rsplit_once('/')?;
        // "/" and "C:/" keep their slash.
        let up_dir = if up.is_empty() || up.ends_with(':') { &folder[..up.len() + 1] } else { up };
        if is_dir(up_dir) {
            return Some(up_dir);
        }
        if up.is_empty() {
            return None;
        }
        at = up;
    }
}

/// `folder`, which is not there, is on a drive or a share that is not
/// connected (its mount point is empty or gone too), as opposed to renamed,
/// moved or deleted.
pub(crate) fn drive_away(folder: &str) -> bool {
    let Some(up) = above(folder) else { return true };
    if fs::read_dir(up).map_or(true, |mut d| d.next().is_none()) {
        return true;
    }
    if cfg!(windows) {
        return false; // (a drive that is not connected has no root either)
    }
    if ["/", "/run", "/run/media", "/media", "/mnt", "/Volumes"].contains(&up) || within("/run/user", up).is_some() {
        return true;
    }
    // "/run/media/name", where that user's drives appear (or a drive).
    let users = ["/run/media", "/media"].iter().any(|d| within(d, up).is_some_and(|rest| !rest.contains('/')));
    users && !is_mount_point(up)
}

#[cfg(unix)]
fn is_mount_point(path: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
    let p = Path::new(path);
    p.parent().is_some_and(|up| dev(p) != dev(up))
}

#[cfg(not(unix))]
fn is_mount_point(_path: &str) -> bool {
    false
}

/// The new name of a library folder that is not there: the folder beside it
/// (or beside the folder above it that is gone) that holds its tracks. None
/// when no folder or more than one does.
pub(crate) fn renamed(folder: &str, known: &HashMap<String, TrackMeta>) -> Option<String> {
    let up = above(folder)?;
    let rest = within(up, folder)?;
    let tail = rest.split_once('/').map(|(_, t)| format!("/{t}")).unwrap_or_default();
    // A few of its tracks, from first to last.
    let mut tracks: Vec<(&str, i64)> = known
        .iter()
        .filter_map(|(p, t)| {
            let file = within(folder, p)?;
            // (A CD image's track: its sheet, whose size is not known.)
            Some(match file.rsplit_once('#') {
                Some((sheet, _)) if cue::split_track_path(p).is_some() => (sheet, -1),
                _ => (file, t.file_size),
            })
        })
        .collect();
    tracks.sort_unstable();
    tracks.dedup();
    let step = tracks.len().div_ceil(8).max(1);
    let samples: Vec<(&str, i64)> = tracks.into_iter().step_by(step).collect();
    if samples.is_empty() {
        return None;
    }
    let mut found = None;
    for entry in fs::read_dir(up).ok()?.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if name.starts_with('.') {
            continue;
        }
        let root = format!("{}/{name}{tail}", up.trim_end_matches('/'));
        if !is_dir(&root) {
            continue;
        }
        let there = samples.iter().filter(|(file, size)| {
            fs::metadata(format!("{root}/{file}")).is_ok_and(|m| m.is_file() && (*size < 0 || m.len() as i64 == *size))
        });
        // (Nearly all: some may have been deleted or tagged since.)
        if there.count() * 4 >= samples.len() * 3 && found.replace(root).is_some() {
            return None;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, size: i64, modified: i64) -> TrackMeta {
        TrackMeta {
            path: path.into(),
            file_size: size,
            duration: 60.0,
            sample_rate: 44100,
            modified,
            ..Default::default()
        }
    }

    #[test]
    fn discs_of_the_same_length_keep_their_place() {
        let gone = [track("/m/Box/CD1/01.wav", 9, 1), track("/m/Box/CD2/01.wav", 9, 2)];
        let present = [track("/m/Set/CD2/01.wav", 9, 5), track("/m/Set/CD1/01.wav", 9, 5), track("/m/x.wav", 9, 7)];
        let mut pairs = pair(&gone, &present, |_| true);
        pairs.sort();
        assert_eq!(pairs, [(0, 1), (1, 0)]);
        // Another size, or another name and date: another recording.
        assert!(pair(&gone, &[track("/m/Set/CD1/01.wav", 8, 1), track("/m/02.wav", 9, 3)], |_| true).is_empty());
    }

    #[test]
    fn folders_follow_their_files() {
        let mut m = Moves::default();
        m.add("/m/Old/A/CD1/01.wav", "/n/New/A/CD1/01.wav");
        let folder = |p: &str| m.folders.get(p).map(String::as_str);
        assert_eq!(folder("/m/Old/A/CD1"), Some("/n/New/A/CD1"));
        assert_eq!(folder("/m/Old"), Some("/n/New"));
        assert_eq!(folder("/m"), None, "what is above the change did not move");
        assert_eq!(m.step("/m/Old/B/x.wav").as_deref(), Some("/n/New/B/x.wav"));
        assert_eq!(m.step("/m/Older/x.wav"), None);
        // There and back: no circles.
        m.add("/n/New/A/CD1/01.wav", "/m/Old/A/CD1/01.wav");
        assert_eq!(m.of("/n/New/A/CD1/01.wav"), None, "(neither is there)");
    }

    #[test]
    #[cfg(unix)]
    fn where_drives_are_mounted() {
        for gone in ["/No Such Drive/Music", "/mnt/no-such-drive/Music", "/run/no-such/Music"] {
            assert!(drive_away(gone), "{gone}");
        }
        let dir = std::env::temp_dir().join(format!("sonkore-moves-{}", std::process::id()));
        fs::create_dir_all(dir.join("mount")).unwrap();
        let d = dir.to_str().unwrap();
        assert!(drive_away(&format!("{d}/mount/Music")), "an empty mount point");
        assert!(!drive_away(&format!("{d}/Music")), "a folder renamed or deleted");
        let _ = fs::remove_dir_all(&dir);
    }
}
