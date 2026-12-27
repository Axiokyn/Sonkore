//! Finds where something new begins to sound: a hit, a plucked string, a
//! syllable.
//!
//! What is new in a moment is the loudness that no band of the ear had in
//! the tenth of a second before. Notes that beat or tremble are only as loud
//! as they already were, so they do not count.

use std::collections::VecDeque;
use std::ops::Range;

use sonkore_fft::{Complex as C, RealFft};

/// Moments remembered, and the last ones left out of the comparison: they
/// share sound with the present one.
const MEMORY: usize = 16;
const OVERLAP: usize = 3;
/// The part of the loudness that has to be new.
const NEW: f64 = 0.08;
/// How much louder than before a band has to be, in loudness (about 4 dB).
const LOUDER: f64 = 1.3;

/// Something begins: when (a frame of the source) and in which of the ear's
/// bands, a bit for each.
#[derive(Clone, Copy, PartialEq)]
pub struct Onset {
    pub at: i64,
    pub bands: u64,
}

pub struct Onsets {
    hop: i64,
    window: Vec<f64>,
    fourier: RealFft,
    time: Vec<f64>,
    spectrum: Vec<C>,
    bands: Vec<Range<usize>>,
    /// The loudness of each band in the last moments, the latest one first.
    memory: VecDeque<Vec<f64>>,
    power: Vec<f64>,
    /// The next moment to look at.
    next: i64,
    /// What was new in the last two moments.
    fresh: [f64; 2],
    /// Something is beginning: when it grew the fastest so far, with the
    /// growth one moment before, then and one moment after.
    growth: Option<([f64; 3], Onset)>,
    grown: f64,
    /// What began is still louder than what was before it.
    going: bool,
}

