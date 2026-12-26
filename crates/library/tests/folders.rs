//! Folders added, removed, written in other ways, renamed, moved and on
//! drives that come and go: what the library lists, and what it remembers of
//! each track (favourite, date added, loudness).

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{library, music, s, scratch, wait, wav};
use sonkore_library::{Event, Library};

fn config(dir: &Path, text: &str) {
    fs::write(dir.join("sonkore.conf"), format!("[library]\n{text}")).unwrap();
}

/// No watch (Windows refuses to rename a watched folder) and no scan at start.
fn quiet(dir: &Path) -> Library {
    config(dir, "rescanOnStartup=false\nwatchFolders=false\n");
    library(dir)
}

fn rescan(lib: &mut Library) {
    lib.rescan();
    wait(lib);
}

/// Every track's path without `root`, in order.
fn under(lib: &Library, root: &Path) -> Vec<String> {
    let prefix = format!("{}/", s(root));
    let mut v: Vec<String> = lib.tracks().iter().filter_map(|t| t.path.strip_prefix(&prefix)).map(Into::into).collect();
    v.sort();
    v
}

/// Handles what comes from the background until `done`, or fails after `seconds`.
fn until(lib: &mut Library, seconds: u64, what: &str, done: impl Fn(&Library) -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !done(lib) {
        assert!(Instant::now() < end, "{what}: not after {seconds} s");
        std::thread::sleep(Duration::from_millis(50));
        lib.process();
    }
}

#[test]
fn one_folder_however_its_path_is_written() {
    let dir = scratch("forms");
    // Everything a file:// URL escapes, and accents.
    let odd = dir.join("Mi Música 100% #1 & más");
    wav(&odd.join("Ñandú/canción ½.wav"), 1.0, 0.25, &[]);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&odd));
    wait(&mut lib);
    assert_eq!(lib.count(), 1);
    let url = format!(
        "file://{}{}",
        if cfg!(windows) { "/" } else { "" },
        s(&odd)
            .replace('%', "%25")
            .replace(' ', "%20")
            .replace('#', "%23")
            .replace('ú', "%C3%BA")
            .replace('á', "%C3%A1")
    );
    for form in [
        format!("{}/", s(&odd)),
        format!("{}//", s(&odd)),
        format!("{}/./Ñandú/..", s(&odd)),
        format!("{}/../{}", s(&odd), odd.file_name().unwrap().to_str().unwrap()),
        url.clone(),
        format!("{url}/"),
    ] {
        let ev = lib.add_folder(&form);
        wait(&mut lib);
        assert!(!ev.contains(&Event::FoldersChanged), "{form} was taken for another folder");
        assert_eq!((lib.folders(), lib.count()), (&[s(&odd)][..], 1), "{form}");
    }
    lib.remove_folder(&s(&odd));
    wait(&mut lib);
    assert_eq!((lib.folders().len(), lib.count()), (0, 0));
    // Added first as a URL.
    lib.add_folder(&url);
    wait(&mut lib);
    assert_eq!((lib.folders(), lib.count()), (&[s(&odd)][..], 1));
}

#[test]
fn what_is_not_a_folder_is_not_added() {
    let dir = scratch("not-folder");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    for path in ["", "relative/none", &s(&dir.join("None")), &s(&m.join("Loose/track 2.wav"))] {
        assert!(lib.add_folder(path).is_empty(), "{path}");
    }
    assert!(lib.folders().is_empty() && lib.count() == 0);
    assert!(lib.remove_folder(&s(&m)).is_empty(), "removing one that is not there does nothing");
}

#[test]
fn parents_children_and_neighbours() {
    let dir = scratch("parents");
    let m = music(&dir);
    // The same beginning, another folder.
    wav(&dir.join("Music 2/other.wav"), 1.0, 0.25, &[]);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m.join("Band")));
    lib.add_folder(&s(&dir.join("Music 2")));
    wait(&mut lib);
    assert_eq!(lib.count(), 4);
    // The parent takes its child's place.
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.folders(), &[s(&dir.join("Music 2")), s(&m)]);
    assert_eq!(lib.count(), 8);
    // A child of a folder that is in already: nothing changes.
    lib.add_folder(&s(&m.join("Loose")));
    wait(&mut lib);
    assert_eq!((lib.folders().len(), lib.count()), (2, 8));
    // Removing one leaves the neighbour whose name begins the same.
    lib.remove_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.folders(), &[s(&dir.join("Music 2"))]);
    assert_eq!(under(&lib, &dir.join("Music 2")), ["other.wav"]);
    assert_eq!(lib.count(), 1);
}

