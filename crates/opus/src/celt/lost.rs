//! What to play instead of a lost frame (section 4.4): the last pitch period
//! again and again, or noise if there is none.

use super::energy;
use super::pulses::{noise, normalise};
use super::synthesis::{KEPT, OVERLAP, WINDOW, deemphasise, uncomb};
use super::tables::EDGES;
use super::{Celt, Span};
use crate::Out;

/// Order of the linear prediction.
const ORDER: usize = 24;
/// The stretch of sound that it is made from.
const PERIOD: usize = 1024;
/// Longest and shortest pitch, in frames.
const LOWEST: usize = 720;
const HIGHEST: usize = 100;

pub struct Lost {
    /// Frames lost in a row.
    count: usize,
    pitch: usize,
    prediction: [[f64; ORDER]; 2],
    /// Work space.
    excitation: Vec<f64>,
    half: Vec<f64>,
}

impl Lost {
    pub fn new() -> Lost {
        Lost {
            count: 0,
            pitch: HIGHEST,
            prediction: [[0.0; ORDER]; 2],
            excitation: vec![0.0; PERIOD],
            half: vec![0.0; KEPT / 2],
        }
    }

    pub fn reset(&mut self) {
        self.count = 0;
        self.pitch = HIGHEST;
        self.prediction = [[0.0; ORDER]; 2];
    }

    pub fn found(&mut self) {
        self.count = 0;
    }
}

/// How alike a signal is to itself some samples later, with a floor of noise
/// 40 dB below so that the prediction is stable.
fn autocorrelation<const N: usize>(x: impl Fn(usize) -> f64, len: usize) -> [f64; N] {
    let mut result = [0.0; N];
    for (lag, sum) in result.iter_mut().enumerate() {
        *sum = (lag..len).map(|i| x(i) * x(i - lag)).sum();
        *sum -= *sum * (0.008 * lag as f64).powi(2);
    }
    result[0] = (result[0] + 10.0) * 1.0001;
    result
}

