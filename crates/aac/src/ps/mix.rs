//! How two channels are made of the sound and the unlike one (8.6.4.6): a
//! matrix for each band, that goes in a straight line from one envelope's to
//! the next one's.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, SQRT_2};
use std::sync::LazyLock;

use super::data::{BANDS, BETWEEN, Frame, LIKENESS, OVERALL, SHARE};
use super::{ROW, maps};

/// Of the left channel, of the right one; first the part of the sound and
/// then that of the unlike one.
type Matrix = [f64; 4];

/// The shares in dB of the coarse steps, from the middle up, and of the fine
/// ones.
const COARSE: [f64; 8] = [0.0, 2.0, 4.0, 7.0, 10.0, 14.0, 18.0, 25.0];
const FINE: [f64; 16] = [0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 13.0, 16.0, 19.0, 22.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0];
/// The likeness that each value stands for.
const LIKE: [f64; 8] = [1.0, 0.937, 0.84118, 0.60092, 0.36764, 0.0, -0.589, -1.0];

/// By fine or coarse, share (its middle is 15), likeness, and which of the two
/// ways to make them.
static MATRICES: LazyLock<Box<[[[[Matrix; 2]; 8]; 31]; 2]>> = LazyLock::new(|| {
    let mut all = Box::new([[[[[0.0; 4]; 2]; 8]; 31]; 2]);
    for (fine, all) in all.iter_mut().enumerate() {
        let steps: &[f64] = if fine == 1 { &FINE } else { &COARSE };
        for (share, all) in all.iter_mut().enumerate() {
            let step = steps[(share.abs_diff(15)).min(steps.len() - 1)];
            let ratio = 10f64.powf(if share < 15 { -step } else { step } / 20.0);
            for (like, ways) in all.iter_mut().enumerate() {
                *ways = [apart(ratio, LIKE[like]), turned(ratio, LIKE[like])];
            }
        }
    }
    all
});

/// Each channel is turned to its side until they are as unlike as they should.
fn apart(ratio: f64, like: f64) -> Matrix {
    let right = SQRT_2 / (1.0 + ratio * ratio).sqrt();
    let left = right * ratio;
    let a = 0.5 * like.acos();
    let b = a * (right - left) * FRAC_1_SQRT_2;
    [left * (b + a).cos(), right * (b - a).cos(), left * (b + a).sin(), right * (b - a).sin()]
}

/// The two sounds are the main and the lesser axis of what the channels are,
/// which is turned into place.
fn turned(ratio: f64, like: f64) -> Matrix {
    let like = like.max(0.05);
    let a = if ratio == 1.0 {
        FRAC_PI_4
    } else {
        let a = 0.5 * (2.0 * ratio * like).atan2(ratio * ratio - 1.0);
        if a < 0.0 { a + FRAC_PI_2 } else { a }
    };
    let both = ratio + 1.0 / ratio;
    let round = (1.0 + (4.0 * like * like - 4.0) / (both * both)).clamp(0.0, 1.0).sqrt();
    let b = ((1.0 - round) / (1.0 + round)).sqrt().atan();
    [SQRT_2 * a.cos() * b.cos(), SQRT_2 * a.sin() * b.cos(), -SQRT_2 * a.sin() * b.sin(), SQRT_2 * a.cos() * b.sin()]
}

/// The matrices of all the values, real and imaginary part.
#[derive(Clone, Copy)]
pub struct Mix {
    parts: [[[f64; BANDS]; 4]; 2],
    /// There is an imaginary part.
    phases: bool,
}

impl Mix {
    /// The sound in the middle.
    pub const MIDDLE: Mix = {
        let (one, none) = ([1.0; BANDS], [0.0; BANDS]);
        Mix { parts: [[one, one, none, none], [none; 4]], phases: false }
    };

    /// The same for another number of bands.
    pub fn remap(&mut self, many: bool) {
        for part in self.parts.as_flattened_mut() {
            *part = if many { maps::widen(part) } else { maps::narrow(part) };
        }
    }
}

/// The phases of the last two envelopes, in eighths of a turn: between the
/// channels and of both.
pub type Past = [[[i32; BANDS]; 2]; 2];

pub const STRAIGHT: Past = [[[0; BANDS]; 2]; 2];

