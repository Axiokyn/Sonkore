//! Prediction in the Main profile: each coefficient of a long window from
//! the same one in the two frames before, with a filter that adapts itself.
//!
//! Encoder and decoder have to reach the same numbers, so the standard sets
//! the arithmetic: what is kept from frame to frame is single precision cut
//! to its 16 highest bits. The operations are those of FFmpeg's
//! `aacdec_float_prediction.h` (LGPL-2.1+), but between two roundings they
//! are done in double: only so do all the official vectors come out exact,
//! where in single some drift away by -80 to -100 dB.

use crate::Error;
use crate::bits::Bits;
use crate::channel::{Channel, NOISE, Setup};
use crate::tables::bands;

/// Which bands use it in this frame.
#[derive(Clone)]
pub struct Prediction {
    used: u64,
    /// The group of predictors that starts afresh after it, from 1.
    reset: Option<usize>,
}

/// Predictors are started afresh by groups of one in so many.
const GROUPS: usize = 30;

impl Prediction {
    pub fn read(bits: &mut Bits, setup: &Setup, count: usize) -> Result<Prediction, Error> {
        let reset = match bits.bit() {
            true => match bits.get(5) as usize {
                group @ 1..=GROUPS => Some(group),
                _ => return Err(Error::Invalid("a group of predictors that does not exist")),
            },
            false => None,
        };
        let mut used = 0;
        for band in 0..count.min(usize::from(bands::PREDICTED[setup.index])) {
            used |= u64::from(bits.bit()) << band;
        }
        Ok(Prediction { used, reset })
    }
}

#[derive(Clone, Copy)]
struct Predictor {
    r: [f32; 2],
    cor: [f32; 2],
    var: [f32; 2],
}

impl Predictor {
    const NEW: Predictor = Predictor { r: [0.0; 2], cor: [0.0; 2], var: [1.0; 2] };
}

pub struct Predictors(Vec<Predictor>);

impl Predictors {
    pub fn new(setup: &Setup) -> Predictors {
        let edges = crate::channel::Windows::new(setup).edges;
        Predictors(vec![Predictor::NEW; usize::from(edges[usize::from(bands::PREDICTED[setup.index])])])
    }

    pub fn reset(&mut self) {
        self.0.fill(Predictor::NEW);
    }

    /// Adds what is predicted to the bands that ask for it, and learns from
    /// all of them.
    pub fn run(&mut self, channel: &mut Channel) {
        let windows = &channel.windows;
        if windows.short() {
            return self.reset();
        }
        let used = windows.prediction.as_ref().map_or(0, |p| p.used);
        let mut from = 0;
        for (band, &edge) in windows.edges[1..].iter().enumerate() {
            let to = usize::from(edge).min(self.0.len());
            let add = used >> band & 1 != 0;
            // Noise says nothing of the next frame.
            let noise = band < windows.bands && channel.books[band] == NOISE;
            for (x, predictor) in channel.spectrum[from..to].iter_mut().zip(&mut self.0[from..to]) {
                if noise {
                    *predictor = Predictor::NEW;
                } else {
                    *x = predictor.step(*x, add);
                }
            }
            from = to;
        }
        if let Some(group) = windows.prediction.as_ref().and_then(|p| p.reset) {
            self.0.iter_mut().skip(group - 1).step_by(GROUPS).for_each(|p| *p = Predictor::NEW);
        }
    }
}

fn cut(x: f64) -> f32 {
    f32::from_bits((x as f32).to_bits() & 0xFFFF_0000)
}

fn round(x: f32) -> f32 {
    f32::from_bits(x.to_bits().wrapping_add(0x8000) & 0xFFFF_0000)
}

/// To the nearest, and from the middle to the even one.
fn round_even(x: f32) -> f32 {
    let bits = x.to_bits();
    f32::from_bits(bits.wrapping_add(0x7FFF + (bits & 1)) & 0xFFFF_0000)
}

impl Predictor {
    #[inline(always)]
    fn step(&mut self, x: f64, add: bool) -> f64 {
        const A: f64 = 0.953125;
        const ALPHA: f64 = 0.90625;
        let (r, cor, var) = (self.r.map(f64::from), self.cor.map(f64::from), self.var.map(f64::from));
        let k = |i: usize| if var[i] > 1.0 { cor[i] * f64::from(round_even((A / var[i]) as f32)) } else { 0.0 };
        let (k0, k1) = (k(0), k(1));
        let x = if add { x + f64::from(round((k0 * r[0] + k1 * r[1]) as f32)) } else { x };
        let e0 = f64::from(x as f32);
        let e1 = e0 - k0 * r[0];
        *self = Predictor {
            r: [cut(A * e0), cut(A * (r[0] - k0 * e0))],
            cor: [cut(ALPHA * cor[0] + r[0] * e0), cut(ALPHA * cor[1] + r[1] * e1)],
            var: [
                cut(ALPHA * var[0] + 0.5 * (r[0] * r[0] + e0 * e0)),
                cut(ALPHA * var[1] + 0.5 * (r[1] * r[1] + e1 * e1)),
            ],
        };
        x
    }
}
