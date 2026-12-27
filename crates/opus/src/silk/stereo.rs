//! Middle and side of the speech model (sections 4.2.7.1, 4.2.7.2 and 4.2.8).

use super::fixed::{mul16, round};
use super::indices::Form;
use super::tables::{MID_ONLY, STEREO_JOINT, STEREO_WEIGHTS, UNIFORM_3, UNIFORM_5};
use crate::range::Range;

#[derive(Default)]
pub struct Stereo {
    /// How much of the side is told by the middle, low and whole, in 1/8192.
    pub weights: [i32; 2],
    /// The last two samples of middle and side.
    ends: [[f64; 2]; 2],
}

/// Reads how much of the side the middle tells.
pub fn read_weights(range: &mut Range) -> [i32; 2] {
    let joint = range.pick(&STEREO_JOINT);
    let weights = [joint / 5, joint % 5].map(|high| {
        let at = 3 * high + range.pick(&UNIFORM_3);
        let step = range.pick(&UNIFORM_5) as i32;
        let low = STEREO_WEIGHTS[at] as i32;
        low + mul16(STEREO_WEIGHTS[at + 1] as i32 - low, 6554) * (2 * step + 1)
    });
    [weights[0] - weights[1], weights[1]]
}

pub fn read_middle_only(range: &mut Range) -> bool {
    range.pick(&MID_ONLY) != 0
}

impl Stereo {
    /// What a stream does when it goes from one channel to two.
    pub fn forget_side(&mut self) {
        self.weights = [0; 2];
        self.ends[1] = [0.0; 2];
    }

    /// Puts the last two samples of one channel before the new ones: mono has
    /// the same delay as stereo.
    pub fn pass(&mut self, line: &mut [f64], len: usize) {
        line[..2].copy_from_slice(&self.ends[0]);
        self.ends[0].copy_from_slice(&line[len..len + 2]);
    }

    /// Makes left and right of middle and side, from the second sample to the
    /// last but one.
    pub fn unmix(&mut self, middle: &mut [f64], side: &mut [f64], weights: [i32; 2], form: Form) {
        let len = form.len();
        for (line, ends) in [&mut *middle, &mut *side].into_iter().zip(&mut self.ends) {
            line[..2].copy_from_slice(ends);
            ends.copy_from_slice(&line[len..len + 2]);
        }
        // From the weights of the last frame to these in 8 ms. The steps are
        // rounded because those of the encoder are: this undoes what it did.
        let way = 8 * form.rate;
        let part = (1 << 16) / way as i32;
        let steps = [0, 1].map(|w| round((weights[w] - self.weights[w]) * part, 16));
        let mut before = middle[0];
        for i in 0..len {
            for w in 0..2 {
                self.weights[w] = if i < way { self.weights[w] + steps[w] } else { weights[w] };
            }
            let [low, whole] = self.weights.map(|weight| weight as f64 / 8192.0);
            let m = middle[i + 1];
            let s = side[i + 1] + low * 0.25 * (before + 2.0 * m + middle[i + 2]) + whole * m;
            before = m;
            middle[i + 1] = m + s;
            side[i + 1] = m - s;
        }
        self.weights = weights;
    }
}
