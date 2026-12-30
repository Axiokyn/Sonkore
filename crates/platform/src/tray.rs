//! The tray icon on Linux: a StatusNotifierItem (`org.kde.StatusNotifierItem`)
//! registered with `org.kde.StatusNotifierWatcher`, with its menu exported as
//! `com.canonical.dbusmenu`. KDE Plasma, GNOME's AppIndicator extension,
//! waybar, XFCE's and LXQt's panels all read it.
//!
//! The menu, in order: Play/Pause (its text follows the player), Next,
//! Previous, a separator, Sonkore (raise the window) and Quit. A left click
//! on the icon is [`TrayCommand::Activate`]; the app toggles the window.
//!
//! What the panel asks for arrives as [`TrayCommand`]s on a D-Bus thread:
//! through a channel ([`Tray::start`]) or a callback ([`Tray::start_with`]),
//! for the app to act on from its own (UI) thread. Dropping the [`Tray`]
//! takes the icon off the panel.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak, mpsc};
use std::time::Duration;

use axiokyn_base::bus::{self, Error, Interface, Message, Signals, To, Value};
use axiokyn_base::png;

use crate::bus::{Bus, take_off};

pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const THE_WATCHER: To = To { name: WATCHER, path: WATCHER_PATH, interface: WATCHER };
pub const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
/// Where a tray icon's menu is exported.
pub const MENU_PATH: &str = "/MenuBar";
/// The icon by name, from the theme (the desktop entry's `Icon=`).
pub const ICON_NAME: &str = "com.axiokyn.Sonkore";
/// The item's `Id` (the application name) and `Title` (its display name).
pub const ID: &str = "sonkore";
pub const TITLE: &str = "Sonkore";

/// The menu's item ids (0 is the root).
pub mod item {
    pub const ROOT: i32 = 0;
    pub const PLAY: i32 = 1;
    pub const NEXT: i32 = 2;
    pub const PREVIOUS: i32 = 3;
    pub const SEPARATOR: i32 = 4;
    pub const RAISE: i32 = 5;
    pub const QUIT: i32 = 6;
    /// The root's children, in order.
    pub const ALL: [i32; 6] = [PLAY, NEXT, PREVIOUS, SEPARATOR, RAISE, QUIT];
}

/// The bus name an item takes: `org.kde.StatusNotifierItem-<pid>-<n>`
/// (`n` counts the tray icons the process has made, from 1).
pub fn item_service_name(pid: u32, n: u32) -> String {
    format!("{ITEM_INTERFACE}-{pid}-{n}")
}

pub use crate::media::{TrayCommand, TrayLabels};

/// A dbusmenu label for plain text: `_` marks an access key there, so a
/// literal one is doubled.
pub fn menu_label(text: &str) -> String {
    text.replace('_', "__")
}

/// SNI pixmaps: (width, height, ARGB32 in network byte order).
pub type Pixmap = (i32, i32, Vec<u8>);

/// The app icon as SNI pixmaps, 16 to 64 px (only the sizes up to 64, to
/// save D-Bus bandwidth; the panel scales the closest one).
pub fn icon_pixmaps() -> &'static [Pixmap] {
    static PIXMAPS: OnceLock<Vec<Pixmap>> = OnceLock::new();
    PIXMAPS.get_or_init(|| {
        const PNGS: [&[u8]; 6] = [
            include_bytes!("../../../packaging/icons/png/16.png"),
            include_bytes!("../../../packaging/icons/png/22.png"),
            include_bytes!("../../../packaging/icons/png/24.png"),
            include_bytes!("../../../packaging/icons/png/32.png"),
            include_bytes!("../../../packaging/icons/png/48.png"),
            include_bytes!("../../../packaging/icons/png/64.png"),
        ];
        PNGS.iter().filter_map(|png| argb_pixmap(png)).collect()
    })
}

/// A PNG as an SNI pixmap.
fn argb_pixmap(png: &[u8]) -> Option<Pixmap> {
    let image = png::read(png)?;
    let mut data = Vec::with_capacity(image.rgba.len());
    for &[r, g, b, a] in image.rgba.as_chunks::<4>().0 {
        data.extend_from_slice(&[a, r, g, b]);
    }
    Some((i32::try_from(image.width).ok()?, i32::try_from(image.height).ok()?, data))
}

