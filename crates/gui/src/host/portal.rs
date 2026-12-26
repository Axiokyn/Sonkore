//! What the desktop says about double clicks and carets, now and when it
//! changes, asked through the portal so that it also works in a sandbox.

use super::on_main_thread;
use crate::{input, pointer};
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

/// GNOME gives a number and KDE a text.
fn millis(v: &OwnedValue) -> Option<Duration> {
    let n = v.downcast_ref::<i32>().ok().or_else(|| v.downcast_ref::<&str>().ok()?.trim().parse().ok())?;
    (n > 0).then(|| Duration::from_millis(n as u64))
}

fn click(v: &OwnedValue) {
    if let Some(d) = millis(v) {
        let _ = on_main_thread(move || pointer::set_click_time(d));
    }
}
fn blink_time(v: &OwnedValue) {
    // It says how long it takes to go and come back.
    if let Some(d) = millis(v) {
        let _ = on_main_thread(move || input::set_blink_time(d / 2));
    }
}
fn blink(v: &OwnedValue) {
    if let Ok(on) = v.downcast_ref::<bool>() {
        let _ = on_main_thread(move || input::set_blinking(on));
    }
}

type Setting = (&'static str, &'static str, fn(&OwnedValue));
const SETTINGS: [Setting; 4] = [
    ("org.gnome.desktop.interface", "cursor-blink", blink),
    ("org.gnome.desktop.interface", "cursor-blink-time", blink_time),
    ("org.gnome.desktop.peripherals.mouse", "double-click", click),
    ("org.kde.kdeglobals.KDE", "DoubleClickInterval", click),
];

fn run() -> zbus::Result<()> {
    let bus = Connection::session()?;
    let portal = Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )?;
    // Before reading, so that no change is missed.
    let changes = portal.receive_signal("SettingChanged")?;
    for (group, key, apply) in SETTINGS {
        // The old portals only have the second one.
        let v = portal.call("ReadOne", &(group, key)).or_else(|_| portal.call("Read", &(group, key)));
        if let Ok(v) = v {
            apply(&v);
        }
    }
    for m in changes {
        let body = m.body();
        let Ok((group, key, value)) = body.deserialize::<(String, String, OwnedValue)>() else { continue };
        if let Some(s) = SETTINGS.iter().find(|s| s.0 == group && s.1 == key) {
            (s.2)(&value);
        }
    }
    Ok(())
}

pub fn watch() {
    let t = std::thread::Builder::new().name("desktop settings".into());
    // Without a portal things stay as they are.
    let _ = t.spawn(|| drop(run()));
}