/// The coefficients that predict each sample from the ones before, negated.
fn predictor<const N: usize>(correlation: &[f64]) -> [f64; N] {
    let mut lpc = [0.0; N];
    let mut error = correlation[0];
    if error == 0.0 {
        return lpc;
    }
    for i in 0..N {
        let sum: f64 = (0..i).map(|j| lpc[j] * correlation[i - j]).sum();
        let reflection = -(sum + correlation[i + 1]) / error;
        let before = lpc;
        lpc[i] = reflection;
        for j in 0..i {
            lpc[j] = before[j] + reflection * before[i - 1 - j];
        }
        error -= reflection * reflection * error;
        if error < 0.001 * correlation[0] {
            break;
        }
    }
    lpc
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// The two places of `y` most like the first `len` samples, from how alike each
/// is.
fn best_two(likeness: &[f64], y: &[f64], len: usize) -> [usize; 2] {
    let mut energy = 1.0 + dot(&y[..len], &y[..len]);
    let mut best = [(0, -1.0, 0.0), (1, -1.0, 0.0)];
    for (i, &like) in likeness.iter().enumerate() {
        if like > 0.0 {
            let square = like * like;
            let beats = |other: (usize, f64, f64)| square * other.2 > other.1 * energy;
            if beats(best[1]) {
                if beats(best[0]) {
                    best[1] = best[0];
                    best[0] = (i, square, energy);
                } else {
                    best[1] = (i, square, energy);
                }
            }
        }
        energy = (energy + y[i + len] * y[i + len] - y[i] * y[i]).max(1.0);
    }
    [best[0].0, best[1].0]
}

/// Finds the pitch of the last sound, at half the rate and more or less flat.
fn find_pitch(sound: &[Vec<f64>], half: &mut [f64]) -> usize {
    for (i, half) in half.iter_mut().enumerate() {
        let at = |x: &Vec<f64>| 0.25 * (if i > 0 { x[2 * i - 1] } else { 0.0 } + x[2 * i + 1]) + 0.5 * x[2 * i];
        *half = sound.iter().map(at).sum();
    }
    let mut lpc: [f64; 4] = predictor(&autocorrelation::<5>(|i| half[i], half.len()));
    let mut fade = 1.0;
    for a in &mut lpc {
        fade *= 0.9;
        *a *= fade;
    }
    // The prediction, and a zero at 0.8 of the lowest tones after it.
    let [a, b, c, d] = lpc;
    let taps = [d * 0.8, d + c * 0.8, c + b * 0.8, b + a * 0.8, a + 0.8, 1.0];
    let mut past = [0.0; 6];
    for x in half.iter_mut() {
        past.copy_within(1.., 0);
        past[5] = *x;
        *x = dot(&past, &taps);
    }

    let most = (LOWEST - HIGHEST) / 2;
    let len = (KEPT - LOWEST) / 2;
    let (all, target) = (&*half, &half[LOWEST / 2..]);
    // First at a quarter of the rate, and then around the two best places.
    let mut rough_all = [0.0; KEPT / 4];
    for (x, &from) in rough_all.iter_mut().zip(all.iter().step_by(2)) {
        *x = from;
    }
    let rough_target = &rough_all[LOWEST / 4..];
    let mut likeness = [0.0; LOWEST / 2];
    for (i, like) in likeness[..most / 2].iter_mut().enumerate() {
        *like = dot(&rough_target[..len / 2], &rough_all[i..]).max(-1.0);
    }
    let places = best_two(&likeness[..most / 2], &rough_all, len / 2);
    for (i, like) in likeness[..most].iter_mut().enumerate() {
        let near = places.iter().any(|&place| i.abs_diff(2 * place) <= 2);
        *like = if near { dot(&target[..len], &all[i..]).max(-1.0) } else { 0.0 };
    }
    let best = best_two(&likeness[..most], all, len)[0];
    let mut pitch = 2 * best as i32;
    if best > 0 && best < most - 1 {
        let (a, b, c) = (likeness[best - 1], likeness[best], likeness[best + 1]);
        if c - a > 0.7 * (b - a) {
            pitch -= 1;
        } else if a - c > 0.7 * (b - c) {
            pitch += 1;
        }
    }
    (LOWEST as i32 - pitch) as usize
}

impl Celt {
    /// Writes a frame that is not there at the start of `out`.
    pub fn conceal(&mut self, span: &Span, out: &mut Out) {
        if self.lost.count >= 5 || span.start != 0 {
            self.conceal_as_noise(span);
        } else {
            self.conceal_as_pitch(span);
        }
        for (c, out) in out[..self.channels].iter_mut().enumerate() {
            deemphasise(&self.sound[c][KEPT - span.frames()..KEPT], out, &mut self.emphasis[c]);
        }
        self.lost.count += 1;
        self.missing += 1 << span.log;
    }

    fn conceal_as_noise(&mut self, span: &Span) {
        let fall = if self.lost.count == 0 { 1.5 } else { 0.5 };
        let n = span.frames();
        for c in 0..self.channels {
            let spectrum = &mut self.spectrum[c][..n];
            spectrum.fill(0.0);
            for band in span.bands() {
                let level = if self.lost.count >= 5 {
                    self.background[c][band]
                } else {
                    self.energies[c][band] -= fall;
                    self.energies[c][band]
                };
                let here = (EDGES[band] as usize) << span.log..(EDGES[band + 1] as usize) << span.log;
                let x = &mut spectrum[here];
                for x in x.iter_mut() {
                    *x = (noise(&mut self.seed) as i32 >> 20) as f64;
                }
                normalise(x, energy::amplitude(level, band));
            }
            let sound = &mut self.sound[c];
            sound.copy_within(n.., 0);
            self.transforms.add(spectrum, span.log, 1, &mut sound[KEPT - n..]);
        }
    }

    fn conceal_as_pitch(&mut self, span: &Span) {
        let first = self.lost.count == 0;
        if first {
            self.lost.pitch = find_pitch(&self.sound[..self.channels], &mut self.lost.half);
        }
        let pitch = self.lost.pitch;
        let fade = if first { 1.0 } else { 0.8 };
        let n = span.frames();
        // The new sound has the tail of this frame, and that of the window over it.
        let len = n + 2 * OVERLAP;
        let window = &*WINDOW;
        for (sound, lpc) in self.sound[..self.channels].iter_mut().zip(&mut self.lost.prediction) {
            let last = &sound[KEPT - PERIOD..KEPT];
            if first {
                let edge = |i: usize| window.get(i.min(PERIOD - 1 - i)).copied().unwrap_or(1.0);
                *lpc = predictor(&autocorrelation::<{ ORDER + 1 }>(|i| last[i] * edge(i), PERIOD));
            }
            let excitation = &mut self.lost.excitation;
            for (x, past) in excitation.iter_mut().zip(sound[KEPT - PERIOD - ORDER..KEPT].windows(ORDER + 1)) {
                *x = past[ORDER] + lpc.iter().zip(past[..ORDER].iter().rev()).map(|(a, x)| a * x).sum::<f64>();
            }
            // Whether the sound is dying out, and how fast.
            let period = pitch.min(PERIOD / 2);
            let energy = |x: &[f64]| 1.0 + dot(x, x);
            let before = energy(&excitation[PERIOD - 2 * period..PERIOD - period]);
            let mut decay = (energy(&excitation[PERIOD - period..]).min(before) / before).sqrt();

            let mut fresh = [0.0; ORDER + 960 + 2 * OVERLAP];
            fresh[..ORDER].copy_from_slice(&last[PERIOD - ORDER..]);
            let mut from = PERIOD - pitch;
            let mut copied = 0.0;
            for i in 0..len {
                if from == PERIOD {
                    from -= pitch;
                    decay *= decay;
                }
                copied += last[from] * last[from];
                let past = fresh[i..i + ORDER].iter().rev();
                let predicted: f64 = lpc.iter().zip(past).map(|(a, x)| a * x).sum();
                fresh[i + ORDER] = fade * decay * excitation[from] - predicted;
                from += 1;
            }
            let fresh = &mut fresh[ORDER..][..len];
            let made = dot(fresh, fresh);
            // The prediction must not make more than there was.
            let scale = match () {
                _ if !(copied > 0.2 * made) => 0.0,
                _ if copied < made => ((copied + 1.0) / (made + 1.0)).sqrt(),
                _ => 1.0,
            };
            fresh.iter_mut().for_each(|x| *x *= scale);

            // The tail is stored as the transform leaves it: before the filter
            // that the next frame will pass over it, and with the mirror that
            // it will cancel out.
            sound.copy_within(n.., 0);
            sound[KEPT - n..KEPT].copy_from_slice(&fresh[..n]);
            sound[KEPT..].copy_from_slice(&fresh[n..n + OVERLAP]);
            uncomb(sound, KEPT, self.combs);
            let tail = &mut sound[KEPT..];
            for i in 0..OVERLAP / 2 {
                let j = OVERLAP - 1 - i;
                let folded = window[i] * tail[j] + window[j] * tail[i];
                tail[i] = window[j] * folded;
                tail[j] = window[i] * folded;
            }
        }
    }
}