#[test]
fn added_and_removed_in_a_row() {
    let dir = scratch("in-a-row");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    // Without waiting for the scans in between.
    for _ in 0..5 {
        lib.add_folder(&s(&m));
        lib.remove_folder(&s(&m));
    }
    wait(&mut lib);
    assert_eq!((lib.folders().len(), lib.count()), (0, 0));
    for _ in 0..5 {
        lib.remove_folder(&s(&m));
        lib.add_folder(&s(&m));
    }
    wait(&mut lib);
    assert_eq!((lib.folders().len(), lib.count()), (1, 7));
    drop(lib);
    let lib = quiet(&dir);
    assert_eq!((lib.folders(), lib.count()), (&[s(&m)][..], 7));
}

#[test]
fn skipped_folders_come_back_when_added() {
    let dir = scratch("skipped");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    lib.exclude_folder(&format!("{}/", s(&m.join("Loose"))));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.excluded_folders()), (5, &[s(&m.join("Loose"))][..]));
    lib.add_folder(&s(&m.join("Loose")));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.excluded_folders().len()), (7, 0));
    assert_eq!(lib.folders(), &[s(&m)]);
}

#[test]
#[cfg(unix)]
fn the_same_folder_through_a_link_is_listed_once() {
    let dir = scratch("link-root");
    let m = music(&dir);
    std::os::unix::fs::symlink(&m, dir.join("Link")).unwrap();
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&dir.join("Link")));
    wait(&mut lib);
    assert_eq!(under(&lib, &dir.join("Link")).len(), 7);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.count(), 7);
    // Without the link's, the folder's own.
    lib.remove_folder(&s(&dir.join("Link")));
    wait(&mut lib);
    assert_eq!((lib.count(), under(&lib, &m).len()), (7, 7));
}

/// What has to follow a track: marked before the folder moves.
struct Marked {
    added: i64,
    song: &'static str,
}

fn mark(lib: &mut Library, root: &Path) -> Marked {
    let song = "Band/Record/02.wav";
    let path = s(&root.join(song));
    lib.set_favorite(&path, true);
    lib.analyze_loudness();
    wait(lib);
    assert!(lib.find(&path).unwrap().rg_analyzed);
    std::thread::sleep(Duration::from_millis(20));
    Marked { added: lib.find(&path).unwrap().added, song }
}

impl Marked {
    fn check(&self, lib: &Library, root: &Path) {
        let path = s(&root.join(self.song));
        let t = lib.find(&path).unwrap_or_else(|| panic!("{path} is not in the library"));
        assert!(lib.is_favorite(&path), "the favourite stayed at the old path");
        assert_eq!(lib.favorite_count(), 1);
        assert_eq!(t.added, self.added, "it counts as just added");
        assert!(t.rg_analyzed, "its loudness has to be measured again");
    }
}

#[test]
fn a_folder_renamed_inside_the_library() {
    let dir = scratch("sub-renamed");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    lib.remove_tracks(&[s(&m.join("Band/Record/03.wav"))]);
    wav(&m.join("Band/Talk/speech.wav"), 1.0, 0.25, &[]);
    lib.exclude_folder(&s(&m.join("Band/Talk")));
    wait(&mut lib);
    assert_eq!(lib.count(), 6);

    fs::rename(m.join("Band"), m.join("The Band")).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 6, "{:?}", under(&lib, &m));
    let t = lib.find(&s(&m.join("The Band/Record/02.wav"))).unwrap();
    assert_eq!(t.added, marked.added);
    assert!(t.rg_analyzed && lib.is_favorite(&t.path));
    assert_eq!(lib.favorite_count(), 1);
    // The track removed by hand and the skipped folder stay out.
    assert_eq!(lib.excluded_folders(), &[s(&m.join("The Band/Talk"))]);
    assert!(!lib.contains(&s(&m.join("The Band/Record/03.wav"))));
    // And after starting again.
    drop(lib);
    let mut lib = library(&dir);
    rescan(&mut lib);
    assert_eq!((lib.count(), lib.favorite_count()), (6, 1));
    assert!(lib.is_favorite(&s(&m.join("The Band/Record/02.wav"))));
}

