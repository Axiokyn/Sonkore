//! From coefficients to samples: the inverse MDCT and its window.

use std::f64::consts::PI;

use sonkore_fft::Dct4;

/// Samples of a block.
pub const BLOCK: usize = 256;
const HALF: usize = BLOCK / 2;

/// What a block leaves for the next one of its channel.
pub type Tail = [f64; HALF];

pub struct Filterbank {
    long: Dct4,
    short: Dct4,
    /// The rising half of the window.
    window: [f64; BLOCK],
}

impl Filterbank {
    pub fn new() -> Filterbank {
        Filterbank { long: Dct4::new(BLOCK), short: Dct4::new(HALF), window: window() }
    }

    /// Turns the coefficients of a block (with `short`, those of two of half
    /// the length, one of each in turn) into its samples.
    pub fn play(&mut self, x: &[f64; BLOCK], short: bool, tail: &mut Tail, out: &mut [f64]) {
        let mut flat = [0.0; BLOCK];
        if short {
            let (pairs, _) = x.as_chunks::<2>();
            let mut halves = [[0.0; HALF]; 2];
            let [even, odd] = &mut halves;
            for ((pair, a), b) in pairs.iter().zip(even).zip(odd) {
                [*a, *b] = *pair;
            }
            let (back, front) = flat.split_at_mut(HALF);
            self.short.transform(&halves[0], front);
            self.short.transform(&halves[1], back);
        } else {
            self.long.transform(x, &mut flat);
        }
        let (back, front) = flat.split_at(HALF);
        let (rise, fall) = self.window.split_at(HALF);
        let (first, last) = out[..BLOCK].split_at_mut(HALF);
        let samples = first.iter_mut().zip(last.iter_mut().rev());
        let windows = rise.iter().zip(fall.iter().rev());
        for (((a, b), (low, high)), (now, before)) in samples.zip(windows).zip(front.iter().zip(tail.iter().rev())) {
            *a = 2.0 * (before * high - now * low);
            *b = 2.0 * (now * high + before * low);
        }
        tail.copy_from_slice(back);
    }

    /// The end of a channel after which nothing comes.
    pub fn finish(&self, tail: &Tail, out: &mut [f64]) {
        let (rise, fall) = self.window.split_at(HALF);
        let (first, last) = out[..BLOCK].split_at_mut(HALF);
        for (i, before) in tail.iter().rev().enumerate() {
            first[i] = 2.0 * before * fall[HALF - 1 - i];
            last[HALF - 1 - i] = 2.0 * before * rise[i];
        }
    }
}

/// Kaiser-Bessel derived, with an alpha of 5.
fn window() -> [f64; BLOCK] {
    let bessel = |x: f64| {
        let quarter = x * x / 4.0;
        let terms = (1..60).scan(1.0, |term, k| {
            *term *= quarter / f64::from(k * k);
            Some(*term)
        });
        1.0 + terms.sum::<f64>()
    };
    let n = BLOCK as f64;
    let kaiser = |i: usize| bessel(5.0 * PI * (1.0 - (2.0 * i as f64 / n - 1.0).powi(2)).sqrt());
    let total: f64 = (0..=BLOCK).map(kaiser).sum();
    let mut sum = 0.0;
    std::array::from_fn(|i| {
        sum += kaiser(i);
        (sum / total).sqrt()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The formula of the standard (clause 6.9.4), sample by sample: the
    /// second half of the first block plus the first half of the next.
    #[test]
    fn plays_what_the_standard_says() {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            f64::from(state.cast_signed()) / f64::from(1u32 << 31)
        };
        let blocks: Vec<[f64; BLOCK]> = (0..4).map(|_| std::array::from_fn(|_| next())).collect();
        let kinds = [false, true, true, false];
        let window = window();
        let mut expected = vec![0.0; 5 * BLOCK];
        for (block, (x, short)) in blocks.iter().zip(kinds).enumerate() {
            for n in 0..2 * BLOCK {
                let rise = |i: usize| if i < BLOCK { window[i] } else { window[2 * BLOCK - 1 - i] };
                let y: f64 = if short {
                    // The first transform has the first half of the window.
                    let (which, at, shift) = if n < BLOCK { (0, n, 0.0) } else { (1, n - BLOCK, 2.0) };
                    (0..HALF)
                        .map(|k| {
                            let k2 = (2 * k + 1) as f64;
                            let angle =
                                2.0 * PI / (4 * BLOCK) as f64 * (2 * at + 1) as f64 * k2 + PI / 4.0 * k2 * shift;
                            x[2 * k + which] * angle.cos()
                        })
                        .sum()
                } else {
                    (0..BLOCK)
                        .map(|k| {
                            let k2 = (2 * k + 1) as f64;
                            x[k] * (2.0 * PI / (8 * BLOCK) as f64 * (2 * n + 1) as f64 * k2 + PI / 4.0 * k2).cos()
                        })
                        .sum()
                };
                expected[block * BLOCK + n] += -2.0 * y * rise(n);
            }
        }
        let mut bank = Filterbank::new();
        let mut tail = [0.0; HALF];
        let mut out = [0.0; BLOCK];
        for (block, (x, short)) in blocks.iter().zip(kinds).enumerate() {
            bank.play(x, short, &mut tail, &mut out);
            for (a, b) in out.iter().zip(&expected[block * BLOCK..]) {
                assert!((a - b).abs() < 1e-10, "{a} is not {b} in block {block}");
            }
        }
        bank.finish(&tail, &mut out);
        assert!(out.iter().zip(&expected[4 * BLOCK..]).all(|(a, b)| (a - b).abs() < 1e-10));
    }

    #[test]
    fn halves_of_the_window_add_to_one() {
        let window = window();
        assert!((0..BLOCK).all(|i| (window[i].powi(2) + window[BLOCK - 1 - i].powi(2) - 1.0).abs() < 1e-14));
        // Out of table 6.33.
        for (i, w) in [(0, 0.00014), (10, 0.0022), (50, 0.07261), (100, 0.4403), (128, 0.7115), (200, 0.99558)] {
            assert!((window[i] - w).abs() < 0.6e-5, "{i}");
        }
    }
}
