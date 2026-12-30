//! MPRIS 2 (`org.mpris.MediaPlayer2`) on the session bus:
//! GNOME's media widget and lock screen, KDE's task-manager tooltips,
//! Dash-to-Panel/Dock, media keys and `playerctl` all control Sonkore
//! through it. Also the single instance: a second launch hands its files
//! (or a quick action) to the running one.
//!
//! The app owns an [`Mpris`] handle: it pushes the player's state with
//! [`Mpris::update`] (a plain struct, compared with the last one to send the
//! desktop only what changed) and receives what the desktop asks for as
//! [`Command`]s through a callback. Nothing on the D-Bus side runs on the
//! caller's thread: a worker thread owns the connection, and the
//! bus answers the desktop on a thread of its own.

use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Instant;

use axiokyn_base::bus::{self, Error, Interface, To, Value};
use sonkore_core::sha1;

use crate::bus::{Bus, take_off};
use crate::portal;
use crate::url::{absolute, file_url, is_local_file};

pub const SERVICE: &str = "org.mpris.MediaPlayer2.sonkore";
pub const PATH: &str = "/org/mpris/MediaPlayer2";
pub const ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
pub const IDENTITY: &str = "Sonkore";
pub const DESKTOP_ENTRY: &str = "com.axiokyn.Sonkore";
pub const URI_SCHEMES: [&str; 1] = ["file"];
pub const MIME_TYPES: [&str; 5] = ["audio/flac", "audio/x-flac", "audio/mpeg", "audio/wav", "audio/x-wav"];
/// `mpris:trackid` with nothing loaded.
pub const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// The name taken when [`SERVICE`] belongs to another process.
pub fn instance_name(pid: u32) -> String {
    format!("{SERVICE}.instance{pid}")
}

/// `mpris:trackid` of the n-th track loaded.
pub fn track_id_path(n: u64) -> String {
    format!("/org/sonkore/track/{n}")
}

pub use crate::media::{
    Command, PlaybackStatus, PlayerState, Repeat, TrackInfo, loop_status, player_command, repeat_from_loop_status,
    seek_command, set_position_command,
};

/// The `Metadata` map for a track (`track_id` numbers `mpris:trackid`).
pub fn build_metadata(track: Option<&TrackInfo>, track_id: u64) -> Value {
    let Some(t) = track else {
        return Value::map([("mpris:trackid", Value::path(NO_TRACK))]);
    };
    let mut all = vec![
        ("mpris:trackid", Value::path(&track_id_path(track_id))),
        ("mpris:length", ((t.duration * 1e6) as i64).into()),
        ("xesam:title", t.title.clone().into()),
        ("xesam:album", t.album.clone().into()),
        ("xesam:artist", Value::texts([&*t.artist])),
    ];
    if !t.album_artist.is_empty() {
        all.push(("xesam:albumArtist", Value::texts([&*t.album_artist])));
    }
    if t.track_no > 0 {
        all.push(("xesam:trackNumber", (t.track_no as i32).into()));
    }
    if !t.genre.is_empty() {
        all.push(("xesam:genre", Value::texts([&*t.genre])));
    }
    all.push(("xesam:url", file_url(&t.path).into()));
    if let Some(art) = t.art_url.as_ref().filter(|a| !a.is_empty()) {
        all.push(("mpris:artUrl", art.clone().into()));
    }
    Value::map(all)
}

/// `mpris:artUrl` for an embedded cover: written once to
/// `<cache_dir>/mpris/<sha1 prefix>.png|jpg` (the names earlier versions
/// used) so the desktop can read it.
pub fn cached_cover_url(image: &[u8], cache_dir: &Path) -> Option<String> {
    if image.is_empty() {
        return None;
    }
    let dir = cache_dir.join("mpris");
    std::fs::create_dir_all(&dir).ok()?;
    let ext = if image.starts_with(b"\x89PNG") { "png" } else { "jpg" };
    let hash = sha1::hex(image);
    let file = dir.join(format!("{}.{ext}", &hash[..16]));
    if !file.exists() {
        std::fs::write(&file, image).ok()?;
    }
    Some(file_url(&file))
}

const ROOT: To = To { name: SERVICE, path: PATH, interface: ROOT_INTERFACE };
const PLAYER: To = To { name: SERVICE, path: PATH, interface: PLAYER_INTERFACE };

