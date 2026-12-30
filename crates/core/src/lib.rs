//! Pieces every part of Sonkore shares: where its files live and the
//! settings file, read and written exactly in the stored format earlier
//! Sonkore versions wrote, so all of them share one library, one set of
//! playlists and one setup.

pub mod documents;
pub mod panic_guard;
pub mod paths;
pub mod settings;
pub mod sha1;
