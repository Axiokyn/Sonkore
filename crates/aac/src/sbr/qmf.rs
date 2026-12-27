//! The filterbanks of SBR (4.6.18.4): 32 bands out of the decoded sound, and
//! sound out of 64 (or 32, when the output keeps the rate). All of them are
//! complex, and each slot is one DCT-IV of 64 points for each part.

use sonkore_fft::Dct4;

use super::tables::WINDOW;

/// Bands by time slots, with the real and the imaginary part apart so that
/// the loops over the bands go several at a time.
pub struct Slots {
    pub re: Vec<[f64; 64]>,
    pub im: Vec<[f64; 64]>,
}

impl Slots {
    pub fn new(count: usize) -> Slots {
        Slots { re: vec![[0.0; 64]; count], im: vec![[0.0; 64]; count] }
    }

    pub fn clear(&mut self) {
        self.re.fill([0.0; 64]);
        self.im.fill([0.0; 64]);
    }

    /// Moves the slots from `from` on to the start.
    pub fn back(&mut self, from: usize) {
        self.re.copy_within(from.., 0);
        self.im.copy_within(from.., 0);
    }
}

/// The window of 640 points. The table has its first half.
fn window(i: usize) -> f64 {
    match i {
        0..=320 => WINDOW[i],
        // Its signs change every 128, and there the two halves differ.
        384 | 512 => -WINDOW[640 - i],
        _ => WINDOW[640 - i],
    }
}

/// What both directions share.
pub struct Bank {
    dct: Dct4,
    /// The analysis window, every other point, backwards in blocks of 64.
    split: [[f64; 64]; 5],
    /// The synthesis one in blocks of a slot; the first `size` count.
    join: [[f64; 64]; 10],
    /// Samples made of each slot: 64, or 32 to keep the rate.
    pub size: usize,
}

impl Bank {
    pub fn new(down: bool) -> Bank {
        let size = if down { 32 } else { 64 };
        Bank {
            dct: Dct4::new(64),
            split: std::array::from_fn(|j| std::array::from_fn(|p| window(2 * (64 * j + 63 - p)))),
            join: std::array::from_fn(|j| std::array::from_fn(|i| window((size * j + i % size) * 64 / size))),
            size,
        }
    }

    /// The bands of the 32 samples that end the 320 given.
    pub fn split(&mut self, sound: &[f64; 320], re: &mut [f64; 64], im: &mut [f64; 64]) {
        let mut sum = [0.0; 64];
        for (block, window) in sound.as_chunks::<64>().0.iter().rev().zip(&self.split) {
            for ((y, x), w) in sum.iter_mut().zip(block).zip(window) {
                *y += x * w;
            }
        }
        // The newest is the first of the formula's.
        let u = |n: usize| sum[63 - n];
        let mut folded = [0.0; 64];
        folded[0] = u(0);
        for p in 1..32 {
            folded[2 * p] = -u(64 - p);
        }
        for n in 1..33 {
            folded[2 * n - 1] = u(n);
        }
        let mut y = [0.0; 64];
        self.dct.transform(&folded, &mut y);
        for k in 0..32 {
            re[k] = 2.0 * y[k];
            im[k] = -2.0 * y[63 - k];
        }
    }

    /// The samples of a slot, given in `ring` those of the slots before.
    fn join(&mut self, re: &[f64; 64], im: &[f64; 64], ring: &mut [f64], out: &mut [f64]) {
        let size = self.size;
        if size == 64 {
            let (mut c, mut s, mut turned) = ([0.0; 64], [0.0; 64], [0.0; 64]);
            self.dct.transform(re, &mut c);
            turned.iter_mut().zip(im.iter().rev()).for_each(|(y, x)| *y = *x);
            self.dct.transform(&turned, &mut s);
            s.iter_mut().skip(1).step_by(2).for_each(|s| *s = -*s);
            let (low, high) = ring[..128].split_at_mut(64);
            for ((y, c), s) in low.iter_mut().zip(&c).zip(&s) {
                *y = (s - c) / 64.0;
            }
            for ((y, c), s) in high.iter_mut().rev().zip(&c).zip(&s) {
                *y = (c + s) / 64.0;
            }
        } else {
            let (mut both, mut y) = ([0.0; 64], [0.0; 64]);
            both[..32].copy_from_slice(&re[..32]);
            both.iter_mut().rev().zip(&im[..32]).for_each(|(y, x)| *y = -*x);
            self.dct.transform(&both, &mut y);
            for n in 0..32 {
                ring[n] = -y[2 * n] / 64.0;
                ring[32 + n] = y[2 * (32 - n) - 1] / 64.0;
            }
        }
        out.fill(0.0);
        for (j, window) in self.join.iter().enumerate() {
            let from = j / 2 * 4 * size + if j % 2 == 1 { 3 * size } else { 0 };
            for ((y, v), w) in out.iter_mut().zip(&ring[from..from + size]).zip(window) {
                *y += v * w;
            }
        }
    }
}

