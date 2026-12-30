//! The interface designed in crates/app/ui, as build.rs prepared it for the
//! engine that draws it (Axiokyn SDK). The app re-exports all of it
//! (`pub use sonkore_ui::*`).

include!(concat!(env!("OUT_DIR"), "/ui.rs"));