#[test]
fn a_file_renamed_and_one_moved_to_another_folder() {
    let dir = scratch("file-moved");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    for f in ["Band/Record/01.wav", "Band/Record/02.wav", "Image/disc.cue#2"] {
        lib.set_favorite(&s(&m.join(f)), true);
    }
    fs::rename(m.join("Band/Record/01.wav"), m.join("Band/Record/01 - Song.wav")).unwrap();
    fs::rename(m.join("Band/Record/02.wav"), m.join("Loose/02.wav")).unwrap();
    fs::rename(m.join("Image"), m.join("CD")).unwrap();
    rescan(&mut lib);
    let mut favorites: Vec<String> = lib.favorites().iter().cloned().collect();
    favorites.sort();
    let mut wanted: Vec<String> =
        ["Band/Record/01 - Song.wav", "CD/disc.cue#2", "Loose/02.wav"].iter().map(|f| s(&m.join(f))).collect();
    wanted.sort();
    assert_eq!(favorites, wanted);
    assert_eq!(lib.count(), 7);
}

#[test]
fn a_copy_is_not_a_move() {
    let dir = scratch("copied");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let song = s(&m.join("Band/Record/02.wav"));
    lib.set_favorite(&song, true);
    fs::create_dir_all(m.join("Copy")).unwrap();
    fs::copy(m.join("Band/Record/02.wav"), m.join("Copy/02.wav")).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 8);
    assert_eq!(lib.favorites().iter().collect::<Vec<_>>(), [&song]);
    // A file that is simply deleted: gone, whatever else looks like it.
    fs::remove_file(m.join("Loose/track 2.wav")).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 7);
}

#[test]
fn the_folder_itself_renamed() {
    let dir = scratch("root-renamed");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    let new = dir.join("My songs");
    fs::rename(&m, &new).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.folders(), &[s(&new)], "the folder did not follow its new name");
    assert_eq!((lib.count(), under(&lib, &new).len()), (7, 7));
    marked.check(&lib, &new);
}

#[test]
fn a_folder_above_it_renamed_while_closed() {
    let dir = scratch("above-renamed");
    let m = music(&dir.join("Audio"));
    fs::create_dir_all(dir.join("Pictures")).unwrap();
    let marked;
    {
        let mut lib = quiet(&dir);
        lib.add_folder(&s(&m));
        wait(&mut lib);
        marked = mark(&mut lib, &m);
    }
    fs::rename(dir.join("Audio"), dir.join("Sound")).unwrap();
    let mut lib = quiet(&dir);
    rescan(&mut lib);
    let new = dir.join("Sound/Music");
    assert_eq!(lib.folders(), &[s(&new)]);
    assert_eq!(lib.count(), 7);
    marked.check(&lib, &new);
}

#[test]
fn a_folder_moved_elsewhere_and_added_there() {
    let dir = scratch("root-moved");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    let new = dir.join("Disk/Deep/Songs");
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&m, &new).unwrap();
    // Nobody says where it went: what was known stays.
    rescan(&mut lib);
    assert_eq!((lib.folders(), lib.count()), (&[s(&m)][..], 7));
    // Added where it is now: in the place of the old one, not twice.
    lib.add_folder(&s(&new));
    wait(&mut lib);
    assert_eq!(lib.count(), 7, "each track twice");
    assert_eq!(lib.folders(), &[s(&new)]);
    marked.check(&lib, &new);
}

