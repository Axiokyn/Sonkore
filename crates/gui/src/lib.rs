//! Runs the interface that sonkore-gui-build prepares: its properties, its
//! layouts, its painting and its events. Nothing of it knows about Sonkore.

pub mod anim;
pub mod api;
#[allow(dead_code)]
pub mod defs;
pub mod draw;
pub mod eval;
pub mod field;
pub mod graph;
#[cfg(feature = "desktop")]
pub mod host;
pub mod image;
pub mod input;
pub mod items;
pub mod layout;
pub mod model;
pub mod paint;
pub mod path;
pub mod platform;
pub mod pointer;
pub mod screen;
pub mod scroll;
pub mod text;
pub mod timer;
pub mod tree;
pub mod unit;
pub mod value;
pub mod window;

pub use api::{Global, Handle, ScreenError, Weak};
#[cfg(feature = "desktop")]
pub use host::{LoopError, OnDesktop, on_main_thread, quit_loop, run_loop};
pub use image::{Image, PixelBuffer, PixelRgba};
pub use model::{AnyRows, Model, RowList, Watched, Watchers};
pub use screen::{LogicalPosition, LogicalSize, OnClose, PhysicalSize, WindowSize};
pub use timer::{Timer, Times};
pub use value::{Brush, Color, SharedText, Slot, Value};
pub use window::Window;

/// The window of the desktop behind each one.
#[cfg(feature = "desktop")]
pub mod native {
    pub use crate::host::{AfterApp, DesktopWindow};
    pub use winit;
}

/// Puts the texts of the interface in a language, "" the original one.
pub fn use_language(language: &str) -> Result<(), ScreenError> {
    if unit::select_language(language) {
        Ok(())
    } else {
        Err(ScreenError(format!("there is no language {language:?}")))
    }
}
