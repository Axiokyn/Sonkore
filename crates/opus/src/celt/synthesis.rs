//! From coefficients to sound (sections 4.3.6 to 4.3.8): inverse transform,
//! the filter that brings the pitch out, and the de-emphasis.

use std::f64::consts::FRAC_PI_2;
use std::sync::LazyLock;

use sonkore_fft::Dct4;

use super::tables::COMB_TAPS;
use crate::settle;

/// Frames that a block shares with the next one, and the length of the shortest.
pub const OVERLAP: usize = 120;
/// Sound kept per channel: what the pitch search of a lost packet looks at.
pub const KEPT: usize = 2048;

/// The first half of the window; the second is its mirror.
pub static WINDOW: LazyLock<[f64; OVERLAP]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let sin = (FRAC_PI_2 * (i as f64 + 0.5) / OVERLAP as f64).sin();
        (FRAC_PI_2 * sin * sin).sin()
    })
});

/// The transforms of blocks of 2.5, 5, 10 and 20 ms.
pub struct Transforms {
    sizes: [Dct4; 4],
    folded: Vec<f64>,
    block: Vec<f64>,
}

impl Transforms {
    pub fn new() -> Transforms {
        let sizes = std::array::from_fn(|log| Dct4::new(OVERLAP << log));
        Transforms { sizes, folded: vec![0.0; OVERLAP * 8], block: vec![0.0; OVERLAP] }
    }

    /// Adds a frame of `1 << log` times 2.5 ms, in `blocks` interleaved short
    /// blocks or a long one, to what the last one left at the start of `out`,
    /// and leaves there its own tail, of [`OVERLAP`].
    pub fn add(&mut self, x: &[f64], log: usize, blocks: usize, out: &mut [f64]) {
        out[OVERLAP..].fill(0.0);
        if blocks == 1 {
            let folded = &mut self.folded[..x.len()];
            self.sizes[log].transform(x, folded);
            unfold(folded, out);
            return;
        }
        for i in 0..blocks {
            for (to, from) in self.block.iter_mut().zip(x[i..].iter().step_by(blocks)) {
                *to = *from;
            }
            let folded = &mut self.folded[..OVERLAP];
            self.sizes[0].transform(&self.block, folded);
            unfold(folded, &mut out[i * OVERLAP..(i + 2) * OVERLAP]);
        }
    }
}

/// The transform gives each sample mixed with its mirror: with the window, the
/// mirrors of two blocks in a row cancel out. `out` begins and ends where the
/// window does.
fn unfold(folded: &[f64], out: &mut [f64]) {
    const HALF: usize = OVERLAP / 2;
    let n = folded.len();
    let window = &*WINDOW;
    let (rise, rest) = out.split_at_mut(OVERLAP);
    let (flat, fall) = rest.split_at_mut(n - OVERLAP);
    for i in 0..HALF {
        let (a, b) = (folded[n - HALF + i], folded[HALF - 1 - i]);
        rise[i] += window[i] * a;
        rise[OVERLAP - 1 - i] -= window[OVERLAP - 1 - i] * a;
        fall[i] -= window[OVERLAP - 1 - i] * b;
        fall[OVERLAP - 1 - i] -= window[i] * b;
    }
    for (out, x) in flat.iter_mut().zip(folded[HALF..n - HALF].iter().rev()) {
        *out = -x;
    }
}

/// The post-filter of a stretch of sound: echoes one pitch period later.
#[derive(Clone, Copy, PartialEq)]
pub struct Comb {
    pub period: usize,
    pub gain: f64,
    pub shape: usize,
}

impl Comb {
    pub const OFF: Comb = Comb { period: SHORTEST, gain: 0.0, shape: 0 };

    fn taps(&self) -> [f64; 3] {
        COMB_TAPS[self.shape].map(|tap| tap * self.gain)
    }
}

/// The shortest period of the filter.
const SHORTEST: usize = 15;

fn echo(x: &[f64], at: usize, period: usize, taps: &[f64; 3]) -> f64 {
    let past = &x[at - period - 2..at - period + 3];
    taps[0] * past[2] + taps[1] * (past[1] + past[3]) + taps[2] * (past[0] + past[4])
}

/// Filters `x` in place from `start` to `end`, going from one filter to the
/// next along the window.
pub fn comb(x: &mut [f64], start: usize, end: usize, from: Comb, to: Comb) {
    if from.gain == 0.0 && to.gain == 0.0 {
        return;
    }
    let (old, new) = (from.taps(), to.taps());
    let mut at = start;
    if from != to {
        for w in WINDOW.iter() {
            let w = w * w;
            x[at] += (1.0 - w) * echo(x, at, from.period, &old) + w * echo(x, at, to.period, &new);
            at += 1;
        }
    }
    if to.gain == 0.0 {
        return;
    }
    // In runs shorter than the period nothing depends on what is being written.
    while at < end {
        let run = (end - at).min(to.period - 2);
        let (past, now) = x.split_at_mut(at);
        let past = &past[at - to.period - 2..][..run + 4];
        for (x, p) in now[..run].iter_mut().zip(past.windows(5)) {
            *x += new[0] * p[2] + new[1] * (p[1] + p[3]) + new[2] * (p[0] + p[4]);
        }
        at += run;
    }
}

/// Takes from the [`OVERLAP`] samples at `start` what [`comb`] will add to them
/// on the way from one filter to the next.
pub fn uncomb(x: &mut [f64], start: usize, [from, to]: [Comb; 2]) {
    let (old, new) = (from.taps(), to.taps());
    for (i, w) in WINDOW.iter().enumerate().rev() {
        let (w, at) = (w * w, start + i);
        x[at] -= (1.0 - w) * echo(x, at, from.period, &old) + w * echo(x, at, to.period, &new);
    }
}

/// The encoder lifts the high frequencies before coding; this undoes it and
/// brings the full scale to 1.
pub fn deemphasise(x: &[f64], out: &mut [f64], memory: &mut f64) {
    for (out, x) in out.iter_mut().zip(x) {
        *memory = x + *memory * (27853.0 / 32768.0);
        *out = *memory / 32768.0;
    }
    *memory = settle(*memory);
}