#[test]
fn renamed_twice_then_moved_and_added() {
    let dir = scratch("root-chain");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    fs::rename(m.join("Band"), m.join("Group")).unwrap();
    rescan(&mut lib);
    let songs = dir.join("Songs");
    fs::rename(&m, &songs).unwrap();
    rescan(&mut lib);
    assert_eq!((lib.folders(), lib.count()), (&[s(&songs)][..], 7));
    let new = dir.join("Disk/Deep/Tunes");
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&songs, &new).unwrap();
    rescan(&mut lib);
    assert_eq!((lib.folders(), lib.count()), (&[s(&songs)][..], 7));
    lib.add_folder(&s(&new));
    wait(&mut lib);
    assert_eq!((lib.folders(), lib.count()), (&[s(&new)][..], 7));
    fs::rename(new.join("Group"), new.join("Band")).unwrap();
    rescan(&mut lib);
    marked.check(&lib, &new);
}

#[test]
fn a_folder_moved_removed_and_added_again() {
    let dir = scratch("root-replaced");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    let new = dir.join("Disk/Deep/Songs");
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&m, &new).unwrap();
    lib.remove_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.count(), 0);
    lib.add_folder(&s(&new));
    wait(&mut lib);
    assert_eq!(lib.count(), 7);
    marked.check(&lib, &new);
}

/// (On Windows a drive takes its letter with it.)
#[test]
#[cfg(unix)]
fn a_drive_that_leaves_an_empty_mount_point() {
    let dir = scratch("mount-point");
    let m = dir.join("Drive");
    fs::create_dir_all(&m).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let files = music(&dir.join("Contents"));
    // "Mounted": the folder replaced by another with the music.
    let point = dir.join("point");
    fs::rename(&m, &point).unwrap();
    fs::rename(&files, &m).unwrap();
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    // Unmounted: the empty folder made long before.
    fs::rename(&m, &files).unwrap();
    fs::rename(&point, &m).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 7, "an unmounted drive emptied the library");
    fs::rename(&m, &point).unwrap();
    fs::rename(&files, &m).unwrap();
    rescan(&mut lib);
    marked.check(&lib, &m);
    // Emptied by hand: nothing left to list.
    for d in ["Band", "Loose", "Image"] {
        fs::remove_dir_all(m.join(d)).unwrap();
    }
    rescan(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (0, 1));
}

#[test]
#[cfg(unix)]
fn a_folder_that_cannot_be_read_for_a_while() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("no-permission");
    let m = music(&dir);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    fs::set_permissions(&m, fs::Permissions::from_mode(0o000)).unwrap();
    let blocked = fs::read_dir(&m).is_err(); // (root reads everything)
    rescan(&mut lib);
    let n = lib.count();
    fs::set_permissions(&m, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!blocked || n == 7, "{n} tracks left");
    rescan(&mut lib);
    assert_eq!(lib.count(), 7);
}

#[test]
fn watching_starts_without_the_scan_at_start() {
    let dir = scratch("watch-at-start");
    let m = music(&dir);
    {
        let mut lib = library(&dir);
        lib.add_folder(&s(&m));
        wait(&mut lib);
    }
    config(&dir, "rescanOnStartup=false\nwatchFolders=true\n");
    let mut lib = library(&dir);
    until(&mut lib, 5, "the watch", |l| l.watched_dirs().len() == 5);
    wav(&m.join("Band/Record/04.wav"), 1.0, 0.25, &[]);
    until(&mut lib, 8, "a new file with the scan at start off", |l| l.count() == 8);
}

