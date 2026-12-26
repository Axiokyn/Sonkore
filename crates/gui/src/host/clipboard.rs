//! The clipboard of the desktop.

use crate::field::{Clipboard, set_clipboard};
use std::cell::RefCell;
use std::rc::Rc;
use winit::event_loop::EventLoop;

#[cfg(target_os = "linux")]
struct Wayland(smithay_clipboard::Clipboard);

#[cfg(target_os = "linux")]
impl Clipboard for Wayland {
    fn text(&self, primary: bool) -> Option<String> {
        if primary { self.0.load_primary() } else { self.0.load() }.ok()
    }
    fn set_text(&self, primary: bool, text: &str) {
        if primary { self.0.store_primary(text) } else { self.0.store(text) }
    }
}

struct Other(RefCell<arboard::Clipboard>);

impl Clipboard for Other {
    #[cfg(target_os = "linux")]
    fn text(&self, primary: bool) -> Option<String> {
        use arboard::GetExtLinux;
        self.0.borrow_mut().get().clipboard(kind(primary)).text().ok()
    }
    #[cfg(target_os = "linux")]
    fn set_text(&self, primary: bool, text: &str) {
        use arboard::SetExtLinux;
        let _ = self.0.borrow_mut().set().clipboard(kind(primary)).text(text);
    }

    #[cfg(not(target_os = "linux"))]
    fn text(&self, primary: bool) -> Option<String> {
        if primary { None } else { self.0.borrow_mut().get_text().ok() }
    }
    #[cfg(not(target_os = "linux"))]
    fn set_text(&self, primary: bool, text: &str) {
        if !primary {
            let _ = self.0.borrow_mut().set_text(text);
        }
    }
}

#[cfg(target_os = "linux")]
fn kind(primary: bool) -> arboard::LinuxClipboardKind {
    if primary { arboard::LinuxClipboardKind::Primary } else { arboard::LinuxClipboardKind::Clipboard }
}

/// From now on what is copied goes to the desktop. Without one it stays here.
pub fn install<T: 'static>(events: &EventLoop<T>) {
    #[cfg(target_os = "linux")]
    {
        use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        if let Ok(RawDisplayHandle::Wayland(d)) = events.display_handle().map(|h| h.as_raw()) {
            // SAFETY: the connection lives as long as the event loop, which
            // outlives the clipboard (see `remove`).
            let c = unsafe { smithay_clipboard::Clipboard::new(d.display.as_ptr()) };
            return set_clipboard(Rc::new(Wayland(c)));
        }
    }
    let _ = events;
    if let Ok(c) = arboard::Clipboard::new() {
        set_clipboard(Rc::new(Other(RefCell::new(c))));
    }
}

/// The desktop goes away: so does what listens to it.
pub fn remove() {
    crate::field::forget_clipboard();
}