/// One channel's way into bands.
pub struct Splitter(Vec<f64>);

/// Samples of the past that a slot needs.
const PAST: usize = 320 - 32;

impl Splitter {
    pub fn new(frame: usize) -> Splitter {
        Splitter(vec![0.0; PAST + frame])
    }

    pub fn clear(&mut self) {
        self.0.fill(0.0);
    }

    /// Writes the slots of a frame from slot `from` on.
    pub fn run(&mut self, bank: &mut Bank, sound: &[f64], slots: &mut Slots, from: usize) {
        self.0.copy_within(sound.len().., 0);
        self.0[PAST..].copy_from_slice(sound);
        for (slot, sound) in self.0.windows(320).step_by(32).enumerate() {
            let Ok(sound) = sound.try_into() else { continue };
            bank.split(sound, &mut slots.re[from + slot], &mut slots.im[from + slot]);
        }
    }
}

/// And its way back.
pub struct Joiner(Vec<f64>);

impl Joiner {
    pub fn new(bank: &Bank, slots: usize) -> Joiner {
        Joiner(vec![0.0; bank.size * (18 + 2 * slots)])
    }

    pub fn clear(&mut self) {
        self.0.fill(0.0);
    }

    pub fn run(&mut self, bank: &mut Bank, slots: &Slots, sound: &mut [f64]) {
        let size = bank.size;
        let count = sound.len() / size;
        // Newest first: each slot is put before the last.
        self.0.copy_within(..18 * size, 2 * size * count);
        for (slot, out) in sound.chunks_exact_mut(size).enumerate() {
            let ring = &mut self.0[2 * size * (count - 1 - slot)..];
            bank.join(&slots.re[slot], &slots.im[slot], ring, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn noise(count: usize) -> Vec<f64> {
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            f64::from(state as i32) / f64::from(i32::MIN)
        };
        (0..count).map(|_| next()).collect()
    }

    #[test]
    fn splits_as_the_formula() {
        let sound: [f64; 320] = noise(320).try_into().unwrap();
        let (mut re, mut im) = ([0.0; 64], [0.0; 64]);
        Bank::new(false).split(&sound, &mut re, &mut im);
        for k in 0..32 {
            let (mut a, mut b) = (0.0, 0.0);
            for n in 0..64 {
                let u: f64 = (0..5).map(|j| sound[319 - n - 64 * j] * window(2 * (n + 64 * j))).sum();
                let angle = PI / 64.0 * (k as f64 + 0.5) * (2.0 * n as f64 - 0.5);
                a += 2.0 * u * angle.cos();
                b += 2.0 * u * angle.sin();
            }
            assert!((a - re[k]).abs() < 1e-12 && (b - im[k]).abs() < 1e-12, "band {k}");
        }
    }

    #[test]
    fn joins_as_the_formula() {
        for down in [false, true] {
            let mut bank = Bank::new(down);
            let size = bank.size;
            let (re, im) = (noise(64 * 10), noise(1280)[640..].to_vec());
            let mut slots = Slots::new(10);
            for i in 0..10 {
                slots.re[i].copy_from_slice(&re[64 * i..][..64]);
                slots.im[i].copy_from_slice(&im[64 * i..][..64]);
            }
            let mut sound = vec![0.0; 10 * size];
            Joiner::new(&bank, 10).run(&mut bank, &slots, &mut sound);
            // The formula's shift register, for the last slot.
            let mut v = vec![0.0; 20 * size];
            for slot in 0..10 {
                v.copy_within(..18 * size, 2 * size);
                for (n, v) in v[..2 * size].iter_mut().enumerate() {
                    let odd = if down { 2.0 * n as f64 - 127.5 } else { 2.0 * n as f64 - 255.0 };
                    *v = (0..size)
                        .map(|k| {
                            let angle = PI / (2 * size) as f64 * (k as f64 + 0.5) * odd;
                            (slots.re[slot][k] * angle.cos() - slots.im[slot][k] * angle.sin()) / 64.0
                        })
                        .sum();
                }
            }
            for k in 0..size {
                let y: f64 = (0..5)
                    .map(|n| {
                        let c = |i: usize| window(i * 64 / size);
                        v[4 * size * n + k] * c(2 * size * n + k)
                            + v[4 * size * n + 3 * size + k] * c(2 * size * n + size + k)
                    })
                    .sum();
                assert!((y - sound[9 * size + k]).abs() < 1e-12, "sample {k} of {size}");
            }
        }
    }
}
