//! From frequencies to sound: each block's transform, and its lapping with
//! the block before.
//!
//! The transform to the time domain gives, for n frequencies, 2n samples that
//! only have n different ones: the halves of the cosine transform of the
//! fourth kind, straight and mirrored. They are kept that way until they are
//! lapped.

use sonkore_fft::Dct4;
use std::f64::consts::FRAC_PI_2;

pub struct Transform {
    dct: Dct4,
    /// The rising half of the window, as long as the frequencies.
    window: Vec<f64>,
}

impl Transform {
    pub fn new(block: usize) -> Transform {
        let n = block / 2;
        let window = |i: usize| {
            let sine = ((i as f64 + 0.5) / n as f64 * FRAC_PI_2).sin();
            (FRAC_PI_2 * sine * sine).sin()
        };
        Transform { dct: Dct4::new(n), window: (0..n).map(window).collect() }
    }

    pub fn run(&mut self, spectrum: &[f64], flat: &mut [f64]) {
        self.dct.transform(spectrum, flat);
    }
}

/// The samples between the centres of two blocks: a quarter of each block.
/// `past` is the first half of the previous block's transform, and `now` the
/// second half of this one's. The slope is the shorter block's.
pub fn lap(past: &[f64], now: &[f64], slope: &Transform, out: &mut [f64]) {
    let window = &slope.window;
    let half = window.len() / 2;
    let (falling, rising) = out.split_at_mut(past.len());
    let (inner_past, outer_past) = past.split_at(half);
    let (outer_now, inner_now) = now.split_at(now.len() - half);
    // Outside the slope each block is alone.
    falling.iter_mut().zip(outer_past.iter().rev()).for_each(|(out, past)| *out = -past);
    rising[half..].iter_mut().zip(outer_now.iter().rev()).for_each(|(out, now)| *out = -now);
    // Inside, from its middle outwards, the two samples at the same distance
    // come from the same two numbers.
    let falling = falling[outer_past.len()..].iter_mut().rev();
    let sounds = inner_past.iter().zip(inner_now.iter().rev());
    let windows = window[..half].iter().rev().zip(&window[half..]);
    for (((left, right), (past, now)), (low, high)) in falling.zip(&mut rising[..half]).zip(sounds).zip(windows) {
        *left = now * low - past * high;
        *right = -(past * low + now * high);
    }
}
