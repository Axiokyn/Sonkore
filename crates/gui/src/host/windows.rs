//! What only Windows needs.

use crate::{input, pointer};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::GetUpdateRect;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCaretBlinkTime, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The double click, the caret, and whether things move. Nobody says when
/// they change: they are read again when a window gets the keyboard.
pub fn read_settings() {
    // SAFETY: they only read numbers of the system.
    let (click, blink) = unsafe { (GetDoubleClickTime(), GetCaretBlinkTime()) };
    pointer::set_click_time(Duration::from_millis(click as u64));
    input::set_blinking(blink != u32::MAX);
    if blink != 0 && blink != u32::MAX {
        input::set_blink_time(Duration::from_millis(blink as u64));
    }
    let mut moves = windows::core::BOOL::from(true);
    // SAFETY: it writes a BOOL there.
    let read = unsafe {
        let to = std::ptr::from_mut(&mut moves).cast();
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(to), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    let still = read.is_ok() && !moves.as_bool();
    crate::api::windows().iter().for_each(|w| w.set_reduced_motion(still));
}

/// The system dropped part of what the window showed, which the age of the
/// buffers does not tell.
pub fn was_uncovered(w: &winit::window::Window) -> bool {
    let Ok(RawWindowHandle::Win32(h)) = w.window_handle().map(|h| h.as_raw()) else { return false };
    let mut r = RECT::default();
    // SAFETY: the window is alive, and it writes a RECT there.
    unsafe { GetUpdateRect(HWND(h.hwnd.get() as *mut _), Some(&mut r), false) }.as_bool()
}
