//! The SDK's: Windows watches a folder with all that is in it, so only the
//! outer ones are asked for.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axiokyn_kit::watch::{Change, Watch};
use sonkore_core::paths::stored_path;

use super::Seen;

type Tell = Arc<dyn Fn(Seen) + Send + Sync>;

pub(super) struct Folders {
    tell: Tell,
    outer: Vec<(String, Watch)>,
    /// All of them, also the ones in others.
    all: Arc<Mutex<HashSet<String>>>,
}

impl Folders {
    pub fn new(tell: impl Fn(Seen) + Send + Sync + 'static) -> io::Result<Folders> {
        Ok(Folders { tell: Arc::new(tell), outer: Vec::new(), all: Arc::default() })
    }

    /// Whether it is watched from now on.
    pub fn add(&mut self, folder: &str) -> bool {
        let inside =
            |outer: &str| folder.strip_prefix(outer).is_some_and(|r| r.starts_with('/') || outer.ends_with('/'));
        if !self.outer.iter().any(|(o, _)| inside(o)) {
            let (tell, all) = (self.tell.clone(), self.all.clone());
            let watch = Watch::new(Path::new(folder), true, move |changes| {
                let all = all.lock().unwrap();
                let ours =
                    |c: &Change| matches!(c, Change::Gone(p) if all.contains(&stored_path(&p.to_string_lossy())));
                let gone = changes.iter().any(ours);
                drop(all);
                tell(if gone { Seen::Gone } else { Seen::Changed });
            });
            let Ok(watch) = watch else { return false };
            self.outer.push((folder.to_owned(), watch));
        }
        self.all.lock().unwrap().insert(folder.to_owned());
        true
    }

    pub fn clear(&mut self) {
        self.outer.clear();
        self.all.lock().unwrap().clear();
    }
}