/// Sends files to an already running instance (OpenUri each, then Raise);
/// true if one answered.
pub fn forward_files<P: AsRef<Path>>(bus: &Bus, paths: &[P]) -> bool {
    let Some(conn) = running_instance(bus) else {
        return false;
    };
    for p in paths {
        let _ = conn.call(PLAYER, "OpenUri", vec![file_url(&absolute(p.as_ref())).into()]);
    }
    let _ = conn.call(ROOT, "Raise", vec![]);
    true
}

/// Calls a Player method (PlayPause, Next…) on a running instance; true if
/// one answered.
pub fn send_command(bus: &Bus, method: &str) -> bool {
    running_instance(bus).is_some_and(|conn| conn.call(PLAYER, method, vec![]).is_ok())
}

fn running_instance(bus: &Bus) -> Option<bus::Bus> {
    let conn = bus.connect().ok()?;
    conn.has(SERVICE).then_some(conn)
}

// --- The service -------------------------------------------------------------

type CommandFn = Box<dyn Fn(Command) + Send + Sync>;

struct Shared {
    state: PlayerState,
    /// When `state.position` was true.
    stamp: Instant,
    track_id: u64,
}

impl Shared {
    fn position(&self) -> f64 {
        let s = &self.state;
        let mut pos = s.position;
        if s.status == PlaybackStatus::Playing {
            pos += self.stamp.elapsed().as_secs_f64();
            if s.duration > 0.0 {
                pos = pos.min(s.duration);
            }
        }
        pos.max(0.0)
    }

    fn metadata(&self) -> Value {
        build_metadata(self.state.track.as_ref(), self.track_id)
    }

    fn current_track_id(&self) -> String {
        if self.state.track.is_some() { track_id_path(self.track_id) } else { NO_TRACK.to_string() }
    }
}

struct Ctx {
    shared: Mutex<Shared>,
    on_command: CommandFn,
}

impl Ctx {
    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, command: Command) {
        (self.on_command)(command);
    }
}

/// The Player properties that changed from `old` to `new` (Position is
/// never announced: clients read it, and follow Seeked).
pub fn changed_properties(old: &PlayerState, new: &PlayerState) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut add = |name: &'static str| {
        if !out.contains(&name) {
            out.push(name);
        }
    };
    if old.status != new.status {
        add("PlaybackStatus");
    }
    if old.repeat != new.repeat {
        add("LoopStatus");
    }
    if old.shuffle != new.shuffle {
        add("Shuffle");
    }
    if old.volume != new.volume {
        add("Volume");
    }
    if old.track != new.track {
        for p in ["Metadata", "CanGoNext", "CanGoPrevious", "CanPlay", "CanSeek"] {
            add(p);
        }
    }
    if old.has_queue != new.has_queue {
        for p in ["CanGoNext", "CanGoPrevious", "CanPlay"] {
            add(p);
        }
    }
    if (old.duration > 0.0) != (new.duration > 0.0) {
        add("CanSeek");
    }
    out
}

fn property_value(name: &str, s: &Shared) -> Option<Value> {
    let st = &s.state;
    Some(match name {
        "PlaybackStatus" => st.status.as_str().into(),
        "LoopStatus" => loop_status(st.repeat).into(),
        "Shuffle" => st.shuffle.into(),
        "Volume" => st.volume.into(),
        "Metadata" => s.metadata(),
        "CanGoNext" | "CanGoPrevious" | "CanPlay" => st.has_queue.into(),
        "CanSeek" => (st.duration > 0.0).into(),
        _ => return None,
    })
}

