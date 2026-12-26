//! What every part of the interface shares: the settings, the player and
//! the library, plus a way to show a short message. Each window or page
//! module gets an `Rc<Ctx>`.

use std::cell::RefCell;
use std::rc::Rc;

use sonkore_core::settings::Settings;
use sonkore_engine::Player;

use crate::lib_shim::Library;

pub struct Ctx {
    pub settings: Rc<RefCell<Settings>>,
    pub player: Rc<RefCell<Player>>,
    pub library: Rc<RefCell<Library>>,
    /// The equalizer's logic (profiles, modes, AutoEQ), over the engine's EQ.
    pub equalizer: Rc<RefCell<sonkore_eq::controller::EqController>>,
    /// Shows a toast at the bottom of the main window.
    pub notify: Box<dyn Fn(&str)>,
    /// Missing covers from the internet (Settings › Library), None when
    /// offscreen.
    pub online_art: Option<RefCell<sonkore_library::online_art::OnlineArt>>,
}

impl Ctx {
    /// The current track's length in seconds: the player's, or what the library
    /// says of a track that is not open yet (the last session's, until it plays).
    pub fn duration(&self) -> f64 {
        let p = self.player.borrow();
        let d = p.engine().duration();
        if d > 0.0 {
            return d;
        }
        let path = p.current_path().unwrap_or("");
        self.library.borrow().tracks.iter().find(|t| t.path == path).map_or(0.0, |t| t.duration)
    }
}