fn pixmaps(all: &[Pixmap]) -> Value {
    let one = |(w, h, data): &Pixmap| Value::Struct(vec![(*w).into(), (*h).into(), Value::Bytes(data.clone())]);
    Value::List("(iiay)".into(), all.iter().map(one).collect())
}

// --- Shared state ---------------------------------------------------------------

type CommandFn = Box<dyn Fn(TrayCommand) + Send + Sync>;

struct State {
    labels: TrayLabels,
    playing: bool,
    tooltip: String,
    /// The menu layout's revision (LayoutUpdated).
    revision: u32,
}

impl State {
    /// An item's properties, or None for an id the menu doesn't have.
    fn properties(&self, id: i32) -> Option<Vec<(&'static str, Value)>> {
        let label = |text: &str| vec![("label", Value::from(menu_label(text)))];
        let l = &self.labels;
        Some(match id {
            item::ROOT => vec![("children-display", Value::from("submenu"))],
            item::PLAY => label(if self.playing { &l.pause } else { &l.play }),
            item::NEXT => label(&l.next),
            item::PREVIOUS => label(&l.previous),
            item::SEPARATOR => vec![("type", Value::from("separator"))],
            item::RAISE => label(TITLE),
            item::QUIT => label(&l.quit),
            _ => return None,
        })
    }

    /// The properties asked for (all of them when `names` is empty), `a{sv}`.
    fn filtered(&self, id: i32, names: &[&str]) -> Option<Value> {
        let asked = |k: &str| names.is_empty() || names.contains(&k);
        Some(Value::map(self.properties(id)?.into_iter().filter(|(k, _)| asked(k))))
    }

    /// A dbusmenu node, `(ia{sv}av)`: `id`, its properties, and as variants
    /// its children, down to `depth` levels (-1: all).
    fn layout(&self, id: i32, depth: i32, names: &[&str]) -> Option<Value> {
        let props = self.filtered(id, names)?;
        let inside: &[i32] = if id == item::ROOT && depth != 0 { &item::ALL } else { &[] };
        let children = inside.iter().filter_map(|&c| self.layout(c, depth - 1, names)).map(Value::any);
        Some(Value::Struct(vec![id.into(), props, Value::List("v".into(), children.collect())]))
    }
}

struct Ctx {
    state: Mutex<State>,
    on_command: CommandFn,
    activation_token: Mutex<Option<String>>,
}

impl Ctx {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, command: TrayCommand) {
        (self.on_command)(command);
    }
}

// --- The tray icon ---------------------------------------------------------------

/// Tray icons made by this process, for their bus names.
static INSTANCES: AtomicU32 = AtomicU32::new(0);

/// The tray icon on the panel, while it lives.
pub struct Tray {
    conn: bus::Bus,
    ctx: Arc<Ctx>,
    /// The well-known name held (None on a peer-to-peer connection).
    name: Option<String>,
    registered: Arc<AtomicBool>,
}

impl Tray {
    /// Whether a panel shows tray icons: the watcher is on the bus and a host
    /// has registered with it.
    pub fn available(bus: &Bus) -> bool {
        let Ok(conn) = bus.connect() else {
            return false;
        };
        let shown =
            || conn.property_within(Duration::from_secs(2), THE_WATCHER, "IsStatusNotifierHostRegistered").ok()?.bool();
        conn.has(WATCHER) && shown() == Some(true)
    }

    /// Puts the icon on the panel; the commands arrive on the receiver (poll
    /// it from the UI thread).
    pub fn start(bus: Bus, labels: TrayLabels) -> Result<(Tray, mpsc::Receiver<TrayCommand>), Error> {
        let (tx, rx) = mpsc::channel();
        let tray = Tray::start_with(bus, labels, move |c| {
            let _ = tx.send(c);
        })?;
        Ok((tray, rx))
    }

