//! The filter that the decoder adds at the end, when the stream asks for it:
//! it brings out the pitch, takes away some of the noise between the voice's
//! own frequencies, and leaves the loudness as it was.
//!
//! The format does not say how it is done. This one was fitted to what
//! Microsoft's decoder makes of the same streams, and is close to it but not
//! the same. Without it the sound is the one that every decoder agrees on.

use super::frame::{FRAME, Frame, Source};
use super::lines::{Filter, LINES};
use super::synthesis::shape;
use crate::Error;

/// Samples it takes at a time.
const SIZE: usize = FRAME / 2;
/// Samples of the filter against noise.
const TAPS: usize = 47;
/// How much of the shape of the voice that filter has, as the power that it is
/// raised to: where there is no pitch, and where there is one.
const NOISE: f64 = 0.09;
const PITCHED: f64 = 0.05;
/// How much a pitch before counts next to the current one.
const BEFORE: f64 = 0.6;

pub struct Polish {
    count: usize,
    least: usize,
    most: usize,
    /// Takes away what is below the voice.
    high_pass: bool,
    /// What the voice was made of, after `most` samples of before.
    source: Vec<f64>,
    /// The voice made again of it, after [`LINES`] samples of before.
    voice: [f64; LINES + SIZE],
    /// What the filter against noise left for the samples to come.
    tail: [f64; TAPS],
    gain: f64,
    low: [f64; 2],
}

impl Polish {
    /// `flags`: those of the stream. `count`: how many lines it has. The pitch
    /// goes from `least` to `most`.
    pub fn new(flags: u32, count: usize, least: i32, most: i32) -> Result<Polish, Error> {
        if flags >> 2 & 15 > 11 {
            return Err(Error::Invalid("WMA Voice with an impossible filter"));
        }
        Ok(Polish {
            count,
            least: least as usize,
            most: most as usize,
            high_pass: flags >> 7 & 15 > 8,
            source: vec![0.0; most as usize + SIZE],
            voice: [0.0; LINES + SIZE],
            tail: [0.0; TAPS],
            gain: 0.0,
            low: [0.0; 2],
        })
    }

    pub fn reset(&mut self) {
        self.source.fill(0.0);
        self.voice.fill(0.0);
        self.tail.fill(0.0);
        self.gain = 0.0;
        self.low = [0.0; 2];
    }

    /// Takes half a frame, with [`LINES`] samples before it, and the filter it
    /// was made with.
    pub fn add(&mut self, voice: &[f64], filter: &Filter, frame: &Frame, out: &mut Vec<f64>) {
        let filter = &filter[..self.count];
        // The way back through the filter.
        for (n, source) in self.source[self.most..].iter_mut().enumerate() {
            let before = &voice[n + LINES - filter.len()..n + LINES];
            let sum: f64 = before.iter().rev().zip(filter).map(|(voice, part)| voice * part).sum();
            *source = voice[n + LINES] + sum;
        }
        // Silence stays as it is, and what comes after it goes on from what
        // was before.
        if frame.kind.source == Source::Silence {
            self.source.copy_within(SIZE.., 0);
            out.extend_from_slice(&voice[LINES..]);
            return;
        }
        let mut source = [0.0; SIZE];
        source.copy_from_slice(&self.source[self.most..]);
        let pitched = frame.kind.source != Source::Noise;
        if pitched {
            self.smooth((frame.blocks[0].pitch >> 2) as usize, &mut source);
        }
        self.source.copy_within(SIZE.., 0);
        self.voice.copy_within(SIZE.., 0);
        shape(&source, filter, &mut self.voice);

        let taps = taps(filter, if pitched { PITCHED } else { NOISE });
        let mut clean = [0.0; SIZE + TAPS];
        for (n, voice) in self.voice[LINES..].iter().enumerate() {
            for (clean, tap) in clean[n..n + TAPS].iter_mut().zip(&taps) {
                *clean += voice * tap;
            }
        }
        for (clean, tail) in clean.iter_mut().zip(&self.tail) {
            *clean += tail;
        }
        self.tail.copy_from_slice(&clean[SIZE..]);

        // As loud as it was, changing little by little.
        let sum = |all: &[f64]| all.iter().map(|x| x.abs()).sum::<f64>();
        let (wanted, now) = (sum(&voice[LINES..]), sum(&clean[..SIZE]));
        let step = if now == 0.0 { 0.0 } else { 0.01 * wanted / now };
        for clean in &clean[..SIZE] {
            self.gain = 0.99 * self.gain + step;
            let mut value = clean * self.gain;
            if self.high_pass {
                let [first, second] = self.low;
                let next = 0.93980580475 * value + 1.9330735188 * first - 0.93589198496 * second;
                value = next - 1.99997 * first + second;
                self.low = [next, first];
            }
            out.push(value);
        }
    }

    /// Brings the last samples of what the voice is made of closer to those of
    /// a pitch before that are most like them.
    fn smooth(&self, pitch: usize, out: &mut [f64; SIZE]) {
        let now = &self.source[self.most..];
        let product = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        let (mut best, mut most) = (now, 0.0);
        for back in self.least.max(pitch.saturating_sub(3))..=self.most.min(pitch + 3) {
            let before = &self.source[self.most - back..][..SIZE];
            let alike = product(now, before);
            if alike > most {
                (best, most) = (before, alike);
            }
        }
        let energy = product(best, best);
        if most > 0.0 && energy > 0.0 {
            let part = 1.0 / (1.0 + BEFORE * (most / energy).min(1.0));
            for ((out, now), before) in out.iter_mut().zip(now).zip(best) {
                *out = before + part * (now - before);
            }
        }
    }
}

/// The filter against noise: that of the voice, 1/A(z), raised to a small
/// power, so that the loudest frequencies win a little. It is the series of
/// the power of a polynomial, with an energy of 1.
fn taps(filter: &[f64], power: f64) -> [f64; TAPS] {
    let mut taps = [0.0; TAPS];
    taps[0] = 1.0;
    for n in 1..TAPS {
        let sum: f64 =
            filter.iter().zip(1..=n).map(|(part, k)| (k as f64 * (1.0 - power) - n as f64) * part * taps[n - k]).sum();
        taps[n] = sum / n as f64;
    }
    let energy: f64 = taps.iter().map(|x| x * x).sum();
    let scale = energy.sqrt().recip();
    taps.map(|tap| tap * scale)
}
