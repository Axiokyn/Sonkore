//! Folder watching (every scanned folder, a 2 s
//! debounce, then a rescan). Each folder is watched on its own, without
//! recursion (on Linux: a library can have links to other folders), and
//! reacts to entries created, removed, renamed or with changed attributes, and
//! to a file closed after writing (retagged in place, or the end of a copy).
//!
//! No folder tells that a drive was mounted on it or taken away, and a folder
//! that is gone cannot be watched: the library's own folders are looked at
//! every few seconds (one `stat` each).

#[cfg_attr(windows, path = "watch/windows.rs")]
#[cfg_attr(not(windows), path = "watch/linux.rs")]
mod system;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

/// At most this many folders are watched (kMaxWatchedDirs).
pub(crate) const MAX_WATCHED_DIRS: usize = 8000;
/// Quiet time after the last change before the library is scanned again.
pub(crate) const DEBOUNCE: Duration = Duration::from_millis(2000);
/// How often the library's own folders are looked at.
const LOOK: Duration = Duration::from_secs(4);

/// Which folder is at a path: another one after a drive is mounted there.
#[derive(Clone, Copy, PartialEq)]
struct Identity(u64, u64);

fn identity(path: &str) -> Option<Identity> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_dir())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(Identity(meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Some(Identity(0, 0))
    }
}

/// One of the library's own folders.
struct Root {
    path: String,
    away: bool,
    seen: Option<Identity>,
}

impl Root {
    fn changed(&self) -> bool {
        if self.away { crate::scan::has_entries(&self.path) } else { identity(&self.path) != self.seen }
    }
}

enum Poke {
    /// Something changed in a watched folder.
    Changed,
    /// The library's own folders from now on.
    Roots(Vec<Root>),
}

/// What the system tells of the folders watched.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    Changed,
    /// Also, one of them is not at its path any more.
    Gone,
}

pub(crate) struct FolderWatcher {
    folders: system::Folders,
    watched: Vec<String>,
    roots: Vec<(String, bool)>,
    poke: Sender<Poke>,
    /// A folder was deleted or renamed, or another drive is mounted there:
    /// the one now at the same path is not watched until the folders are
    /// set again.
    lost: Arc<AtomicBool>,
}

impl FolderWatcher {
    /// A watcher that calls `changed` (on a worker thread) once things
    /// have been quiet for DEBOUNCE after a change.
    pub fn new(changed: impl Fn() + Send + 'static) -> Option<FolderWatcher> {
        let (poke, pokes) = mpsc::channel::<Poke>();
        let lost = Arc::new(AtomicBool::new(false));
        let lost_root = lost.clone();
        thread::Builder::new()
            .name("sonkore-library-watch".into())
            .spawn(move || {
                let mut roots: Vec<Root> = Vec::new();
                loop {
                    let first = if roots.is_empty() {
                        pokes.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    } else {
                        pokes.recv_timeout(LOOK)
                    };
                    match first {
                        Ok(Poke::Roots(r)) => {
                            roots = r;
                            continue;
                        }
                        Ok(Poke::Changed) => {}
                        Err(RecvTimeoutError::Timeout) => {
                            if !roots.iter().any(Root::changed) {
                                continue;
                            }
                            lost_root.store(true, Ordering::Relaxed);
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    loop {
                        match pokes.recv_timeout(DEBOUNCE) {
                            Ok(Poke::Roots(r)) => roots = r,
                            Ok(Poke::Changed) => {}
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    // (Looked at again once the scan says how they are.)
                    roots.clear();
                    changed();
                }
            })
            .ok()?;
        let (gone, events) = (lost.clone(), poke.clone());
        let folders = system::Folders::new(move |seen| {
            if seen == Seen::Gone {
                gone.store(true, Ordering::Relaxed);
            }
            let _ = events.send(Poke::Changed);
        })
        .ok()?;
        Some(FolderWatcher { folders, watched: Vec::new(), roots: Vec::new(), poke, lost })
    }

    /// True when exactly these folders are watched, and none was deleted
    /// since (setting them again would change nothing).
    pub fn watching(&self, dirs: &[String], roots: &[(String, bool)]) -> bool {
        // (The thread waits for them again after each change it tells.)
        self.look_at(roots);
        !self.lost.load(Ordering::Relaxed)
            && self.roots == roots
            && self.watched.iter().eq(dirs.iter().take(MAX_WATCHED_DIRS))
    }

    fn look_at(&self, roots: &[(String, bool)]) {
        let roots =
            roots.iter().map(|(path, away)| Root { path: path.clone(), away: *away, seen: identity(path) }).collect();
        let _ = self.poke.send(Poke::Roots(roots));
    }

    /// Watches exactly these folders (the first MAX_WATCHED_DIRS), and looks
    /// now and then at the library's own (path, whether it is away).
    pub fn set(&mut self, dirs: &[String], roots: &[(String, bool)]) {
        self.look_at(roots);
        self.roots = roots.to_vec();
        self.lost.store(false, Ordering::Relaxed);
        self.folders.clear();
        self.watched = dirs.iter().take(MAX_WATCHED_DIRS).filter(|d| self.folders.add(d)).cloned().collect();
    }

    pub fn watched(&self) -> &[String] {
        &self.watched
    }
}
