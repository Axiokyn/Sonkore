//! Takes a sound card away from the desktop sound server so Sonkore can open
//! its raw hw: device, using the session-bus device
//! reservation protocol (`org.freedesktop.ReserveDevice1.Audio<card>`) that
//! PipeWire's session manager and other sound servers honour: they hold
//! every card at a low priority, release it when asked by a higher one and
//! take it back as soon as the name is free again.
//!
//! Without D-Bus every call is a successful no-op.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axiokyn_base::bus::{self, Interface, To};

use crate::bus::{Bus, take_off};

pub const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
/// Sonkore's own name in `ApplicationName`.
pub const APPLICATION_NAME: &str = "Sonkore";

pub fn service_name(card: u32) -> String {
    format!("org.freedesktop.ReserveDevice1.Audio{card}")
}

pub fn object_path(card: u32) -> String {
    format!("/org/freedesktop/ReserveDevice1/Audio{card}")
}

/// The card is held by another program that would not let it go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    /// Its `ApplicationName`, or "another application".
    pub holder: String,
}

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the sound card is in use by {}", self.holder)
    }
}

impl std::error::Error for Busy {}

/// ALSA card index of a hw: device (`hw:CARD=DX1,DEV=0`, `hw:0,0`,
/// `plughw:1`), looking a card id up in `/proc/asound`.
pub fn card_index_of(alsa_device: &str) -> Option<u32> {
    card_index_with(alsa_device, |id| std::fs::read_link(Path::new("/proc/asound").join(id)).ok())
}

