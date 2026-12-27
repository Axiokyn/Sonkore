//! From subbands to sound, in real numbers: a cosine transform of each set of
//! 32 (or 64) samples and a window over the last 16 of them.

use sonkore_fft::Dct4;

use crate::tables::windows;

/// Transforms that the window covers.
const SPAN: usize = 16;

/// What a channel's filter remembers.
#[derive(Clone)]
pub struct Past {
    /// The last transforms, each ordered twice as the window wants it.
    ring: Vec<f64>,
    /// Where the last one is.
    at: usize,
    /// Half of the next output, already added up.
    next: Vec<f64>,
}

/// The filterbank of `bands` subbands: 32, or 64 at a double rate.
pub struct Bank {
    bands: usize,
    dct: Dct4,
    window: Vec<f64>,
    pasts: Vec<Past>,
    input: Vec<f64>,
    turned: Vec<f64>,
}

impl Bank {
    pub fn new(bands: usize, channels: usize) -> Bank {
        let past = Past { ring: vec![0.0; 2 * bands * SPAN], at: 0, next: vec![0.0; bands] };
        Bank {
            bands,
            dct: Dct4::new(bands),
            window: vec![0.0; 2 * bands * SPAN / 2],
            pasts: vec![past; channels],
            input: vec![0.0; bands],
            turned: vec![0.0; bands],
        }
    }

    /// Takes the window for the next frame.
    pub fn set(&mut self, perfect: bool) {
        // The subbands have full scale at 2^23. The sum of the transform is
        // as the tables expect it for 32 bands, and half for 64.
        let (table, gain): (&[f64], f64) = match (self.bands, perfect) {
            (64, _) => (&windows::WINDOW_64, 1.0 / 65536.0),
            (_, true) => (&windows::PERFECT, 1.0 / 131072.0),
            (_, false) => (&windows::NON_PERFECT, 1.0 / 131072.0),
        };
        // The table was made for transforms with other signs.
        for (i, (to, from)) in self.window.iter_mut().zip(table).enumerate() {
            let first = i / (self.bands / 2) % 4 == 0;
            *to = if first { from * gain } else { -from * gain };
        }
    }

    pub fn reset(&mut self) {
        self.pasts.iter_mut().for_each(Past::reset);
    }

    /// Channel `ch` starts again.
    pub fn reset_channel(&mut self, ch: usize) {
        self.pasts[ch].reset();
    }

    /// One sample of each subband into as many of sound. `take` gives the
    /// one of a subband.
    #[inline]
    pub fn turn(&mut self, ch: usize, take: impl Fn(usize) -> f64, out: &mut [f64]) {
        let bands = self.bands;
        for (band, x) in self.input.iter_mut().enumerate() {
            // The cosines of the format are those of a DCT-IV but for these
            // signs.
            *x = if band % 4 % 3 == 0 { take(band) } else { -take(band) };
        }
        self.dct.transform(&self.input, &mut self.turned);
        self.pasts[ch].turn(&self.window, &self.turned, &mut out[..bands]);
    }
}

impl Past {
    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.next.fill(0.0);
    }

    fn turn(&mut self, window: &[f64], turned: &[f64], out: &mut [f64]) {
        let bands = turned.len();
        let half = bands / 2;
        self.at = (self.at + SPAN - 1) % SPAN;
        let last = &mut self.ring[self.at * 2 * bands..][..2 * bands];
        let (now, later) = last.split_at_mut(bands);
        for i in 0..half {
            now[i] = turned[half + i];
            now[half + i] = turned[bands - 1 - i];
            later[i] = turned[half - 1 - i];
            later[half + i] = turned[i];
        }
        out.copy_from_slice(&self.next);
        self.next.fill(0.0);
        // Every other transform: the ones between serve the next output.
        for (i, window) in window.chunks_exact(2 * bands).enumerate() {
            let from = (self.at + 2 * i) % SPAN;
            let (now, later) = self.ring[from * 2 * bands..][..2 * bands].split_at(bands);
            let (window_now, window_later) = window.split_at(bands);
            add_products(out, window_now, now);
            add_products(&mut self.next, window_later, later);
        }
    }
}

#[inline(always)]
fn add_products(out: &mut [f64], a: &[f64], b: &[f64]) {
    for ((out, a), b) in out.iter_mut().zip(a).zip(b) {
        *out += a * b;
    }
}

/// The bass channel at the rate of the others. `bass` starts with the past
/// samples. `sparse`: 128 times fewer samples and not 64.
pub fn raise_bass(bass: &[f64], past: usize, sparse: bool, out: &mut [f64]) {
    let (table, taps) = if sparse { (&windows::LFE_128, 4) } else { (&windows::LFE_64, 8) };
    // The tables are for full scale at 1.
    const GAIN: f64 = 1.0 / 8388608.0;
    let phases = 256 / taps;
    for (i, out) in out.chunks_exact_mut(2 * phases).enumerate() {
        let last = &bass[past + i + 1 - taps..=past + i];
        let (first, second) = out.split_at_mut(phases);
        for (out, by) in first.iter_mut().zip(table.chunks_exact(taps)) {
            *out = last.iter().rev().zip(by).map(|(x, c)| x * c).sum::<f64>() * GAIN;
        }
        for (out, by) in second.iter_mut().zip(table.rchunks_exact(taps)) {
            *out = last.iter().zip(by).map(|(x, c)| x * c).sum::<f64>() * GAIN;
        }
    }
}

/// Doubles the rate of the bass channel in place: `sound` starts with half of
/// its length filled.
pub fn double_bass(sound: &mut [f64], last: &mut f64) {
    let half = sound.len() / 2;
    sound.copy_within(..half, half);
    for i in 0..half {
        let x = sound[half + i];
        // The place it goes to has been read already.
        sound[2 * i] = 0.25 * x + 0.75 * *last;
        sound[2 * i + 1] = 0.75 * x + 0.25 * *last;
        *last = x;
    }
}
