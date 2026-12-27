//! Integrated loudness and true peak: ITU-R BS.1770-5, with EBU R128's gate.
//!
//! **Loudness.** Each channel goes through the K weighting (a high shelf and
//! a high-pass, computed for the file's own rate) and its power is taken
//! every 100 ms. Those powers are all that is kept, eight bytes each, so the
//! blocks of 400 ms, a hop apart, and the two gates (-70 LUFS, and 10 LU
//! under what passes it) are worked out exactly at the end, for one track or
//! for a whole album together.
//!
//! **True peak.** The waveform between the samples, at four times the rate
//! (twice from 88.2 kHz, the samples themselves from 176.4 kHz) through a
//! sinc of 32 samples, and between those points along the parabola that
//! passes by the highest: within 0.02 dB of the real one up to 0.9 of
//! Nyquist, where 4 points a sample alone read up to 0.6 dB low.

use std::f64::consts::PI;

/// Half the interpolator, in samples.
const HALF: usize = 16;
const TAPS: usize = 2 * HALF;
/// Its Kaiser window: ripple under 0.01 dB up to 0.9 of Nyquist.
const BETA: f64 = 5.65;
/// Samples looked at together.
const BLOCK: usize = 256;

/// What a track's loudness is made of.
#[derive(Clone, Debug, Default)]
pub struct Power {
    /// The weighted power of all channels, every 100 ms.
    hops: Vec<f64>,
}

/// Two second-order sections in a row, in the transposed form.
#[derive(Clone, Copy, Default)]
struct Weighting {
    state: [[f64; 2]; 2],
}

/// b0, b1, b2, a1, a2.
type Section = [f64; 5];