impl Onsets {
    /// `len`: about 23 ms.
    pub fn new(len: usize) -> Onsets {
        let fourier = RealFft::new(len);
        // The ear's bands, for the frequencies `len` gives: one of them is
        // about 43 Hz.
        let hz = 44_100.0 / 1024.0;
        let band = |k: usize| 21.4 * (0.00437 * hz * k as f64 + 1.0).log10();
        let mut bands: Vec<Range<usize>> = Vec::new();
        let last = (len / 2).min((16_000.0 / hz) as usize);
        let mut from = 1;
        for k in 1..=last {
            if k == last || band(k + 1) - band(from) >= 1.0 {
                bands.push(from..k + 1);
                from = k + 1;
            }
        }
        Onsets {
            hop: len as i64 / 4,
            window: (0..len).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / len as f64).cos()).collect(),
            time: vec![0.0; len],
            spectrum: fourier.spectrum(),
            fourier,
            memory: (0..MEMORY).map(|_| vec![0.0; bands.len()]).collect(),
            power: vec![0.0; bands.len()],
            bands,
            next: 0,
            fresh: [0.0; 2],
            growth: None,
            grown: 0.0,
            going: false,
        }
    }

    pub fn clear(&mut self) {
        self.memory.iter_mut().for_each(|m| m.fill(0.0));
        self.next = 0;
        self.fresh = [0.0; 2];
        self.growth = None;
        self.grown = 0.0;
        self.going = false;
    }

    /// The band of a frequency, over the sample rate.
    pub fn band(&self, frequency: f64) -> usize {
        let k = (frequency * self.window.len() as f64).round() as usize;
        self.bands.iter().position(|b| k < b.end).unwrap_or(self.bands.len() - 1)
    }

    /// Looks at all the source there is (it starts at `base`) and adds the
    /// times where something begins to `found`.
    pub fn run(&mut self, input: &[Vec<f64>], base: i64, found: &mut VecDeque<Onset>) {
        let half = self.window.len() as i64 / 2;
        let total = base + input[0].len() as i64;
        while self.next + half <= total {
            self.moment(input, self.next - half - base, found);
            self.next += self.hop;
        }
    }

    fn moment(&mut self, input: &[Vec<f64>], first: i64, found: &mut VecDeque<Onset>) {
        self.power.fill(0.0);
        for x in input {
            let skip = (-first).clamp(0, self.time.len() as i64) as usize;
            self.time[..skip].fill(0.0);
            let source = &x[(first + skip as i64) as usize..];
            for ((t, x), w) in self.time[skip..].iter_mut().zip(source).zip(&self.window[skip..]) {
                *t = x * w;
            }
            self.fourier.forward(&self.time, &mut self.spectrum);
            for (p, band) in self.power.iter_mut().zip(&self.bands) {
                *p += self.spectrum[band.clone()].iter().map(|z| z.norm_sqr()).sum::<f64>();
            }
        }
        let mut now = self.memory.pop_back().unwrap_or_default();
        let (mut all, mut fresh, mut bands) = (0.0, 0.0, 0);
        for (b, (now, power)) in now.iter_mut().zip(&self.power).enumerate() {
            // The size of a full-scale tone is 1; loudness as Stevens has it.
            let level = power * (4.0 / self.window.len() as f64).powi(2);
            *now = if level > 1e-10 { level.powf(0.3) } else { 0.0 };
            let before = self.memory.iter().skip(OVERLAP - 1).map(|m| m[b]).fold(0.0, f64::max);
            all += now.max(before);
            if *now > LOUDER * before {
                fresh += *now - LOUDER * before;
                bands |= 1 << b;
            }
        }
        self.memory.push_front(now);

        let [last, before] = self.fresh;
        let is_new = fresh > NEW * all && fresh > 0.0;
        // The growth around the moment before this one.
        let (grown, at) = (fresh - before, self.next - self.hop);
        match &mut self.growth {
            Some((best, onset)) => {
                onset.bands |= bands;
                if grown > best[1] {
                    (*best, onset.at) = ([self.grown, grown, 0.0], at);
                } else if at == onset.at + self.hop {
                    best[2] = grown;
                }
                if fresh <= last {
                    // The top of the parabola through the three.
                    let [a, b, c] = *best;
                    let off = 0.5 * (a - c) / (a - 2.0 * b + c).min(-f64::MIN_POSITIVE);
                    onset.at += (off.clamp(-0.5, 0.5) * self.hop as f64).round() as i64;
                    found.push_back(*onset);
                    self.growth = None;
                    self.going = true;
                }
            }
            None if is_new && !self.going => {
                self.growth = Some(([self.grown, grown, 0.0], Onset { at, bands }));
            }
            None => self.going &= is_new,
        }
        self.grown = grown;
        self.fresh = [fresh, last];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(x: Vec<f64>) -> Vec<i64> {
        let mut o = Onsets::new(1024);
        let mut found = VecDeque::new();
        // As it comes in play: a bit at a time.
        let mut input = vec![Vec::new()];
        for x in x.chunks(700) {
            input[0].extend(x);
            o.run(&input, 0, &mut found);
        }
        found.iter().map(|o| o.at).collect()
    }

    fn tone(hz: f64, i: usize) -> f64 {
        (std::f64::consts::TAU * hz * i as f64 / 44_100.0).sin()
    }

    #[test]
    fn hits_are_found_where_they_are() {
        // Every half second, over a chord.
        let every = 22_050;
        for (hz, level) in [(90.0, 0.8), (3000.0, 0.3), (200.0, 0.8)] {
            let x = (0..10 * every)
                .map(|i| {
                    let t = (i % every) as f64 / 44_100.0;
                    let hit = if i < every { 0.0 } else { level * (-t * 45.0).exp() * tone(hz, i % every) };
                    hit + 0.05 * (tone(220.0, i) + tone(277.18, i) + tone(329.63, i))
                })
                .collect();
            let found = find(x);
            assert_eq!(found.len(), 10, "{hz} Hz: {found:?}");
            // The first one is the chord itself.
            for (i, at) in found.iter().enumerate().skip(1) {
                assert!((at - (i * every) as i64).abs() < 600, "{hz} Hz: {found:?}");
            }
        }
    }

    #[test]
    fn noise_begins_once() {
        let mut seed = 7u64;
        let x = (0..400_000)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5
            })
            .collect();
        let found = find(x);
        assert!(found.len() <= 3, "{found:?}");
    }

    #[test]
    fn what_goes_on_is_nothing_new() {
        for hz in [[82.41, 110.0, 138.59], [110.0, 116.5, 2000.0], [440.0, 446.0, 3001.0]] {
            let x = (0..200_000)
                .map(|i| {
                    let tremble = 1.0 + 0.4 * tone(5.0, i);
                    0.2 * tremble * hz.iter().map(|hz| tone(*hz, i)).sum::<f64>()
                })
                .collect();
            let found = find(x);
            assert!(found.len() <= 2 && found.iter().all(|at| *at < 12_000), "{hz:?}: {found:?}");
        }
    }
}