enum Msg {
    Enable(bool),
    Notify(Vec<&'static str>),
    Seeked(i64),
    Flush(mpsc::Sender<()>),
    Stop,
}

/// The MPRIS service. Created off the bus; [`Mpris::set_enabled`] puts it
/// on (Settings › System: off, the desktop no longer sees the player and a
/// second launch cannot hand files over).
pub struct Mpris {
    ctx: Arc<Ctx>,
    tx: mpsc::Sender<Msg>,
    status: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
    /// What set_enabled last asked for (on the bus or not, whether one is there).
    wanted: std::sync::atomic::AtomicBool,
}

impl Mpris {
    pub fn new(bus: Bus, on_command: impl Fn(Command) + Send + Sync + 'static) -> Mpris {
        let ctx = Arc::new(Ctx {
            shared: Mutex::new(Shared { state: PlayerState::default(), stamp: Instant::now(), track_id: 0 }),
            on_command: Box::new(on_command),
        });
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(None));
        let worker = {
            let ctx = Arc::clone(&ctx);
            let status = Arc::clone(&status);
            let tx = tx.clone();
            std::thread::Builder::new()
                .name("sonkore-mpris".into())
                .spawn(move || Worker { bus, ctx, tx, status, conn: None }.run(rx))
                .ok()
        };
        Mpris { ctx, tx, status, worker, wanted: std::sync::atomic::AtomicBool::new(false) }
    }

    /// On the session bus or not. Returns at once; [`Mpris::flush`] waits.
    pub fn set_enabled(&self, on: bool) {
        self.wanted.store(on, std::sync::atomic::Ordering::Relaxed);
        let _ = self.tx.send(Msg::Enable(on));
    }