    /// Puts the icon on the panel; `on_command` runs on a D-Bus thread for
    /// each command (hand it to the UI thread and return).
    ///
    /// Fails when the bus can't be reached. The watcher missing is no error: the icon registers whenever
    /// one appears (also again after the panel restarts).
    pub fn start_with(
        bus: Bus,
        labels: TrayLabels,
        on_command: impl Fn(TrayCommand) + Send + Sync + 'static,
    ) -> Result<Tray, Error> {
        let conn = bus.connect()?;
        let ctx = Arc::new(Ctx {
            state: Mutex::new(State { labels, playing: false, tooltip: String::new(), revision: 1 }),
            on_command: Box::new(on_command),
            activation_token: Mutex::new(None),
        });
        conn.serve_interface(ITEM_PATH, served_item(&ctx));
        conn.serve_interface(MENU_PATH, served_menu(&ctx));
        let mut tray = Tray { conn, ctx, name: None, registered: Arc::default() };
        let conn = &tray.conn;
        let (service, from) = if let Some(unique) = conn.name() {
            let n = INSTANCES.fetch_add(1, Ordering::Relaxed) + 1;
            let name = item_service_name(std::process::id(), n);
            if conn.take(&name).unwrap_or(false) {
                tray.name = Some(name.clone());
                (name, "org.freedesktop.DBus")
            } else {
                // A Flatpak may own only the names its manifest lists (and
                // the pid is the sandbox's): the item goes by the
                // connection's unique name, which watchers take as well.
                (unique.to_string(), "org.freedesktop.DBus")
            }
        } else {
            // No names on a peer-to-peer connection: the watcher takes an
            // object path and the sender instead (as KDE's does).
            (ITEM_PATH.to_string(), "")
        };
        // Registered now and again each time a watcher takes the name (the
        // panel restarted). Listening first: one appearing meanwhile is not
        // missed.
        let changes = Signals {
            from: from.into(),
            path: "/org/freedesktop/DBus".into(),
            interface: "org.freedesktop.DBus".into(),
            name: "NameOwnerChanged".into(),
            first: WATCHER.into(),
        };
        let registered = Arc::downgrade(&tray.registered);
        let again = (service.clone(), registered.clone());
        let _ = conn.listen(changes, move |conn, m| {
            // Who has it now.
            if m.text(2).is_empty() {
                set(&again.1, false);
            } else {
                register(conn, &again.0, again.1.clone());
            }
        });
        register(conn, &service, registered);
        Ok(tray)
    }

    /// The watcher took the icon (it may come later than [`Tray::start`]).
    pub fn is_registered(&self) -> bool {
        self.registered.load(Ordering::SeqCst)
    }

    /// The bus name held (None on a peer-to-peer connection).
    pub fn service_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The menu's first entry reads Pause while playing, else Play.
    pub fn set_playing(&self, playing: bool) {
        let (label, revision) = {
            let mut s = self.ctx.state();
            if s.playing == playing {
                return;
            }
            s.playing = playing;
            s.revision = s.revision.wrapping_add(1);
            let l = &s.labels;
            (menu_label(if playing { &l.pause } else { &l.play }), s.revision)
        };
        self.emit_menu_changes(vec![(item::PLAY, label)], revision);
    }

    /// New texts (the interface language changed).
    pub fn set_labels(&self, labels: TrayLabels) {
        let (updated, revision) = {
            let mut s = self.ctx.state();
            if s.labels == labels {
                return;
            }
            s.labels = labels;
            s.revision = s.revision.wrapping_add(1);
            let label = |&id: &i32| {
                let props = s.properties(id)?;
                Some((id, props.iter().find(|(k, _)| *k == "label")?.1.text()?.to_string()))
            };
            let updated: Vec<_> = item::ALL.iter().filter_map(label).collect();
            (updated, s.revision)
        };
        self.emit_menu_changes(updated, revision);
    }

    /// The tooltip (the app uses the window title, "Artist — Title").
    pub fn set_tooltip(&self, text: &str) {
        {
            let mut s = self.ctx.state();
            if s.tooltip == text {
                return;
            }
            s.tooltip = text.to_string();
        }
        let _ = self.conn.signal(ITEM_PATH, ITEM_INTERFACE, "NewToolTip", vec![]);
    }

