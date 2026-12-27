//! The shape of a band: a sum of pulses in a unit sphere (section 4.3.4).

use std::f64::consts::FRAC_PI_2;
use std::sync::LazyLock;

use crate::range::Range;

/// The most coefficients in one shape: the top band of 20 ms.
pub const WIDEST: usize = 176;
/// The most pulses.
const MOST: usize = 128;

/// In how many ways `k` pulses fit in `n` coefficients if the first one has a
/// pulse and it is positive, for rows of all `k` up to 129.
type Row = [u32; MOST + 2];

/// Rows for each number of coefficients. What does not fit in 32 bits is never
/// asked for: the encoder splits such bands.
static WAYS: LazyLock<Vec<Row>> = LazyLock::new(|| {
    let mut rows: Vec<Row> = vec![[0; MOST + 2]; WIDEST + 1];
    for n in 1..rows.len() {
        for k in 1..MOST + 2 {
            let ways = rows[n - 1][k].saturating_add(rows[n][k - 1]).saturating_add(rows[n - 1][k - 1]);
            rows[n][k] = if n == 1 { 1 } else { ways };
        }
    }
    rows
});

/// Reads where the pulses are, and gives the energy of what it wrote.
fn read(range: &mut Range, k: usize, x: &mut [f64]) -> f64 {
    let ways = &WAYS[..=x.len()];
    let last = &ways[x.len()];
    let mut index = range.uniform(last[k].saturating_add(last[k + 1]));
    let mut left = k;
    let mut energy = 0.0;
    for (x, row) in x.iter_mut().zip(ways[1..].iter().rev()) {
        let negative = index >= row[left + 1];
        if negative {
            index -= row[left + 1];
        }
        let before = left;
        while row[left] > index {
            left -= 1;
        }
        index -= row[left];
        let pulses = (before - left) as f64;
        energy += pulses * pulses;
        *x = if negative { -pulses } else { pulses };
    }
    energy
}

fn rotate(x: &mut [f64], stride: usize, cos: f64, sin: f64) {
    let pairs = x.len() - stride;
    let mut turn = |i: usize| {
        let (a, b) = (x[i], x[i + stride]);
        x[i + stride] = cos * b + sin * a;
        x[i] = cos * a - sin * b;
    };
    for i in 0..pairs {
        turn(i);
    }
    for i in (0..pairs.saturating_sub(stride)).rev() {
        turn(i);
    }
}

/// How far a shape is spread, so that few pulses do not sound like tones.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    None,
    Light,
    Normal,
    Aggressive,
}

fn spread_out(x: &mut [f64], blocks: usize, k: usize, spread: Spread) {
    let factor = match spread {
        Spread::None => return,
        Spread::Light => 15,
        Spread::Normal => 10,
        Spread::Aggressive => 5,
    };
    let len = x.len();
    if 2 * k >= len {
        return;
    }
    let gain = len as f64 / (len + factor * k) as f64;
    let (sin, cos) = (FRAC_PI_2 * 0.5 * gain * gain).sin_cos();
    // The square root of the length of a block, rounded.
    let mut far = 0;
    if len >= 8 * blocks {
        far = 1;
        while (far * far + far) * blocks + (blocks >> 2) < len {
            far += 1;
        }
    }
    for block in x.chunks_exact_mut(len / blocks) {
        if far > 0 {
            rotate(block, far, sin, cos);
        }
        rotate(block, 1, cos, sin);
    }
}

/// Reads a shape of `k` pulses with an energy of `gain` squared, and says which
/// of its blocks have something.
pub fn shape(range: &mut Range, x: &mut [f64], k: usize, spread: Spread, blocks: usize, gain: f64) -> u32 {
    let energy = read(range, k, x);
    let mut mask = 1;
    if blocks > 1 {
        mask = 0;
        for (i, block) in x.chunks_exact(x.len() / blocks).enumerate() {
            mask |= (block.iter().any(|&x| x != 0.0) as u32) << i;
        }
    }
    let scale = gain / energy.sqrt();
    for x in x.iter_mut() {
        *x *= scale;
    }
    spread_out(x, blocks, k, spread);
    mask
}

/// Brings a shape to an energy of `gain` squared.
pub fn normalise(x: &mut [f64], gain: f64) {
    let energy: f64 = x.iter().map(|x| x * x).sum::<f64>() + 1e-15;
    let scale = gain / energy.sqrt();
    for x in x {
        *x *= scale;
    }
}

/// The generator of noise that encoder and decoder share.
pub fn noise(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    *seed
}