/// The K weighting at any rate, from the analogue filters that BS.1770's own
/// coefficients (given for 48 kHz) come from.
fn weighting(rate: f64) -> [Section; 2] {
    let (hz, gain_db, q) = (1_681.974_450_955_533, 3.999_843_853_973_347, 0.707_175_236_955_419_6);
    let k = (PI * hz / rate).tan();
    let high = 10f64.powf(gain_db / 20.0);
    let band = high.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = [
        (high + band * k / q + k * k) / a0,
        2.0 * (k * k - high) / a0,
        (high - band * k / q + k * k) / a0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    ];
    let (hz, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
    let k = (PI * hz / rate).tan();
    let a0 = 1.0 + k / q + k * k;
    [shelf, [1.0, -2.0, 1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]]
}

impl Weighting {
    /// The power of `x`, weighted.
    fn power(&mut self, sections: &[Section; 2], x: &[f64]) -> f64 {
        let [[mut a0, mut a1], [mut b0, mut b1]] = self.state;
        let [s, h] = sections;
        let mut sum = 0.0;
        for &x in x {
            let y = s[0] * x + a0;
            a0 = s[1] * x - s[3] * y + a1;
            a1 = s[2] * x - s[4] * y;
            let z = h[0] * y + b0;
            b0 = h[1] * y - h[3] * z + b1;
            b1 = h[2] * y - h[4] * z;
            sum += z * z;
        }
        // What is left ringing in a silence, before it gets slow to compute.
        self.state = [[a0, a1], [b0, b1]].map(|s| s.map(|v| if v.abs() < 1e-30 { 0.0 } else { v }));
        sum
    }
}

/// How each channel counts: those at the sides 1.5 dB more, the bass
/// channel not at all, and a mono file as heard on two speakers.
fn weights(channels: usize) -> Vec<f64> {
    const SIDE: f64 = 1.41;
    match channels {
        1 => vec![2.0],
        2 | 3 => vec![1.0; channels],
        4 => vec![1.0, 1.0, SIDE, SIDE],
        5 => vec![1.0, 1.0, 1.0, SIDE, SIDE],
        6 => vec![1.0, 1.0, 1.0, 0.0, SIDE, SIDE],
        // The one at the back counts as those in front.
        7 => vec![1.0, 1.0, 1.0, 0.0, 1.0, SIDE, SIDE],
        _ => [1.0, 1.0, 1.0, 0.0, SIDE, SIDE, SIDE, SIDE]
            .into_iter()
            .chain(std::iter::repeat(0.0))
            .take(channels)
            .collect(),
    }
}

/// The waveform between the samples.
struct Peak {
    /// The interpolator for each point between two samples.
    points: Vec<[f64; TAPS]>,
    /// The most it can give out of samples up to 1.
    reach: f64,
    highest: f64,
    /// Its result, the points of a sample together.
    fine: Vec<f64>,
}

impl Peak {
    fn new(rate: u32) -> Peak {
        let times = match rate {
            0..=64_000 => 4,
            64_001..=128_000 => 2,
            _ => 1,
        };
        let bessel = |x: f64| {
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..60 {
                term *= (x / (2 * k) as f64).powi(2);
                sum += term;
            }
            sum
        };
        let points: Vec<[f64; TAPS]> = (1..times)
            .map(|p| {
                let mut taps = [0.0; TAPS];
                for (i, tap) in taps.iter_mut().enumerate() {
                    // From the point to the sample the tap takes.
                    let t = i as f64 - (HALF - 1) as f64 - p as f64 / times as f64;
                    let r = t / HALF as f64;
                    *tap = (PI * t).sin() / (PI * t) * bessel(BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel(BETA);
                }
                let sum: f64 = taps.iter().sum();
                taps.map(|t| t / sum)
            })
            .collect();
        let reach = points.iter().map(|p| p.iter().map(|t| t.abs()).sum()).fold(1.0, f64::max);
        Peak { points, reach, highest: 0.0, fine: Vec::new() }
    }

    /// Looks at `x[HALF - 1..]` up to `HALF` samples before its end: what
    /// lies on each sample and after it.
    fn look(&mut self, x: &[f64]) {
        let times = self.points.len() + 1;
        let count = x.len() - TAPS + 1;
        let mut at = 0;
        while at < count {
            let n = BLOCK.min(count - at);
            // One sample more on each side, for the parabola.
            let from = at.saturating_sub(1);
            let n_fine = (at + n + 1).min(count) - from;
            let part = &x[from..from + n_fine + TAPS - 1];
            at += n;
            let most = part.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            // (A parabola adds 8 % at the most.)
            if most * self.reach * 1.09 <= self.highest {
                continue;
            }
            if times == 1 {
                self.highest = self.highest.max(most);
                continue;
            }
            self.fine.clear();
            self.fine.resize(n_fine * times, 0.0);
            for (i, fine) in self.fine.chunks_exact_mut(times).enumerate() {
                let window: &[f64; TAPS] = part[i..].first_chunk().expect("the interpolator's length");
                fine[0] = window[HALF - 1];
                for (v, taps) in fine[1..].iter_mut().zip(&self.points) {
                    *v = dot(window, taps);
                }
            }
            let most = self.fine.iter().fold(0.0f64, |m, v| m.max(v.abs()));
            if most * 1.09 <= self.highest {
                continue;
            }
            self.highest = self.highest.max(most);
            for w in self.fine.windows(3) {
                let [a, b, c] = [w[0], w[1], w[2]].map(|v| if w[1] < 0.0 { -v } else { v });
                if b * 1.09 > self.highest && b >= a && b >= c {
                    let bend = a - 2.0 * b + c;
                    if bend < 0.0 {
                        self.highest = self.highest.max(b - (c - a) * (c - a) / (8.0 * bend));
                    }
                }
            }
        }
    }
}

fn dot(x: &[f64; TAPS], taps: &[f64; TAPS]) -> f64 {
    let mut s = [0.0; 4];
    for (x, t) in x.as_chunks::<4>().0.iter().zip(taps.as_chunks::<4>().0) {
        for k in 0..4 {
            s[k] += x[k] * t[k];
        }
    }
    (s[0] + s[2]) + (s[1] + s[3])
}

/// Measures one track.
pub struct Meter {
    weights: Vec<f64>,
    sections: [Section; 2],
    filters: Vec<Weighting>,
    peak: Peak,
    /// Per channel, what is not measured yet, after the samples the
    /// interpolator still reads.
    held: Vec<Vec<f64>>,
    /// Samples in 100 ms, and those of the hop being filled.
    hop: usize,
    filled: usize,
    sum: f64,
    power: Power,
}

/// Frames taken in at a time.
const CHUNK: usize = 4096;

impl Meter {
    pub fn new(channels: usize, rate: u32) -> Option<Meter> {
        if channels == 0 || rate == 0 {
            return None;
        }
        Some(Meter {
            weights: weights(channels),
            sections: weighting(rate as f64),
            filters: vec![Weighting::default(); channels],
            peak: Peak::new(rate),
            held: vec![vec![0.0; TAPS - 1]; channels],
            hop: (rate as usize + 5) / 10,
            filled: 0,
            sum: 0.0,
            power: Power::default(),
        })
    }

    /// Interleaved samples, 1.0 = full scale.
    pub fn add(&mut self, frames: &[f64]) {
        let channels = self.weights.len();
        for frames in frames.chunks(CHUNK * channels) {
            for (c, held) in self.held.iter_mut().enumerate() {
                held.extend(frames.iter().skip(c).step_by(channels).map(|&v| if v.is_finite() { v } else { 0.0 }));
                self.peak.look(held);
            }
            let mut at = TAPS - 1;
            let end = self.held[0].len();
            while at < end {
                let n = (self.hop - self.filled).min(end - at);
                for ((held, filter), weight) in self.held.iter().zip(&mut self.filters).zip(&self.weights) {
                    if *weight > 0.0 {
                        self.sum += weight * filter.power(&self.sections, &held[at..at + n]);
                    }
                }
                at += n;
                self.filled += n;
                if self.filled == self.hop {
                    self.power.hops.push(self.sum / self.hop as f64);
                    (self.filled, self.sum) = (0, 0.0);
                }
            }
            for held in &mut self.held {
                held.drain(..end - (TAPS - 1));
            }
        }
    }

    /// The track's power and its true peak.
    pub fn finish(mut self) -> (Power, f64) {
        for held in &mut self.held {
            held.resize(held.len() + HALF, 0.0);
            self.peak.look(held);
        }
        (self.power, self.peak.highest)
    }
}

/// The integrated loudness (LUFS) of tracks taken together; none when all
/// of it is under the gate.
pub fn loudness<'a>(tracks: impl Iterator<Item = &'a Power> + Clone) -> Option<f64> {
    // What a power reads, and back.
    let lufs = |power: f64| 10.0 * power.log10() - 0.691;
    let power = |lufs: f64| 10f64.powf((lufs + 0.691) / 10.0);
    let blocks = tracks.flat_map(|t| t.hops.windows(4).map(|w| w.iter().sum::<f64>() / 4.0));
    let mean = |over: f64| {
        let (sum, count) =
            blocks.clone().filter(|b| *b > over).fold((0.0, 0u64), |(sum, count), b| (sum + b, count + 1));
        (count > 0).then(|| sum / count as f64)
    };
    let absolute = power(-70.0);
    let relative = mean(absolute)? * 0.1; // 10 LU under
    mean(relative.max(absolute)).map(lufs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const DB: fn(f64) -> f64 = |v| 20.0 * v.log10();

    fn measure(channels: usize, rate: u32, frames: &[f64]) -> (Option<f64>, f64) {
        let mut m = Meter::new(channels, rate).unwrap();
        frames.chunks(channels * 5000).for_each(|f| m.add(f));
        let (power, peak) = m.finish();
        (loudness(std::iter::once(&power)), DB(peak))
    }

    /// A stereo sine of 1 kHz: each stretch its seconds and its level.
    fn tones(rate: u32, parts: &[(f64, f64)]) -> Vec<f64> {
        let mut out = Vec::new();
        for (seconds, db) in parts {
            let level = 10f64.powf(db / 20.0);
            for _ in 0..(seconds * rate as f64) as usize {
                let v = level * (TAU * 1000.0 * (out.len() / 2) as f64 / rate as f64).sin();
                out.extend([v, v]);
            }
        }
        out
    }

    /// The coefficients BS.1770 prints for 48 kHz.
    #[test]
    fn weighting_of_the_standard() {
        let [shelf, high] = weighting(48_000.0);
        let printed = [
            [1.53512485958697, -2.69169618940638, 1.19839281085285, -1.69065929318241, 0.73248077421585],
            [1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621],
        ];
        for (ours, theirs) in shelf.iter().chain(&high).zip(printed.iter().flatten()) {
            assert!((ours - theirs).abs() < 1e-8, "{ours} {theirs}");
        }
    }

    /// EBU Tech 3341's cases 1 to 5 (to 0.1 LU), at several rates.
    #[test]
    fn cases_of_the_ebu() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for (parts, wanted) in [
                (&[(20.0, -23.0)][..], -23.0),
                (&[(20.0, -33.0)], -33.0),
                (&[(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)], -23.0),
                (&[(10.0, -72.0), (10.0, -36.0), (60.0, -23.0), (10.0, -36.0), (10.0, -72.0)], -23.0),
                (&[(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)], -23.0),
            ] {
                let got = measure(2, rate, &tones(rate, parts)).0.unwrap();
                println!("{rate} {parts:?}: {got:.3}");
                assert!((got - wanted).abs() < 0.05, "{rate} {parts:?}: {got}");
            }
        }
    }

    /// EBU Tech 3341's case 6: 5.0, the back channels weigh more.
    #[test]
    fn surround() {
        let levels = [-28.0, -28.0, -24.0, f64::NEG_INFINITY, -30.0, -30.0].map(|db: f64| 10f64.powf(db / 20.0));
        let x: Vec<f64> =
            (0..20 * 48_000).flat_map(|n| levels.map(|l| l * (TAU * 1000.0 * n as f64 / 48_000.0).sin())).collect();
        let got = measure(6, 48_000, &x).0.unwrap();
        assert!((got + 23.0).abs() < 0.05, "{got}");
    }

    /// EBU Tech 3341's cases 15 to 19 and harder ones: sines whose samples
    /// all miss the top.
    #[test]
    fn true_peaks() {
        for rate in [44_100u32, 48_000, 88_200, 96_000] {
            let mut worst = 0.0f64;
            for (part, phase) in
                [(4.0, 0.0), (4.0, 45.0), (6.0, 60.0), (8.0, 67.5), (2.5, 10.0), (2.23, 33.0), (3.1, 5.0), (45.0, 0.0)]
            {
                let x: Vec<f64> = (0..rate as usize / 5)
                    .map(|n| {
                        // Faded in and out, so that nothing starts at once.
                        let fade = (n.min(rate as usize / 5 - n) as f64 / 2000.0).min(1.0);
                        0.5 * fade * (TAU * n as f64 / part + phase * PI / 180.0).sin()
                    })
                    .collect();
                let got = measure(1, rate, &x).1;
                worst = worst.max((got - DB(0.5)).abs());
                println!("{rate}, {part} samples a turn: {got:.4} dB");
            }
            assert!(worst < 0.03, "{rate}: {worst}");
        }
    }

    #[test]
    fn silence_and_scraps() {
        assert_eq!(measure(2, 44_100, &[]).0, None);
        assert_eq!(measure(2, 44_100, &vec![0.0; 88_200]).0, None);
        // Under 400 ms there is no block to measure, but there is a peak.
        let (none, peak) = measure(2, 44_100, &tones(44_100, &[(0.3, -6.0)]));
        assert!(none.is_none() && (peak + 6.0).abs() < 0.02, "{peak}");
        let (none, peak) = measure(1, 44_100, &[f64::NAN, f64::INFINITY, 0.25]);
        assert!(none.is_none() && (peak - DB(0.25)).abs() < 0.05, "{peak}");
    }

    /// An album is all its blocks together, not the mean of its tracks.
    #[test]
    fn together() {
        let of = |parts: &[(f64, f64)]| {
            let mut m = Meter::new(2, 48_000).unwrap();
            m.add(&tones(48_000, parts));
            m.finish().0
        };
        let (long, short, quiet) = (of(&[(30.0, -20.0)]), of(&[(10.0, -14.0)]), of(&[(60.0, -50.0)]));
        let got = loudness([&long, &short, &quiet].into_iter()).unwrap();
        let power = |lufs: f64| 10f64.powf(lufs / 10.0);
        // (Blocks: 297 and 97; the quiet one is under the gate.)
        let wanted = 10.0 * ((297.0 * power(-20.0) + 97.0 * power(-14.0)) / 394.0).log10();
        assert!((got - wanted).abs() < 0.01, "{got} {wanted}");
    }
}