    /// The XDG activation token the panel sent before the last click
    /// (ProvideXdgActivationToken), for raising the window on Wayland.
    pub fn take_activation_token(&self) -> Option<String> {
        self.ctx.activation_token.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// The new labels of some items.
    fn emit_menu_changes(&self, updated: Vec<(i32, String)>, revision: u32) {
        let one = |(id, label): (i32, String)| Value::Struct(vec![id.into(), Value::map([("label", label.into())])]);
        let updated = Value::List("(ia{sv})".into(), updated.into_iter().map(one).collect());
        let removed = Value::List("(ias)".into(), vec![]);
        let tell = |name, body| self.conn.signal(MENU_PATH, MENU_INTERFACE, name, body);
        let _ = tell("ItemsPropertiesUpdated", vec![updated, removed]);
        let _ = tell("LayoutUpdated", vec![revision.into(), item::ROOT.into()]);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // The watcher drops the item when its name goes.
        if let Some(name) = self.name.take() {
            self.conn.leave(&name);
        }
        take_off(&self.conn, ITEM_PATH);
        take_off(&self.conn, MENU_PATH);
    }
}

/// Hands the item to the watcher; whether it took it is known later.
fn register(conn: &bus::Bus, service: &str, registered: Weak<AtomicBool>) {
    let took = move |_: &bus::Bus, answer: bus::Answer| set(&registered, answer.is_ok());
    conn.ask(THE_WATCHER, "RegisterStatusNotifierItem", vec![service.into()], took);
}

fn set(registered: &Weak<AtomicBool>, to: bool) {
    if let Some(r) = registered.upgrade() {
        r.store(to, Ordering::SeqCst);
    }
}

// --- org.kde.StatusNotifierItem ---------------------------------------------------

fn served_item(ctx: &Arc<Ctx>) -> Interface {
    let text = |t: &'static str| move || Value::from(t);
    let nothing = |_: &Message| Ok(vec![]);
    let (clicked, token, tip) = (Arc::clone(ctx), Arc::clone(ctx), Arc::clone(ctx));
    Interface::new(ITEM_INTERFACE)
        // A left click.
        .method("Activate", "ii", "", move |_| {
            clicked.send(TrayCommand::Activate);
            Ok(vec![])
        })
        // A middle click (ignored).
        .method("SecondaryActivate", "ii", "", nothing)
        // Only for panels that don't read `Menu`; they all do.
        .method("ContextMenu", "ii", "", nothing)
        .method("Scroll", "is", "", nothing)
        // KDE: sent before Activate, for the window to take the focus on Wayland.
        .method("ProvideXdgActivationToken", "s", "", move |m| {
            *token.activation_token.lock().unwrap_or_else(|e| e.into_inner()) = Some(m.text(0).to_string());
            Ok(vec![])
        })
        .signal("NewTitle", "")
        .signal("NewIcon", "")
        .signal("NewAttentionIcon", "")
        .signal("NewOverlayIcon", "")
        .signal("NewToolTip", "")
        .signal("NewStatus", "s")
        .property("Category", text("ApplicationStatus"))
        .property("Id", text(ID))
        .property("Title", text(TITLE))
        .property("Status", text("Active"))
        .property("WindowId", || 0i32.into())
        .property("IconThemePath", text(""))
        .property("IconName", text(ICON_NAME))
        .property("IconPixmap", || pixmaps(icon_pixmaps()))
        .property("OverlayIconName", text(""))
        .property("OverlayIconPixmap", || pixmaps(&[]))
        .property("AttentionIconName", text(""))
        .property("AttentionIconPixmap", || pixmaps(&[]))
        .property("AttentionMovieName", text(""))
        // (icon name, icon pixmaps, title, description).
        .property("ToolTip", move || {
            let title = tip.state().tooltip.clone();
            Value::Struct(vec![ICON_NAME.into(), pixmaps(icon_pixmaps()), title.into(), "".into()])
        })
        // Left click activates; the menu is for the right one.
        .property("ItemIsMenu", || false.into())
        .property("Menu", || Value::path(MENU_PATH))
}

// --- com.canonical.dbusmenu -------------------------------------------------------

fn unknown_id(id: i32) -> Error {
    Error::wrong(format!("no menu item {id}"))
}

/// The number at `i` of what was asked with: the ids are `i`, so they fit.
fn id_at(m: &Message, i: usize) -> i32 {
    m.int(i) as i32
}

fn texts_at(m: &Message, i: usize) -> Vec<&str> {
    m.body.get(i).map(|v| v.all().iter().filter_map(Value::text).collect()).unwrap_or_default()
}

fn ids_at(m: &Message, i: usize) -> Vec<i32> {
    m.body.get(i).map(|v| v.all().iter().filter_map(|id| Some(id.int()? as i32)).collect()).unwrap_or_default()
}

fn list_of_ids(ids: impl IntoIterator<Item = i32>) -> Value {
    Value::List("i".into(), ids.into_iter().map(Value::from).collect())
}

impl Ctx {
    /// An event on an item; false for an id the menu doesn't have.
    fn event(&self, id: i32, event_id: &str) -> bool {
        if self.state().properties(id).is_none() {
            return false;
        }
        if event_id == "clicked" {
            let command = match id {
                item::PLAY => Some(TrayCommand::TogglePlay),
                item::NEXT => Some(TrayCommand::Next),
                item::PREVIOUS => Some(TrayCommand::Previous),
                item::RAISE => Some(TrayCommand::Raise),
                item::QUIT => Some(TrayCommand::Quit),
                _ => None,
            };
            if let Some(c) = command {
                self.send(c);
            }
        }
        true
    }

