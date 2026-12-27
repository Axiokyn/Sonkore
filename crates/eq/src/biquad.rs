//! The filter types and second-order sections, in f64.

use std::f64::consts::PI;

/// The filter types (the controller's "PK", "LSC", "HSC", "LPQ", "HPQ",
/// "BP", "NO").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterType {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    /// Constant 0 dB peak gain.
    BandPass,
    Notch,
}

impl FilterType {
    /// Peaking and shelving bands: shaped by their gain (0 dB is no filter).
    pub fn has_gain(self) -> bool {
        matches!(self, FilterType::Peaking | FilterType::LowShelf | FilterType::HighShelf)
    }
}

/// Normalised (a0 == 1) second-order IIR coefficients.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Default for Coeffs {
    fn default() -> Self {
        Coeffs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

/// The gain (dB) of some sections in a row at `hz` for a `rate`.
pub fn cascade_db(sections: &[Coeffs], rate: f64, hz: f64) -> f64 {
    let w = 2.0 * PI * hz / rate;
    let (z1, z2) = ((w.cos(), -w.sin()), ((2.0 * w).cos(), -(2.0 * w).sin()));
    let size = |c0: f64, c1: f64, c2: f64| (c0 + c1 * z1.0 + c2 * z2.0).hypot(c1 * z1.1 + c2 * z2.1);
    sections.iter().map(|c| 20.0 * (size(c.b0, c.b1, c.b2) / size(1.0, c.a1, c.a2)).log10()).sum()
}

/// Two channels' memory of a section (transposed direct form II). Double
/// precision keeps low, narrow bands stable and quiet even at 384 kHz.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    z1: [f64; 2],
    z2: [f64; 2],
}

impl State {
    #[inline(always)]
    pub fn process(&mut self, c: &Coeffs, x: [f64; 2]) -> [f64; 2] {
        let y = [c.b0 * x[0] + self.z1[0], c.b0 * x[1] + self.z1[1]];
        self.z1 = [c.b1 * x[0] - c.a1 * y[0] + self.z2[0], c.b1 * x[1] - c.a1 * y[1] + self.z2[1]];
        self.z2 = [c.b2 * x[0] - c.a2 * y[0], c.b2 * x[1] - c.a2 * y[1]];
        y
    }

    /// Forgets what is far below anything there is to hear: decaying further
    /// it ends in numbers the processor is slow with.
    pub fn settle(&mut self) {
        for z in self.z1.iter_mut().chain(&mut self.z2) {
            if z.abs() < 1e-60 {
                *z = 0.0;
            }
        }
    }
}

/// `v` within `lo` and `hi`; no panic when they are the other way round.
#[inline]
pub(crate) fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.min(hi).max(lo)
}

#[inline]
pub(crate) fn pow10(x: f64) -> f64 {
    10f64.powf(x)
}

/// `i` of `count` frequencies from 20 Hz to 20 kHz, each as many times the
/// one before.
pub(crate) fn audible(i: usize, count: usize) -> f64 {
    20.0 * pow10(3.0 * i as f64 / (count - 1) as f64)
}
