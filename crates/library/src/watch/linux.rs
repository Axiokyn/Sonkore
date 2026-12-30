//! `inotify`, one for all the folders.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;

use axiokyn_base::sys::{self, Waker};

use super::Seen;

/// Of what is in a folder: made, deleted, renamed, with other attributes, or
/// closed after writing in it. Not every write on the way, nor files opened
/// to be read (Sonkore's own scans).
const INSIDE: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_ATTRIB
    | libc::IN_CLOSE_WRITE;
/// The folder itself is another one, or none, at its path.
const ITSELF: u32 = libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_UNMOUNT;

pub(super) struct Folders {
    file: File,
    watches: Vec<i32>,
    end: Waker,
}

impl Folders {
    pub fn new(tell: impl Fn(Seen) + Send + 'static) -> io::Result<Folders> {
        // SAFETY: only numbers.
        let file = sys::file(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        let mut events = file.try_clone()?;
        let end = Waker::new()?;
        let ended = end.clone();
        std::thread::Builder::new().name("sonkore-library-inotify".into()).spawn(move || {
            let mut bytes = vec![0; 32 << 10];
            loop {
                match sys::wait(&[(ended.file(), false), (events.as_raw_fd(), false)], None) {
                    Ok(ready) if !ready[0] => {}
                    _ => return,
                }
                match events.read(&mut bytes) {
                    Ok(n) => {
                        if let Some(seen) = seen(&bytes[..n]) {
                            tell(seen);
                        }
                    }
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                    Err(_) => return,
                }
            }
        })?;
        Ok(Folders { file, watches: Vec::new(), end })
    }

    /// Whether it is watched from now on.
    pub fn add(&mut self, folder: &str) -> bool {
        let Ok(path) = CString::new(folder) else { return false };
        let what = INSIDE | ITSELF | libc::IN_ONLYDIR;
        // SAFETY: a text that ends.
        let watch = unsafe { libc::inotify_add_watch(self.file.as_raw_fd(), path.as_ptr(), what) };
        self.watches.extend((watch >= 0).then_some(watch));
        watch >= 0
    }

    pub fn clear(&mut self) {
        for watch in self.watches.drain(..) {
            // SAFETY: only numbers. (One whose folder went is not there.)
            unsafe { libc::inotify_rm_watch(self.file.as_raw_fd(), watch) };
        }
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        self.end.wake();
    }
}

/// What a few events say together; None if they are nothing for the library.
fn seen(mut events: &[u8]) -> Option<Seen> {
    let mut all = None;
    // The watch, what, a number that joins two, and the size of the name.
    while let Some((head, rest)) = events.split_first_chunk::<16>() {
        let number = |i: usize| u32::from_ne_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        events = rest.get(number(12) as usize..).unwrap_or_default();
        match one(number(4)) {
            Some(Seen::Gone) => return Some(Seen::Gone),
            Some(s) => all = Some(s),
            None => {}
        }
    }
    all
}

fn one(what: u32) -> Option<Seen> {
    let folder_deleted = what & libc::IN_DELETE != 0 && what & libc::IN_ISDIR != 0;
    if what & ITSELF != 0 || folder_deleted {
        Some(Seen::Gone)
    } else {
        // (IN_IGNORED only says that a watch ended.)
        (what & (INSIDE | libc::IN_Q_OVERFLOW) != 0).then_some(Seen::Changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts() {
        // Retagged where it is, or the end of a copy.
        assert_eq!(one(libc::IN_CLOSE_WRITE), Some(Seen::Changed));
        assert_eq!(one(libc::IN_CREATE), Some(Seen::Changed));
        assert_eq!(one(libc::IN_DELETE), Some(Seen::Changed));
        assert_eq!(one(libc::IN_DELETE | libc::IN_ISDIR), Some(Seen::Gone));
        assert_eq!(one(libc::IN_MOVE_SELF), Some(Seen::Gone));
        // Some were lost: anything can have changed.
        assert_eq!(one(libc::IN_Q_OVERFLOW), Some(Seen::Changed));
        // Reading files (the scan itself) and every write on the way do not.
        for what in [libc::IN_OPEN, libc::IN_ACCESS, libc::IN_CLOSE_NOWRITE, libc::IN_MODIFY, libc::IN_IGNORED] {
            assert_eq!(one(what), None);
        }
    }

    #[test]
    fn several_together() {
        let event = |what: u32, name: &[u8]| {
            let head = [1, what, 0, name.len() as u32].map(u32::to_ne_bytes);
            [head.as_flattened(), name].concat()
        };
        let made = event(libc::IN_CREATE, b"a.flac\0\0");
        let ended = event(libc::IN_IGNORED, b"");
        assert_eq!(seen(&[&*made, &ended].concat()), Some(Seen::Changed));
        assert_eq!(seen(&[&*made, &event(libc::IN_MOVE_SELF, b""), &made].concat()), Some(Seen::Gone));
        assert_eq!(seen(&ended), None);
        assert_eq!(seen(&made[..10]), None);
    }
}