#[test]
#[cfg(unix)] // (Windows refuses to rename a watched folder)
fn watching_a_folder_that_goes_and_comes_back() {
    let dir = scratch("watch-return");
    let m = music(&dir.join("Home"));
    let mut lib = library(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert!(!lib.watched_dirs().is_empty());
    // Moved out of sight: it stays known, and nothing is left to watch.
    fs::create_dir_all(dir.join("Away/Far")).unwrap();
    fs::rename(&m, dir.join("Away/Far/Music")).unwrap();
    until(&mut lib, 8, "the folder's going", |l| !l.busy() && l.watched_dirs().is_empty());
    assert_eq!(lib.count(), 7);
    wav(&dir.join("Away/Far/Music/Loose/new.wav"), 1.0, 0.25, &[]);
    fs::rename(dir.join("Away/Far/Music"), &m).unwrap();
    until(&mut lib, 12, "its return", |l| l.count() == 8);
    // Watched again.
    wav(&m.join("Loose/newer.wav"), 1.0, 0.25, &[]);
    until(&mut lib, 8, "a file after its return", |l| l.count() == 9);
    // Renamed with the app open: it follows.
    fs::rename(&m, dir.join("Home/Songs")).unwrap();
    until(&mut lib, 8, "its new name", |l| l.folders() == [s(&dir.join("Home/Songs"))]);
    wav(&dir.join("Home/Songs/newest.wav"), 1.0, 0.25, &[]);
    until(&mut lib, 8, "a file after its new name", |l| l.count() == 10);
}

#[test]
#[cfg(unix)]
fn watching_a_drive_mounted_over_the_folder() {
    let dir = scratch("watch-mount");
    let m = dir.join("Drive");
    fs::create_dir_all(&m).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let files = music(&dir.join("Contents"));
    let point = dir.join("point");
    let swap = |from: &Path, to: &Path| fs::rename(from, to).unwrap();
    swap(&m, &point);
    swap(&files, &m);
    let mut lib = library(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    // (Renamed in one go, as a mount: no moment without the folder.)
    swap(&m, &files);
    swap(&point, &m);
    until(&mut lib, 10, "unmounted", |l| !l.busy() && l.away() == [s(&m)]);
    assert_eq!(lib.count(), 7);
    wav(&files.join("Loose/new.wav"), 1.0, 0.25, &[]);
    swap(&m, &point);
    swap(&files, &m);
    until(&mut lib, 12, "mounted again", |l| l.count() == 8 && l.away().is_empty());
    wav(&m.join("Loose/newer.wav"), 1.0, 0.25, &[]);
    until(&mut lib, 8, "a file after that", |l| l.count() == 9);
}

#[test]
#[cfg(unix)]
fn another_folder_put_in_its_place() {
    let dir = scratch("watch-swapped");
    let m = music(&dir);
    let mut lib = library(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    // "Loose" set aside and another one, with the same name, in its place:
    // the new one is watched.
    let other = dir.join("Other/Loose");
    wav(&other.join("a.wav"), 1.0, 0.25, &[]);
    fs::rename(m.join("Loose"), dir.join("Old loose")).unwrap();
    fs::rename(&other, m.join("Loose")).unwrap();
    until(&mut lib, 8, "the other folder", |l| !l.busy() && l.contains(&s(&m.join("Loose/a.wav"))));
    assert_eq!(lib.count(), 6);
    wav(&m.join("Loose/b.wav"), 1.0, 0.25, &[]);
    until(&mut lib, 8, "a file in it", |l| l.count() == 7);
}

#[test]
#[cfg(unix)]
fn a_drive_inside_the_library() {
    let dir = scratch("inner-drive");
    let m = music(&dir);
    // Through a link to a drive that is not connected…
    wav(&dir.join("Mounts/Usb/Music/on the drive.wav"), 1.0, 0.25, &[]);
    std::os::unix::fs::symlink("../Mounts/Usb/Music", m.join("Usb")).unwrap();
    // …and mounted right in the folder.
    fs::create_dir_all(m.join("Card")).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    wav(&dir.join("Card/on the card.wav"), 1.0, 0.25, &[]);
    fs::rename(m.join("Card"), dir.join("point")).unwrap();
    fs::rename(dir.join("Card"), m.join("Card")).unwrap();
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.count(), 9);
    fs::rename(dir.join("Mounts/Usb"), dir.join("unplugged")).unwrap();
    fs::rename(m.join("Card"), dir.join("Card")).unwrap();
    fs::rename(dir.join("point"), m.join("Card")).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 9, "{:?}", under(&lib, &m));
    assert_eq!(lib.away().len(), 2);
    // A link to something deleted (its place is there): gone.
    fs::create_dir_all(dir.join("Mounts/Other")).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 8);
}