/// What an envelope asks for.
pub fn mix(frame: &Frame, envelope: usize, many: bool, past: &mut Past) -> Mix {
    let (header, set) = (&frame.header, &frame.sets[envelope]);
    let of = |kind: usize| maps::spread(&set[kind], header.counts[kind], many);
    let (shares, likes) = (of(SHARE), of(LIKENESS));
    let mut mix = Mix { parts: [[[0.0; BANDS]; 4]; 2], phases: false };
    let table = &MATRICES[usize::from(header.fine)];
    for band in 0..if many { 34 } else { 20 } {
        let share = (shares[band] + 15).clamp(0, 30) as usize;
        let matrix = &table[share][likes[band].clamp(0, 7) as usize][usize::from(header.turned)];
        (0..4).for_each(|i| mix.parts[0][i][band] = matrix[i]);
    }
    let phases = [of(BETWEEN), of(OVERALL)];
    let bands = if many { 17 } else { 11 };
    if [&phases, &past[0], &past[1]].iter().all(|p| p.iter().all(|p| p[..bands].iter().all(|x| *x == 0))) {
        return mix;
    }
    mix.phases = true;
    for band in 0..bands {
        // Smoothed with the two before, the older the less.
        let [between, overall] = [0, 1].map(|kind| {
            let turn = |phase: i32| (f64::from(phase) * FRAC_PI_4).sin_cos();
            let (a, b, c) = (turn(past[0][kind][band]), turn(past[1][kind][band]), turn(phases[kind][band]));
            let (im, re) = (0.25 * a.0 + 0.5 * b.0 + c.0, 0.25 * a.1 + 0.5 * b.1 + c.1);
            let size = re.hypot(im);
            (re / size, im / size)
        });
        let left = overall;
        let right = (overall.0 * between.0 + overall.1 * between.1, overall.1 * between.0 - overall.0 * between.1);
        for (i, turn) in [left, right, left, right].into_iter().enumerate() {
            let size = mix.parts[0][i][band];
            mix.parts[0][i][band] = size * turn.0;
            mix.parts[1][i][band] = size * turn.1;
        }
    }
    *past = [past[1], phases];
    mix
}

/// The way from one envelope's matrices to the next one's, for each band.
pub struct Way {
    now: [[[f64; ROW]; 4]; 2],
    step: [[[f64; ROW]; 4]; 2],
    phases: bool,
}

impl Way {
    pub const NEW: Way = Way { now: [[[0.0; ROW]; 4]; 2], step: [[[0.0; ROW]; 4]; 2], phases: false };

    /// `follows` says which value each band takes, and `mirrored` which ones
    /// have negative frequencies: there the phases are the other way round.
    pub fn set(&mut self, from: &Mix, to: &Mix, slots: usize, follows: &[u8], mirrored: std::ops::Range<usize>) {
        self.phases = from.phases || to.phases;
        for part in 0..if self.phases { 2 } else { 1 } {
            for i in 0..4 {
                let (from, to) = (&from.parts[part][i], &to.parts[part][i]);
                let (now, step) = (&mut self.now[part][i], &mut self.step[part][i]);
                for (k, &band) in follows.iter().enumerate() {
                    let sign = if part == 1 && mirrored.contains(&k) { -1.0 } else { 1.0 };
                    let (from, to) = (sign * from[usize::from(band)], sign * to[usize::from(band)]);
                    now[k] = from;
                    step[k] = (to - from) / slots as f64;
                }
            }
        }
    }

    /// One slot of each channel.
    #[inline(always)]
    pub fn run(&mut self, x: &[[f64; ROW]; 2], unlike: &[[f64; ROW]; 2], y: &mut [[[f64; ROW]; 2]; 2]) {
        for part in 0..if self.phases { 2 } else { 1 } {
            for (now, step) in self.now[part].iter_mut().zip(&self.step[part]) {
                now.iter_mut().zip(step).for_each(|(now, step)| *now += step);
            }
        }
        for (side, y) in y.iter_mut().enumerate() {
            let [now, turned] = &self.now;
            let (a, b) = (&now[side], &now[side + 2]);
            for (y, (x, unlike)) in y.iter_mut().zip(x.iter().zip(unlike)) {
                for k in 0..ROW {
                    y[k] = a[k] * x[k] + b[k] * unlike[k];
                }
            }
            if self.phases {
                let (a, b) = (&turned[side], &turned[side + 2]);
                for k in 0..ROW {
                    y[0][k] -= a[k] * x[1][k] + b[k] * unlike[1][k];
                    y[1][k] += a[k] * x[0][k] + b[k] * unlike[0][k];
                }
            }
        }
    }
}
