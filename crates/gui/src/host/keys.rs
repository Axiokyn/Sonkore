//! What a key writes, or the letter that stands for it.

use crate::input::key;
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyLocation, NamedKey as N};

const NAMED: [(N, char); 27] = [
    (N::Backspace, key::BACKSPACE),
    (N::Tab, key::TAB),
    (N::Enter, key::RETURN),
    (N::Escape, key::ESCAPE),
    (N::Delete, key::DELETE),
    (N::Shift, key::SHIFT),
    (N::Control, key::CONTROL),
    (N::Alt, key::ALT),
    (N::AltGraph, key::ALT_GR),
    (N::Super, key::META),
    (N::Space, ' '),
    (N::ArrowUp, key::UP),
    (N::ArrowDown, key::DOWN),
    (N::ArrowLeft, key::LEFT),
    (N::ArrowRight, key::RIGHT),
    (N::Insert, key::INSERT),
    (N::Home, key::HOME),
    (N::End, key::END),
    (N::PageUp, key::PAGE_UP),
    (N::PageDown, key::PAGE_DOWN),
    (N::ScrollLock, key::SCROLL_LOCK),
    (N::Pause, key::PAUSE),
    (N::PrintScreen, key::SYS_REQ),
    (N::ContextMenu, key::MENU),
    (N::F1, key::F1),
    (N::F2, '\u{f705}'),
    (N::F3, '\u{f706}'),
];
const MORE: [N; 21] = [
    N::F4,
    N::F5,
    N::F6,
    N::F7,
    N::F8,
    N::F9,
    N::F10,
    N::F11,
    N::F12,
    N::F13,
    N::F14,
    N::F15,
    N::F16,
    N::F17,
    N::F18,
    N::F19,
    N::F20,
    N::F21,
    N::F22,
    N::F23,
    N::F24,
];

fn named(k: N, right: bool) -> Option<char> {
    let c = NAMED.iter().find(|n| n.0 == k).map(|n| n.1);
    match c {
        Some(key::SHIFT) if right => Some(key::SHIFT_R),
        Some(key::CONTROL) if right => Some(key::CONTROL_R),
        Some(key::META) if right => Some(key::META_R),
        Some(c) => Some(c),
        None => MORE.iter().position(|n| *n == k).and_then(|i| char::from_u32(key::F1 as u32 + 3 + i as u32)),
    }
}

fn of(e: &KeyEvent, k: &Key) -> String {
    match k {
        Key::Character(s) => s.to_string(),
        Key::Named(n) => match named(*n, e.location == KeyLocation::Right) {
            Some(c) => c.into(),
            None => e.text.as_deref().unwrap_or_default().into(),
        },
        _ => e.text.as_deref().unwrap_or_default().into(),
    }
}

/// What the key writes, and what it would write without other keys held.
/// Nothing if it means nothing. `made_up`: the desktop says what was held
/// when the window got the keyboard, and only the modifiers matter.
pub fn text(e: &KeyEvent, made_up: bool) -> Option<(String, String)> {
    #[allow(unused_mut)]
    let mut text = of(e, &e.logical_key);
    #[cfg(windows)]
    let plain = {
        use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
        let plain = of(e, &e.key_without_modifiers());
        if text.is_empty() && !matches!(e.logical_key, Key::Dead(_)) {
            text = plain.clone();
        }
        plain
    };
    #[cfg(not(windows))]
    let plain = text.clone();
    let modifier = matches!(e.logical_key, Key::Named(N::Control | N::Shift | N::Super | N::Alt | N::AltGraph));
    (!text.is_empty() && (!made_up || modifier)).then_some((text, plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_their_letter() {
        assert_eq!(named(N::F4, false), Some('\u{f707}'));
        assert_eq!(named(N::F24, false), Some('\u{f71b}'));
        assert_eq!(named(N::Control, true), Some(key::CONTROL_R));
        assert_eq!(named(N::MediaPlayPause, false), None);
    }
}
