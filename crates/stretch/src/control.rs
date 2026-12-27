//! The pitch, the tempo and the rate, shared between the interface, which
//! sets them, and the engine's worker, which reads them at every block.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const MIN_SEMITONES: f64 = -48.0;
pub const MAX_SEMITONES: f64 = 48.0;
pub const MIN_RATIO: f64 = 0.05;
pub const MAX_RATIO: f64 = 20.0;

/// An `f64` in an `AtomicU64`.
struct AtomicF64(AtomicU64);

impl AtomicF64 {
    fn new(v: f64) -> Self {
        AtomicF64(AtomicU64::new(v.to_bits()))
    }
    fn load(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    /// A NaN is ignored.
    fn store(&self, v: f64, minimum: f64, maximum: f64) {
        if !v.is_nan() {
            self.0.store(v.clamp(minimum, maximum).to_bits(), Ordering::Relaxed);
        }
    }
}

pub struct StretchControl {
    pitch_semitones: AtomicF64,
    tempo: AtomicF64,
    rate: AtomicF64,
    enabled: AtomicBool,
}

impl Default for StretchControl {
    fn default() -> Self {
        StretchControl {
            pitch_semitones: AtomicF64::new(0.0),
            tempo: AtomicF64::new(1.0),
            rate: AtomicF64::new(1.0),
            enabled: AtomicBool::new(false), // a fresh install starts bit-perfect
        }
    }
}

impl StretchControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamped to ±48.
    pub fn set_pitch_semitones(&self, semitones: f64) {
        self.pitch_semitones.store(semitones, MIN_SEMITONES, MAX_SEMITONES);
    }

    /// Clamped to 0.05..=20.
    pub fn set_tempo(&self, ratio: f64) {
        self.tempo.store(ratio, MIN_RATIO, MAX_RATIO);
    }

    /// Clamped to 0.05..=20.
    pub fn set_rate(&self, ratio: f64) {
        self.rate.store(ratio, MIN_RATIO, MAX_RATIO);
    }

    /// Off: the values are kept but not applied (bypassed as if neutral).
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn pitch_semitones(&self) -> f64 {
        self.pitch_semitones.load()
    }

    pub fn tempo(&self) -> f64 {
        self.tempo.load()
    }

    pub fn rate(&self) -> f64 {
        self.rate.load()
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Nothing to apply: switched off, or neutral values. An exact
    /// comparison on purpose: -0.0000001 semitones is a real change.
    pub fn is_neutral(&self) -> bool {
        !self.enabled() || (self.pitch_semitones() == 0.0 && self.tempo() == 1.0 && self.rate() == 1.0)
    }

    /// Source frames consumed per output frame (tempo × rate; 1 while
    /// neutral).
    pub fn speed_factor(&self) -> f64 {
        if self.is_neutral() { 1.0 } else { self.tempo() * self.rate() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_in_range() {
        let c = StretchControl::new();
        assert!(c.is_neutral() && !c.enabled());
        c.set_pitch_semitones(-0.317666);
        assert!(c.is_neutral(), "off");
        c.set_enabled(true);
        assert!(!c.is_neutral());
        c.set_pitch_semitones(f64::NAN);
        assert_eq!(c.pitch_semitones(), -0.317666);
        c.set_pitch_semitones(-1e9);
        c.set_tempo(0.0);
        c.set_rate(f64::INFINITY);
        assert_eq!((c.pitch_semitones(), c.tempo(), c.rate()), (-48.0, 0.05, 20.0));
        assert_eq!(c.speed_factor(), 1.0);
        c.set_enabled(false);
        c.set_tempo(2.0);
        assert_eq!(c.speed_factor(), 1.0);
    }
}