    /// What [`Mpris::set_enabled`] last asked for.
    pub fn enabled(&self) -> bool {
        self.wanted.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Waits until everything sent before has reached the bus.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Msg::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// The bus name held (`org.mpris.MediaPlayer2.sonkore` or
    /// `….instance<pid>`; empty on a peer-to-peer connection), None when off
    /// the bus.
    pub fn service_name(&self) -> Option<String> {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn is_registered(&self) -> bool {
        self.service_name().is_some()
    }

    /// The player's state now. A new track (any change in `track`) gets a
    /// new `mpris:trackid`; the desktop hears what changed.
    pub fn update(&self, state: PlayerState) {
        let changed = {
            let mut s = self.ctx.shared();
            let changed = changed_properties(&s.state, &state);
            if s.state.track != state.track && state.track.is_some() {
                s.track_id += 1;
            }
            s.state = state;
            s.stamp = Instant::now();
            changed
        };
        if !changed.is_empty() {
            let _ = self.tx.send(Msg::Notify(changed));
        }
    }

    /// The player jumped to `position` (seconds): sends Seeked.
    pub fn seeked(&self, position: f64) {
        {
            let mut s = self.ctx.shared();
            s.state.position = position;
            s.stamp = Instant::now();
        }
        let _ = self.tx.send(Msg::Seeked((position * 1e6) as i64));
    }

    pub fn state(&self) -> PlayerState {
        self.ctx.shared().state.clone()
    }

    /// The `Metadata` map as the desktop reads it now.
    pub fn metadata(&self) -> Value {
        self.ctx.shared().metadata()
    }

    /// `mpris:trackid` now.
    pub fn track_id(&self) -> String {
        self.ctx.shared().current_track_id()
    }
}

impl Drop for Mpris {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

struct Worker {
    bus: Bus,
    ctx: Arc<Ctx>,
    /// Its own: what others change on the bus is announced from here.
    tx: mpsc::Sender<Msg>,
    status: Arc<Mutex<Option<String>>>,
    /// Open while on the bus.
    conn: Option<bus::Bus>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Msg>) {
        while let Ok(msg) = rx.recv() {
            match msg {
                Msg::Enable(true) => self.register(),
                Msg::Enable(false) => self.unregister(),
                Msg::Notify(names) => self.notify(&names),
                Msg::Seeked(us) => self.emit_seeked(us),
                Msg::Flush(done) => {
                    let _ = done.send(());
                }
                Msg::Stop => break,
            }
        }
        self.unregister();
    }

    fn set_status(&self, name: Option<String>) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    fn register(&mut self) {
        if self.conn.is_some() {
            return;
        }
        let Ok(conn) = self.bus.connect() else { return };
        conn.serve_interfaces(PATH, [root(&self.ctx), player(&self.ctx, &self.tx)]);
        let name = if conn.name().is_some() {
            let instance = instance_name(std::process::id());
            let take = |name: &str| conn.take(name) == Ok(true);
            if take(SERVICE) {
                SERVICE.to_string()
            } else if take(&instance) {
                instance
            } else {
                return;
            }
        } else {
            String::new()
        };
        self.conn = Some(conn);
        self.set_status(Some(name));
    }

    /// Its name and what it serves go with the connection.
    fn unregister(&mut self) {
        self.set_status(None);
        if let Some(conn) = self.conn.take()
            && let Bus::Connection(_) = self.bus
        {
            take_off(&conn, PATH);
        }
    }

    fn notify(&self, names: &[&'static str]) {
        let Some(conn) = &self.conn else {
            return;
        };
        let changed: Vec<(&str, Value)> = {
            let s = self.ctx.shared();
            names.iter().filter_map(|&n| property_value(n, &s).map(|v| (n, v))).collect()
        };
        if changed.is_empty() {
            return;
        }
        let body = vec![PLAYER_INTERFACE.into(), Value::map(changed), Value::texts::<&str>([])];
        let _ = conn.signal(PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", body);
    }

    fn emit_seeked(&self, us: i64) {
        if let Some(conn) = &self.conn {
            let _ = conn.signal(PATH, PLAYER_INTERFACE, "Seeked", vec![us.into()]);
        }
    }
}

// --- org.mpris.MediaPlayer2 ---------------------------------------------------

fn root(ctx: &Arc<Ctx>) -> Interface {
    let command = |c: Command| {
        let ctx = Arc::clone(ctx);
        move |_: &bus::Message| {
            ctx.send(c.clone());
            Ok(vec![])
        }
    };
    Interface::new(ROOT_INTERFACE)
        .method("Raise", "", "", command(Command::Raise))
        .method("Quit", "", "", command(Command::Quit))
        .property("CanQuit", || true.into())
        .property("CanRaise", || true.into())
        .property("CanSetFullscreen", || false.into())
        .property("Fullscreen", || false.into())
        .property("HasTrackList", || false.into())
        .property("Identity", || IDENTITY.into())
        .property("DesktopEntry", || DESKTOP_ENTRY.into())
        .property("SupportedUriSchemes", || Value::texts(URI_SCHEMES))
        .property("SupportedMimeTypes", || Value::texts(MIME_TYPES))
}

// --- org.mpris.MediaPlayer2.Player --------------------------------------------

fn player(ctx: &Arc<Ctx>, tx: &mpsc::Sender<Msg>) -> Interface {
    type Asked = fn(&Ctx, &bus::Message) -> Result<(), Error>;
    let with = |f: Asked| {
        let ctx = Arc::clone(ctx);
        move |m: &bus::Message| f(&ctx, m).map(|()| vec![])
    };
    // As the state has it now.
    let now = |name: &'static str| {
        let ctx = Arc::clone(ctx);
        move || property_value(name, &ctx.shared()).expect("a property of the player")
    };
    // The writable properties take the value at once, so the answer and what
    // is announced show it; the app's next update agrees.
    let set = |name: &'static str, f: fn(&Ctx, &Value)| {
        let (ctx, tx) = (Arc::clone(ctx), Mutex::new(tx.clone()));
        move |v: &Value| {
            f(&ctx, v);
            let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Msg::Notify(vec![name]));
        }
    };
    let position = {
        let ctx = Arc::clone(ctx);
        move || ((ctx.shared().position() * 1e6) as i64).into()
    };
    let command = |c: Command| {
        let ctx = Arc::clone(ctx);
        move |_: &bus::Message| {
            ctx.send(c.clone());
            Ok(vec![])
        }
    };
    Interface::new(PLAYER_INTERFACE)
        .method("Next", "", "", command(Command::Next))
        .method("Previous", "", "", command(Command::Previous))
        .method("Pause", "", "", command(Command::Pause))
        .method("PlayPause", "", "", command(Command::PlayPause))
        .method("Stop", "", "", command(Command::Stop))
        .method("Play", "", "", command(Command::Play))
        .method("Seek", "x", "", with(seek))
        .method("SetPosition", "ox", "", with(set_position))
        .method("OpenUri", "s", "", with(open_uri))
        .signal("Seeked", "x")
        .property("PlaybackStatus", now("PlaybackStatus"))
        .settable(
            "LoopStatus",
            now("LoopStatus"),
            set("LoopStatus", |ctx, v| {
                let repeat = repeat_from_loop_status(v.text().unwrap_or_default());
                ctx.shared().state.repeat = repeat;
                ctx.send(Command::SetRepeat(repeat));
            }),
        )
        .settable("Rate", || 1.0.into(), |_| {})
        .settable(
            "Shuffle",
            now("Shuffle"),
            set("Shuffle", |ctx, v| {
                let on = v.bool() == Some(true);
                ctx.shared().state.shuffle = on;
                ctx.send(Command::SetShuffle(on));
            }),
        )
        .property("Metadata", now("Metadata"))
        .settable(
            "Volume",
            now("Volume"),
            set("Volume", |ctx, v| {
                let volume = v.float().filter(|v| !v.is_nan()).unwrap_or(0.0).clamp(0.0, 1.0);
                ctx.shared().state.volume = volume;
                ctx.send(Command::SetVolume(volume));
            }),
        )
        .property("Position", position)
        .property("MinimumRate", || 1.0.into())
        .property("MaximumRate", || 1.0.into())
        .property("CanGoNext", now("CanGoNext"))
        .property("CanGoPrevious", now("CanGoPrevious"))
        .property("CanPlay", now("CanPlay"))
        .property("CanPause", || true.into())
        .property("CanSeek", now("CanSeek"))
        .property("CanControl", || true.into())
}

fn seek(ctx: &Ctx, m: &bus::Message) -> Result<(), Error> {
    let command = {
        let s = ctx.shared();
        seek_command(s.position(), s.state.duration, m.int(0))
    };
    ctx.send(command);
    Ok(())
}

fn set_position(ctx: &Ctx, m: &bus::Message) -> Result<(), Error> {
    let command = {
        let s = ctx.shared();
        if m.text(0) != s.current_track_id() {
            return Ok(()); // stale request for a previous track
        }
        set_position_command(m.int(1) as f64 / 1e6, s.state.duration)
    };
    if let Some(command) = command {
        ctx.send(command);
    }
    Ok(())
}

fn open_uri(ctx: &Ctx, m: &bus::Message) -> Result<(), Error> {
    let uri = m.text(0);
    let path = if is_local_file(uri) { portal::local_path(uri) } else { uri.to_string() };
    ctx.send(Command::Open(path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn track() -> TrackInfo {
        TrackInfo {
            path: PathBuf::from("/music/A B/01 x.flac"),
            title: "Title".into(),
            album: "Album".into(),
            artist: "Artist".into(),
            album_artist: String::new(),
            track_no: 3,
            genre: "Jazz".into(),
            duration: 61.5,
            art_url: Some("file:///c/a.jpg".into()),
        }
    }

    #[test]
    fn loop_status_maps_both_ways() {
        for r in [Repeat::Off, Repeat::All, Repeat::One] {
            assert_eq!(repeat_from_loop_status(loop_status(r)), r);
        }
        assert_eq!(loop_status(Repeat::All), "Playlist");
        assert_eq!(loop_status(Repeat::One), "Track");
        assert_eq!(loop_status(Repeat::Off), "None");
        assert_eq!(repeat_from_loop_status("bogus"), Repeat::Off);
    }

    #[test]
    fn status_strings() {
        assert_eq!(PlaybackStatus::from_player(true, true).as_str(), "Playing");
        assert_eq!(PlaybackStatus::from_player(false, true).as_str(), "Paused");
        assert_eq!(PlaybackStatus::from_player(false, false).as_str(), "Stopped");
    }

    #[test]
    fn metadata_of_a_track() {
        let len = |m: &Value| if let Value::Map(of, all) = m { (of.clone(), all.len()) } else { panic!("{m:?}") };
        let m = build_metadata(Some(&track()), 7);
        assert_eq!(m.get("mpris:trackid"), Some(&Value::path("/org/sonkore/track/7")));
        assert_eq!(m.get("mpris:length"), Some(&61_500_000i64.into()));
        assert_eq!(m.get("xesam:title"), Some(&"Title".into()));
        assert_eq!(m.get("xesam:album"), Some(&"Album".into()));
        assert_eq!(m.get("xesam:artist"), Some(&Value::texts(["Artist"])));
        assert_eq!(m.get("xesam:albumArtist"), None);
        assert_eq!(m.get("xesam:trackNumber"), Some(&3i32.into()));
        assert_eq!(m.get("xesam:genre"), Some(&Value::texts(["Jazz"])));
        assert_eq!(m.get("xesam:url"), Some(&"file:///music/A%20B/01%20x.flac".into()));
        assert_eq!(m.get("mpris:artUrl"), Some(&"file:///c/a.jpg".into()));
        assert_eq!(len(&m), ("sv".to_string(), 9));

        let mut bare = TrackInfo { path: "/a.mp3".into(), ..Default::default() };
        bare.album_artist = "VA".into();
        let m = build_metadata(Some(&bare), 1);
        for without in ["xesam:trackNumber", "xesam:genre", "mpris:artUrl"] {
            assert_eq!(m.get(without), None);
        }
        assert!(m.get("xesam:albumArtist").is_some());

        let none = build_metadata(None, 9);
        assert_eq!(none, Value::map([("mpris:trackid", Value::path(NO_TRACK))]));
    }

    #[test]
    fn seek_past_the_end_goes_next() {
        assert_eq!(seek_command(10.0, 60.0, 5_000_000), Command::SeekTo(15.0));
        assert_eq!(seek_command(10.0, 60.0, -20_000_000), Command::SeekTo(0.0));
        assert_eq!(seek_command(58.0, 60.0, 2_000_000), Command::Next);
        // Length unknown (0): a seek, never the next track.
        assert_eq!(seek_command(10.0, 0.0, 5_000_000), Command::SeekTo(15.0));
        assert_eq!(set_position_command(30.0, 60.0), Some(Command::SeekTo(30.0)));
        assert_eq!(set_position_command(-1.0, 60.0), None);
        assert_eq!(set_position_command(61.0, 60.0), None);
        assert_eq!(set_position_command(30.0, 0.0), Some(Command::SeekTo(30.0)));
    }

    #[test]
    fn changes_announced() {
        let a = PlayerState::default();
        let mut b = a.clone();
        b.position = 12.0;
        assert!(changed_properties(&a, &b).is_empty());
        b.status = PlaybackStatus::Playing;
        b.volume = 0.5;
        assert_eq!(changed_properties(&a, &b), ["PlaybackStatus", "Volume"]);
        let mut c = a.clone();
        c.track = Some(track());
        c.has_queue = true;
        assert_eq!(changed_properties(&a, &c), ["Metadata", "CanGoNext", "CanGoPrevious", "CanPlay", "CanSeek"]);
        let mut d = a.clone();
        d.duration = 3.0;
        assert_eq!(changed_properties(&a, &d), ["CanSeek"]);
    }

    #[test]
    fn quick_actions() {
        assert_eq!(player_command(&["--play-pause"]), Some("PlayPause"));
        assert_eq!(player_command(&["x.flac", "--next"]), Some("Next"));
        assert_eq!(player_command(&["--previous"]), Some("Previous"));
        assert_eq!(player_command(&["x.flac"]), None);
    }

    #[test]
    fn track_ids_follow_new_tracks() {
        let m = Mpris::new(Bus::Address("unix:path=/nonexistent/sonkore-test".into()), |_| {});
        assert_eq!(m.track_id(), NO_TRACK);
        let mut s = PlayerState { track: Some(track()), ..Default::default() };
        m.update(s.clone());
        assert_eq!(m.track_id(), "/org/sonkore/track/1");
        s.position = 3.0;
        m.update(s.clone());
        assert_eq!(m.track_id(), "/org/sonkore/track/1");
        s.track.as_mut().unwrap().title = "Other".into();
        m.update(s);
        assert_eq!(m.track_id(), "/org/sonkore/track/2");
        // No bus there: enabling fails quietly.
        m.set_enabled(true);
        m.flush();
        assert!(!m.is_registered());
    }

    #[test]
    fn cover_cache_names() {
        let dir = std::env::temp_dir().join(format!("sonkore-platform-test-{}", std::process::id()));
        let png = b"\x89PNG\r\n\x1a\nrest";
        let url = cached_cover_url(png, &dir).unwrap();
        let hash = &sha1::hex(png)[..16];
        assert!(url.ends_with(&format!("/mpris/{hash}.png")), "{url}");
        assert!(cached_cover_url(b"\xff\xd8jpeg", &dir).unwrap().ends_with(".jpg"));
        assert_eq!(cached_cover_url(b"", &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