#[test]
fn moved_from_one_library_folder_to_another() {
    let dir = scratch("between");
    let m = music(&dir);
    let other = dir.join("Other");
    wav(&other.join("x.wav"), 1.0, 0.3, &[]);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    lib.add_folder(&s(&other));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    fs::rename(m.join("Band"), other.join("Band")).unwrap();
    rescan(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (8, 2));
    marked.check(&lib, &other);
    assert_eq!(lib.moved_to(&s(&m.join("Band/Record/02.wav"))), Some(s(&other.join("Band/Record/02.wav"))));
    assert_eq!(lib.moved_to(&s(&m.join("Band"))), Some(s(&other.join("Band"))), "folders too");
    assert_eq!(lib.moved_to(&s(&m.join("Loose/track 2.wav"))), None);
    // And back.
    fs::rename(other.join("Band"), m.join("Band")).unwrap();
    rescan(&mut lib);
    marked.check(&lib, &m);
}

#[test]
fn a_backup_does_not_take_the_place_of_a_drive_that_is_away() {
    let dir = scratch("backup");
    // The only thing in "Mounts" is the drive: its place is empty without it.
    let m = music(&dir.join("Mounts"));
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    let marked = mark(&mut lib, &m);
    let backup = music(&dir.join("Backup"));
    fs::rename(&m, dir.join("unplugged")).unwrap();
    lib.add_folder(&s(&backup));
    wait(&mut lib);
    assert_eq!(lib.folders(), &[s(&m), s(&backup)]);
    assert_eq!(lib.count(), 14);
    assert_eq!(lib.away(), &[s(&m)]);
    fs::rename(dir.join("unplugged"), &m).unwrap();
    rescan(&mut lib);
    assert_eq!(lib.count(), 14);
    marked.check(&lib, &m);
}

#[test]
fn a_big_folder_renamed_is_quick() {
    // 3000 tracks of the same size and names that repeat ("01.wav" in every
    // album), the worst case for telling which is which.
    let dir = scratch("big-rename");
    let m = dir.join("Music");
    let one = dir.join("one.wav");
    wav(&one, 0.05, 0.25, &[]);
    for album in 0..300 {
        let a = m.join(format!("Artist {}/Album {album:03}", album % 40));
        fs::create_dir_all(&a).unwrap();
        for n in 1..=10 {
            fs::copy(&one, a.join(format!("{n:02}.wav"))).unwrap();
        }
    }
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert_eq!(lib.count(), 3000);
    let song = "Artist 7/Album 247/05.wav";
    lib.set_favorite(&s(&m.join(song)), true);
    fs::rename(&m, dir.join("Songs")).unwrap();
    let start = Instant::now();
    rescan(&mut lib);
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    eprintln!("3000 tracks followed in {:?}", start.elapsed());
    assert_eq!(lib.count(), 3000);
    assert_eq!(lib.favorites().iter().collect::<Vec<_>>(), [&s(&dir.join("Songs").join(song))]);
}

#[test]
fn taken_out_whatever_it_was_there_for() {
    let dir = scratch("taken-out");
    let m = music(&dir);
    let loose = dir.join("Downloads");
    wav(&loose.join("one.wav"), 1.0, 0.25, &[]);
    wav(&loose.join("Sub/two.wav"), 1.0, 0.25, &[]);
    let mut lib = quiet(&dir);
    lib.add_folder(&s(&m));
    lib.add_urls(&[s(&loose.join("one.wav")), s(&loose.join("Sub/two.wav"))]);
    wait(&mut lib);
    assert_eq!(lib.count(), 9);
    // A folder with files added one by one: it is not a library folder.
    lib.take_out(&s(&loose));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.folders().len(), lib.excluded_folders().len()), (7, 1, 0));
    // One inside a library folder: skipped.
    lib.take_out(&s(&m.join("Loose")));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.excluded_folders()), (5, &[s(&m.join("Loose"))][..]));
    // The library folder itself, with a file added before the folder was.
    lib.take_out(&s(&m));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (0, 0));
    lib.add_urls(&[s(&m.join("Band/Record/01.wav"))]);
    lib.add_folder(&s(&m));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (7, 1));
    lib.take_out(&s(&m));
    wait(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (0, 0));
    drop(lib);
    let mut lib = quiet(&dir);
    rescan(&mut lib);
    assert_eq!((lib.count(), lib.folders().len()), (0, 0), "back after starting again");
}
