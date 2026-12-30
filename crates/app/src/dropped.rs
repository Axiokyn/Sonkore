//! What the files and folders dragged from the file manager onto the window
//! are (axiokyn_kit::dropped hands them over); what a drop does is
//! drop_files.rs.

use std::path::PathBuf;

use sonkore_library::{cue, metadata};

/// The dropped paths sorted: what plays, what joins the library, the rest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sorted {
    /// Audio files and CUE sheets (the formats the library lists).
    pub files: Vec<String>,
    pub folders: Vec<String>,
    /// Neither (pictures, documents, files that are gone).
    pub ignored: Vec<String>,
}

pub fn sort(paths: &[PathBuf]) -> Sorted {
    let mut s = Sorted::default();
    for p in paths {
        let text = p.to_string_lossy().into_owned();
        if p.is_dir() {
            s.folders.push(text);
        } else if p.is_file() && (metadata::is_audio_file(&text) || cue::is_sheet(&text)) {
            s.files.push(text);
        } else {
            s.ignored.push(text);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    #[test]
    fn dropped_paths_are_sorted() {
        let dir = std::env::temp_dir().join(format!("sonkore-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Album")).unwrap();
        for f in ["a.flac", "b.MP3", "c.cue", "cover.jpg", "notes.txt"] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let paths: Vec<PathBuf> = ["a.flac", "Album", "b.MP3", "cover.jpg", "c.cue", "notes.txt", "gone.flac"]
            .iter()
            .map(|f| dir.join(f))
            .collect();
        let s = sort(&paths);
        let name = |v: &[String]| {
            v.iter().map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(name(&s.files), ["a.flac", "b.MP3", "c.cue"]);
        assert_eq!(name(&s.folders), ["Album"]);
        assert_eq!(name(&s.ignored), ["cover.jpg", "notes.txt", "gone.flac"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
