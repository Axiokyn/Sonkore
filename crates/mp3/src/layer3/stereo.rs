//! Joint stereo: left and right out of what the two channels share.

use super::bands::Parts;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::LazyLock;

/// The position of a part that isn't intensity.
pub const NOWHERE: u8 = 255;
/// The position with the same gain on both sides, in MPEG 1 and later.
const MIDDLE: [u8; 2] = [3, 0];

/// What the channels' bits of the header and the right channel say.
pub struct Intensity<'a> {
    /// Where each part is between left and right, or `NOWHERE`.
    pub places: &'a [u8; 40],
    /// Which of the scales of `GAINS` they are in.
    pub scale: usize,
}

/// Left and right gains of each position: MPEG 1's, and the two scales of MPEG 2.
static GAINS: LazyLock<[Vec<[f64; 2]>; 3]> = LazyLock::new(|| {
    let first = |place: usize| {
        let (sin, cos) = (PI / 12.0 * place as f64).sin_cos();
        if place == 6 { [1.0, 0.0] } else { [sin / (sin + cos), cos / (sin + cos)] }
    };
    let later = |place: usize, step: f64| {
        let less = (-step * place.div_ceil(2) as f64).exp2();
        if place % 2 == 1 { [less, 1.0] } else { [1.0, less] }
    };
    [(0..7).map(first).collect(), (0..32).map(|p| later(p, 0.25)).collect(), (0..32).map(|p| later(p, 0.5)).collect()]
});

pub fn middle_side(left: &mut [f64], right: &mut [f64]) {
    for (l, r) in left.iter_mut().zip(right) {
        (*l, *r) = ((*l + *r) * FRAC_1_SQRT_2, (*l - *r) * FRAC_1_SQRT_2);
    }
}

/// Intensity: above the last frequency of the right channel, its scale
/// factors say where to put the left one's sound. The rest is middle and side
/// if `sides`.
pub fn intensity(parts: &Parts, how: &Intensity, sides: bool, left: &mut [f64; 576], right: &mut [f64; 576]) {
    // The first part of each window from which all is zero.
    let silent = |part: usize, right: &[f64; 576]| right[parts.range(part)].iter().all(|&x| x == 0.0);
    let mut from = [0; 3];
    if parts.long < parts.count {
        for (window, from) in from.iter_mut().enumerate() {
            *from = parts.count + window;
            while *from >= parts.long + 3 && silent(*from - 3, right) {
                *from -= 3;
            }
        }
    }
    // The long ones, only if all the short ones are silent.
    let mut from_long = parts.long;
    if (0..3).all(|window| parts.long == parts.count || from[window] == parts.long + window) {
        while from_long > 0 && silent(from_long - 1, right) {
            from_long -= 1;
        }
    }
    for part in 0..parts.count {
        let (from, step) = if part < parts.long { (from_long, 1) } else { (from[(part - parts.long) % 3], 3) };
        // The last band has no scale factor: it takes the one below or, if that
        // one isn't intensity, the middle.
        let place = match part {
            _ if part < from => NOWHERE,
            _ if part + step < parts.count => how.places[part],
            _ if part - step >= from => how.places[part - step],
            _ => MIDDLE[usize::from(how.scale != 0)],
        };
        let range = parts.range(part);
        let (left, right) = (&mut left[range.clone()], &mut right[range]);
        if let Some(&[to_left, to_right]) = GAINS[how.scale].get(usize::from(place)) {
            for (l, r) in left.iter_mut().zip(right) {
                (*l, *r) = (*l * to_left, *l * to_right);
            }
        } else if sides {
            middle_side(left, right);
        }
    }
}
