//! The interface font (Settings › General › Font, appearance/font): the kit's
//! (axiokyn_kit::fonts), with what Sonkore stored before and its badges.

use axiokyn_kit::{fonts, metrics};
pub use fonts::FONTS;

/// Earlier versions called Inter "sonkore-sans".
fn today(stored: &str) -> &str {
    if stored == "sonkore-sans" { "inter" } else { stored }
}

/// The stored value as one of FONTS' ids, or "" for the system's.
pub fn id_of(stored: &str) -> &'static str {
    fonts::id_of(today(stored))
}

/// Uses the font appearance/font names: returns its family name for
/// `Theme.font-family` ("" for the system's).
pub fn choose(stored: &str) -> &'static str {
    fonts::choose(today(stored))
}

/// A badge's width: 10 px semi-bold, 0.4 spacing, + 12.
pub fn badge_width(text: &str) -> f32 {
    metrics::width(text, 10.0, 600, 0.4) + 12.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_map_to_families() {
        assert_eq!(id_of("sonkore-sans"), "inter");
        assert_eq!(id_of("manrope"), "manrope");
        assert_eq!(id_of(""), "");
        assert_eq!(id_of("comic"), "");
    }
}
