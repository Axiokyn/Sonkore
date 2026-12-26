//! Moving and resizing the frameless windows through the compositor.
//!
//! Once winit hands the drag to the compositor, the button's release goes
//! to the compositor, not to the window: the engine would keep the pressed
//! Touch grabbing the pointer and no other click would get through. A
//! release (outside, so nothing is clicked) is given to the engine right after.
//! The double click on a title bar is told here for the same reason.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gui::native::{DesktopWindow, winit};
use gui::platform::{MouseButton, WindowEvent};
use gui::{Handle, LogicalPosition};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

thread_local! {
    static LAST_PRESS: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Lets go of what the engine thinks is still pressed (on the next turn of the
/// event loop, once the press has been handled).
fn release_later<C: Handle + 'static>(component: &C) {
    let weak = component.weak();
    gui::Timer::once(Duration::ZERO, move || {
        if let Some(c) = weak.upgrade() {
            let outside = LogicalPosition::new(-1.0, -1.0);
            c.window().tell_event(WindowEvent::MouseReleased { position: outside, button: MouseButton::Left });
            c.window().tell_event(WindowEvent::MouseLeft);
        }
    });
}

/// A press on a title bar: the window moves with the pointer. True when it
/// is the second press of a double click (the caller maximizes instead).
pub fn start_move<C: Handle + 'static>(component: &C) -> bool {
    let now = Instant::now();
    let double = LAST_PRESS.with(|l| l.replace(Some(now))).is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK);
    if double {
        LAST_PRESS.with(|l| l.set(None));
        release_later(component);
        return true;
    }
    component.window().with_desktop_window(|w| {
        let _ = w.drag_window();
    });
    release_later(component);
    false
}

/// The minimize button: asked of the compositor every time. A
/// "minimized" flag of our own is one that Wayland never clears (a window restored
/// from the taskbar says nothing), so a second `set_minimized(true)` was a
/// no-op and the button stopped working.
pub fn minimize<C: Handle + 'static>(component: &C) {
    component.window().with_desktop_window(|w| w.set_minimized(true));
}

/// A press on an edge or a corner ("n", "se"…): the window resizes.
pub fn start_resize<C: Handle + 'static>(component: &C, edge: &str) {
    use winit::window::ResizeDirection as D;
    let direction = match edge {
        "n" => D::North,
        "s" => D::South,
        "e" => D::East,
        "w" => D::West,
        "ne" => D::NorthEast,
        "nw" => D::NorthWest,
        "se" => D::SouthEast,
        _ => D::SouthWest,
    };
    component.window().with_desktop_window(|w| {
        let _ = w.drag_resize_window(direction);
    });
    release_later(component);
}

/// Keeps `set` told whether the window is maximized, whoever maximized it
/// (the desktop too: a drag off the top, a shortcut), so the corners are
/// square only then.
pub fn follow_maximized<C: Handle + 'static>(component: &C, set: impl Fn(&C, bool) + 'static) {
    follow_window(component, set, |_, _, _| {});
}

/// follow_maximized, and `pressed` told where each press of a mouse button
/// landed (logical window coordinates), once the engine has handled it.
pub fn follow_window<C: Handle + 'static>(
    component: &C,
    set: impl Fn(&C, bool) + 'static,
    pressed: impl Fn(&C, f32, f32) + 'static,
) {
    let weak = component.weak();
    let set = std::rc::Rc::new(set);
    let pressed = std::rc::Rc::new(pressed);
    let cursor = std::rc::Rc::new(Cell::new((0.0f32, 0.0f32)));
    component.window().on_desktop_event(move |window, event| {
        match event {
            winit::event::WindowEvent::Resized(_) => {
                // Asked once the event is through (the window is borrowed meanwhile).
                let (weak, set) = (weak.clone(), set.clone());
                gui::Timer::once(Duration::ZERO, move || {
                    if let Some(c) = weak.upgrade() {
                        if let Some(on) = c.window().with_desktop_window(|w| w.is_maximized()) {
                            set(&c, on);
                        }
                    }
                });
            }
            winit::event::WindowEvent::CursorMoved { position, .. } => {
                let scale = window.scale_factor();
                cursor.set((position.x as f32 / scale, position.y as f32 / scale));
            }
            // Files dragged from the file manager (X11, Windows, macOS; Wayland: dropped.rs).
            winit::event::WindowEvent::HoveredFile(_)
            | winit::event::WindowEvent::DroppedFile(_)
            | winit::event::WindowEvent::HoveredFileCancelled => crate::dropped::winit_event(event),
            winit::event::WindowEvent::MouseInput { state: winit::event::ElementState::Pressed, .. } => {
                let (weak, pressed, (x, y)) = (weak.clone(), pressed.clone(), cursor.get());
                gui::Timer::once(Duration::ZERO, move || {
                    if let Some(c) = weak.upgrade() {
                        pressed(&c, x, y);
                    }
                });
            }
            _ => {}
        }
        gui::native::AfterApp::GoOn
    });
}