    /// (the ids asked for that there are, their properties)
    fn group(&self, ids: &[i32], names: &[&str]) -> Value {
        let s = self.state();
        let all: Vec<i32> = std::iter::once(item::ROOT).chain(item::ALL).collect();
        let ids = if ids.is_empty() { &all } else { ids };
        let one = |&id: &i32| Some(Value::Struct(vec![id.into(), s.filtered(id, names)?]));
        Value::List("(ia{sv})".into(), ids.iter().filter_map(one).collect())
    }
}

fn served_menu(ctx: &Arc<Ctx>) -> Interface {
    // Each one with what it answers from.
    let with = |f: fn(&Ctx, &Message) -> bus::Answer| {
        let ctx = Arc::clone(ctx);
        move |m: &Message| f(&ctx, m)
    };
    let direction = Arc::clone(ctx);
    Interface::new(MENU_INTERFACE)
        .method(
            "GetLayout",
            "iias",
            "u(ia{sv}av)",
            with(|ctx, m| {
                let (s, id) = (ctx.state(), id_at(m, 0));
                let layout = s.layout(id, id_at(m, 1), &texts_at(m, 2)).ok_or_else(|| unknown_id(id))?;
                Ok(vec![s.revision.into(), layout])
            }),
        )
        .method(
            "GetGroupProperties",
            "aias",
            "a(ia{sv})",
            with(|ctx, m| Ok(vec![ctx.group(&ids_at(m, 0), &texts_at(m, 1))])),
        )
        .method(
            "GetProperty",
            "is",
            "v",
            with(|ctx, m| {
                let (id, name) = (id_at(m, 0), m.text(1));
                let props = ctx.state().properties(id).ok_or_else(|| unknown_id(id))?;
                let one = props.into_iter().find(|(k, _)| *k == name);
                let (_, v) = one.ok_or_else(|| Error::wrong(format!("no property {name} on item {id}")))?;
                Ok(vec![Value::any(v)])
            }),
        )
        .method(
            "Event",
            "isvu",
            "",
            with(|ctx, m| {
                let id = id_at(m, 0);
                if ctx.event(id, m.text(1)) { Ok(vec![]) } else { Err(unknown_id(id)) }
            }),
        )
        // Returns the ids not found.
        .method(
            "EventGroup",
            "a(isvu)",
            "ai",
            with(|ctx, m| {
                let events = m.body.first().map(Value::all).unwrap_or_default();
                let mut errors = Vec::new();
                for e in events {
                    let e = e.all();
                    let id = e.first().and_then(Value::int).unwrap_or(-1) as i32;
                    if !ctx.event(id, e.get(1).and_then(Value::text).unwrap_or_default()) {
                        errors.push(id);
                    }
                }
                if !events.is_empty() && errors.len() == events.len() {
                    return Err(Error::wrong("no such menu items"));
                }
                Ok(vec![list_of_ids(errors)])
            }),
        )
        // The menu never changes on opening.
        .method(
            "AboutToShow",
            "i",
            "b",
            with(|ctx, m| {
                let id = id_at(m, 0);
                ctx.state().properties(id).map(|_| vec![false.into()]).ok_or_else(|| unknown_id(id))
            }),
        )
        // (updatesNeeded, idErrors)
        .method(
            "AboutToShowGroup",
            "ai",
            "aiai",
            with(|ctx, m| {
                let s = ctx.state();
                let unknown = ids_at(m, 0).into_iter().filter(|&id| s.properties(id).is_none());
                Ok(vec![list_of_ids([]), list_of_ids(unknown)])
            }),
        )
        .signal("ItemsPropertiesUpdated", "a(ia{sv})a(ias)")
        .signal("LayoutUpdated", "ui")
        .signal("ItemActivationRequested", "iu")
        .property("Version", || 3u32.into())
        .property("TextDirection", move || if direction.state().labels.rtl { "rtl" } else { "ltr" }.into())
        .property("Status", || "normal".into())
        .property("IconThemePath", || Value::texts([""; 0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(playing: bool) -> State {
        State { labels: TrayLabels::default(), playing, tooltip: String::new(), revision: 1 }
    }

    fn label(s: &State, id: i32) -> Option<String> {
        s.filtered(id, &["label"])?.get("label")?.text().map(str::to_string)
    }

    #[test]
    fn labels_follow_the_player() {
        assert_eq!(label(&state(false), item::PLAY).as_deref(), Some("Play"));
        assert_eq!(label(&state(true), item::PLAY).as_deref(), Some("Pause"));
        assert_eq!(label(&state(true), item::RAISE).as_deref(), Some("Sonkore"));
        assert_eq!(label(&state(true), item::SEPARATOR), None);
        assert!(state(true).properties(42).is_none());
    }

    #[test]
    fn underscores_are_literal() {
        assert_eq!(menu_label("Sa_lir"), "Sa__lir");
        assert_eq!(menu_label("Play"), "Play");
    }

    #[test]
    fn layout_depth() {
        let s = state(false);
        let children = |id, depth| s.layout(id, depth, &[]).unwrap().all()[2].all().len();
        let root = s.layout(item::ROOT, -1, &[]).unwrap();
        assert_eq!(root.signature(), "(ia{sv}av)");
        assert_eq!(root.all()[0].int(), Some(0));
        assert!(root.all()[1].get("children-display").is_some());
        assert_eq!(children(item::ROOT, -1), 6);
        assert_eq!(children(item::ROOT, 0), 0);
        assert_eq!(children(item::NEXT, -1), 0);
        assert!(s.layout(99, -1, &[]).is_none());
    }

    #[test]
    fn icon_pixmaps_are_argb() {
        let pixmaps = icon_pixmaps();
        let sizes: Vec<i32> = pixmaps.iter().map(|p| p.0).collect();
        assert_eq!(sizes, [16, 22, 24, 32, 48, 64]);
        for (w, h, data) in pixmaps {
            assert_eq!(w, h);
            assert_eq!(data.len(), (w * h * 4) as usize);
            // A transparent corner and an opaque centre: alpha first.
            assert_eq!(data[0], 0, "{w} px corner");
            let centre = ((h / 2 * w + w / 2) * 4) as usize;
            assert_eq!(data[centre], 255, "{w} px centre");
        }
    }

    #[test]
    fn service_names() {
        assert_eq!(item_service_name(1234, 1), "org.kde.StatusNotifierItem-1234-1");
    }

    /// Only inside a Flatpak (as in the sandbox these tests run in): its bus
    /// proxy refuses `org.kde.StatusNotifierItem-<pid>-<n>`, and the icon
    /// still starts, by its unique name.
    #[test]
    fn starts_in_a_flatpak_without_its_own_name() {
        if !std::path::Path::new("/.flatpak-info").exists() || Bus::Session.connect().is_err() {
            return;
        }
        let tray = Tray::start(Bus::Session, TrayLabels::default()).unwrap().0;
        assert!(tray.name.is_none());
    }

    #[test]
    fn no_bus_no_tray() {
        let bus = Bus::Address("unix:path=/nonexistent/sonkore-test".into());
        assert!(!Tray::available(&bus));
        assert!(Tray::start(bus, TrayLabels::default()).is_err());
    }
}