/// [`card_index_of`] with the `/proc/asound/<id>` link reader given.
pub fn card_index_with(alsa_device: &str, read_link: impl FnOnce(&str) -> Option<std::path::PathBuf>) -> Option<u32> {
    let leading_number = |s: &str| {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        s[..end].parse::<u32>().ok()
    };
    let by_index = alsa_device.strip_prefix("plughw:").or_else(|| alsa_device.strip_prefix("hw:"));
    if let Some(n) = by_index.and_then(leading_number) {
        return Some(n);
    }
    let start = alsa_device.find("CARD=")? + 5;
    let rest = &alsa_device[start..];
    let card = &rest[..rest.find(',').unwrap_or(rest.len())];
    if card.is_empty() {
        return None;
    }
    if let Ok(n) = card.parse::<u32>() {
        return Some(n);
    }
    // /proc/asound/<id> links to card<N>.
    let target = read_link(card)?;
    let digits = target.to_str()?.rsplit_once("card")?.1;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

type Callback = Arc<dyn Fn() + Send + Sync>;

thread_local! {
    /// Set while the release callback runs on the D-Bus thread: a release()
    /// from there must not wait on the bus that is waiting for it.
    static IN_RELEASE_REQUEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What the exported object and the owner share.
struct Shared {
    /// The card, and where its name is (None: no bus).
    held: Mutex<Option<(u32, Option<bus::Bus>)>>,
    on_release: Mutex<Option<Callback>>,
}

/// The app's side: the connection the card was asked for on, which goes (and
/// with it the name and what is served there) when the card is given back.
type Local = Option<(u32, bus::Bus)>;

/// One reserved card at a time. Every method takes `&self`; acquiring and
/// releasing block for the D-Bus round trips (call them where the device is
/// opened).
pub struct DeviceReservation {
    bus: Bus,
    local: Mutex<Local>,
    shared: Arc<Shared>,
}

impl DeviceReservation {
    /// Sound servers hold cards at a priority below 0.
    pub const PRIORITY: i32 = 10;

    pub fn new(bus: Bus) -> Self {
        DeviceReservation {
            bus,
            local: Mutex::new(None),
            shared: Arc::new(Shared { held: Mutex::new(None), on_release: Mutex::new(None) }),
        }
    }

    /// Another program with a higher priority wants the card. Called on the
    /// D-Bus thread; it must close the device before returning (the answer
    /// waits for it), after which the reservation is gone: [`Self::held`]
    /// is already false while it runs, so a [`Self::release`] from it does
    /// nothing. It must not acquire again from inside.
    pub fn set_on_release_requested(&self, f: impl Fn() + Send + Sync + 'static) {
        *lock(&self.shared.on_release) = Some(Arc::new(f));
    }

    pub fn card(&self) -> Option<u32> {
        lock(&self.shared.held).as_ref().map(|(card, _)| *card)
    }

    pub fn held(&self) -> bool {
        self.card().is_some()
    }

    /// Reserves `card` (None: just releases), asking the current holder to
    /// let go.
    pub fn acquire(&self, card: Option<u32>) -> Result<(), Busy> {
        let mut local = lock(&self.local);
        if card == self.card() {
            return Ok(());
        }
        self.release_locked(&mut local);
        let Some(card) = card else {
            return Ok(());
        };
        // Without a bus nobody else can want it.
        if let Ok(conn) = self.bus.connect() {
            conn.serve_interface(&object_path(card), reserved(card, &self.shared));
            let taken = take_name(&conn, card);
            *local = Some((card, conn));
            if taken.is_err() {
                self.release_locked(&mut local);
                return taken;
            }
        }
        *lock(&self.shared.held) = Some((card, local.as_ref().map(|(_, conn)| conn.clone())));
        Ok(())
    }

    /// [`Self::acquire`] as the player does it: held by an earlier Sonkore
    /// that is still closing (it answered the release request but has not
    /// dropped the name yet), it waits for it a little (8 × 250 ms) rather
    /// than telling the user that Sonkore is in its own way.
    pub fn acquire_with_retry(&self, card: Option<u32>) -> Result<(), Busy> {
        let mut result = self.acquire(card);
        for _ in 0..8 {
            match &result {
                Err(busy) if busy.holder == APPLICATION_NAME => {
                    std::thread::sleep(Duration::from_millis(250));
                    result = self.acquire(card);
                }
                _ => break,
            }
        }
        result
    }

    /// Gives the card back (the sound server picks it up again by itself).
    pub fn release(&self) {
        if IN_RELEASE_REQUEST.with(|f| f.get()) {
            return; // already given up; the connection goes on the next acquire/release
        }
        let mut local = lock(&self.local);
        self.release_locked(&mut local);
    }

    fn release_locked(&self, local: &mut Local) {
        *lock(&self.shared.held) = None;
        // Also one left behind by a release the other side asked for.
        if let Some((card, conn)) = local.take() {
            leave(&conn, card);
            take_off(&conn, &object_path(card));
        }
    }
}

impl Drop for DeviceReservation {
    fn drop(&mut self) {
        self.release();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long a program is waited for.
const PATIENCE: Duration = Duration::from_secs(3);

/// Requests the card's name, asking its holder to release it when taken.
fn take_name(conn: &bus::Bus, card: u32) -> Result<(), Busy> {
    if conn.name().is_none() {
        return Ok(()); // a peer-to-peer connection has no names
    }
    const ALLOW_REPLACEMENT: u32 = 1;
    const REPLACE_EXISTING: u32 = 2;
    const DO_NOT_QUEUE: u32 = 4;
    let name = service_name(card);
    let request = |flags: u32| {
        let bus = To { name: "org.freedesktop.DBus", path: "/org/freedesktop/DBus", interface: "org.freedesktop.DBus" };
        let answer = conn.call_within(PATIENCE, bus, "RequestName", vec![(&*name).into(), flags.into()]);
        // The first one to have it, or it had it already.
        matches!(answer.ok().and_then(|a| a.first()?.int()), Some(1 | 4))
    };
    if request(DO_NOT_QUEUE | ALLOW_REPLACEMENT) {
        return Ok(());
    }
    let holder = To { name: &name, path: &object_path(card), interface: INTERFACE };
    let who = conn.property_within(PATIENCE, holder, "ApplicationName").ok();
    let who = who.as_ref().and_then(|v| v.text()).filter(|t| !t.is_empty()).unwrap_or("another application");
    let agreed = conn.call_within(PATIENCE, holder, "RequestRelease", vec![DeviceReservation::PRIORITY.into()]);
    if agreed.ok().and_then(|a| a.first()?.bool()) == Some(true) {
        // The holder may drop the name a moment after answering.
        for _ in 0..20 {
            if request(DO_NOT_QUEUE | REPLACE_EXISTING | ALLOW_REPLACEMENT) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Err(Busy { holder: who.to_string() })
}

/// The object other programs talk to while Sonkore holds a card.
fn reserved(card: u32, shared: &Arc<Shared>) -> Interface {
    let shared = Arc::clone(shared);
    Interface::new(INTERFACE)
        .method("RequestRelease", "i", "b", move |m| Ok(vec![asked_for(card, &shared, m.int(0)).into()]))
        .property("Priority", || DeviceReservation::PRIORITY.into())
        .property("ApplicationName", || APPLICATION_NAME.into())
        .property("ApplicationDeviceName", move || format!("hw:{card}").into())
}

fn leave(conn: &bus::Bus, card: u32) {
    if conn.name().is_some() {
        conn.leave(&service_name(card));
    }
}

/// Another program wants the card; whether it can have it. The name is let go
/// before it is answered, for it to find it free.
fn asked_for(card: u32, shared: &Shared, priority: i64) -> bool {
    let conn = {
        let mut held = lock(&shared.held);
        if held.as_ref().is_none_or(|h| h.0 != card) || priority <= i64::from(DeviceReservation::PRIORITY) {
            return false;
        }
        held.take().and_then(|(_, conn)| conn)
    };
    let callback = lock(&shared.on_release).clone();
    if let Some(f) = callback {
        IN_RELEASE_REQUEST.with(|flag| flag.set(true));
        f(); // the receiver closes the device
        IN_RELEASE_REQUEST.with(|flag| flag.set(false));
    }
    if let Some(conn) = conn {
        leave(&conn, card);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn card_index_from_device_names() {
        let none = |_: &str| None;
        assert_eq!(card_index_with("hw:0,0", none), Some(0));
        assert_eq!(card_index_with("hw:12", none), Some(12));
        assert_eq!(card_index_with("plughw:3,1", none), Some(3));
        assert_eq!(card_index_with("hw:CARD=2,DEV=0", none), Some(2));
        assert_eq!(card_index_with("hw:CARD=DX1,DEV=0", |id| (id == "DX1").then(|| PathBuf::from("card4"))), Some(4));
        assert_eq!(card_index_with("hw:CARD=DX1", |_| Some(PathBuf::from("/x/card"))), None);
        assert_eq!(card_index_with("hw:CARD=DX1,DEV=0", none), None);
        assert_eq!(card_index_with("default", none), None);
        assert_eq!(card_index_with("pipewire", none), None);
    }

    #[test]
    fn names() {
        assert_eq!(service_name(1), "org.freedesktop.ReserveDevice1.Audio1");
        assert_eq!(object_path(1), "/org/freedesktop/ReserveDevice1/Audio1");
    }
}
