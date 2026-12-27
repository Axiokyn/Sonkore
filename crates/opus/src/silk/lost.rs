//! What the speech model plays instead of a lost frame (section 4.4): its last
//! pitch and excitation through its last filter, fading out, over the noise
//! that there was when nobody spoke.

use super::channel::{Channel, HISTORY, LTP, whiten};
use super::filter::{Filter, Lsf, ORDER, expand, from_lsf, inverse_gain};
use super::fixed::mul16;
use super::indices::{Form, LONGEST, Voice};

/// Samples of the last excitation that noise is taken from.
const SOURCE: usize = 128;
/// A pulse, in the integers of the excitation.
const PULSE: f64 = 16384.0;

/// The generator of noise of the speech model.
pub fn noise(seed: i32) -> i32 {
    seed.wrapping_mul(196314165).wrapping_add(907633515)
}

/// The last thing heard, to go on from there.
#[derive(Clone)]
pub struct Last {
    /// Frames lost in a row.
    pub count: usize,
    form: Form,
    filter: Filter,
    /// Pitch lag, which grows little by little.
    lag: f64,
    /// How much of the last period is repeated, and how much noise is added.
    harmonic: f64,
    noise: f64,
    scale: f64,
    gains: [f64; 2],
    seed: i32,
    /// Energy of the last frame made up, if the last one was.
    energy: Option<f64>,
}

impl Last {
    pub fn new(rate: usize) -> Last {
        Last {
            count: 0,
            form: Form { rate, parts: 2 },
            filter: [0; ORDER],
            lag: (5 * rate) as f64,
            harmonic: 0.0,
            noise: 0.0,
            scale: 0.0,
            gains: [1.0; 2],
            seed: 0,
            energy: None,
        }
    }
}

/// Parameters of a frame.
pub struct Sounding<'a> {
    pub form: Form,
    pub voice: Voice,
    pub gains: &'a [i32; 4],
    pub filter: &'a Filter,
    pub lags: &'a [usize; 4],
    pub taps: &'a [[i32; LTP]; 4],
    pub scale: i32,
}

/// The noise of the room, learnt while nobody speaks.
#[derive(Clone)]
pub struct Room {
    lsf: Lsf,
    gain: f64,
    excitation: Vec<f64>,
    tail: [f64; ORDER],
    seed: i32,
}

impl Room {
    pub fn new(order: usize) -> Room {
        let step = i16::MAX / (order as i16 + 1);
        Room {
            lsf: std::array::from_fn(|i| if i < order { step * (i as i16 + 1) } else { 0 }),
            gain: 0.0,
            excitation: vec![0.0; LONGEST],
            tail: [0.0; ORDER],
            seed: 3176576,
        }
    }

    pub fn learn(&mut self, form: Form, lsf: &Lsf, gains: &[i32; 4], excitation: &[i32]) {
        for (mine, &new) in self.lsf.iter_mut().zip(lsf) {
            *mine += mul16(new as i32 - *mine as i32, 16348) as i16;
        }
        let gains = &gains[..form.parts];
        let loudest = (0..form.parts).fold(0, |best, i| if gains[i] > gains[best] { i } else { best });
        let part = form.part();
        self.excitation.copy_within(..(form.parts - 1) * part, part);
        for (to, x) in self.excitation.iter_mut().zip(&excitation[loudest * part..][..part]) {
            *to = *x as f64 / PULSE;
        }
        for &gain in gains {
            self.gain += (gain as f64 / 65536.0 - self.gain) * (4634.0 / 65536.0);
        }
    }

    pub fn hush(&mut self) {
        self.tail = [0.0; ORDER];
    }

    /// Adds the noise to a frame, which has some of its own.
    fn add(&mut self, order: usize, own: f64, frame: &mut [f64]) {
        let gain = (self.gain * self.gain - own * own).max(0.0).sqrt();
        let mut mask = 255;
        while mask > frame.len() as i32 {
            mask >>= 1;
        }
        let filter = from_lsf(&self.lsf[..order]);
        for x in frame {
            self.seed = noise(self.seed);
            let excitation = self.excitation[(self.seed >> 24 & mask) as usize] * gain;
            let predicted: f64 =
                filter[..order].iter().zip(&self.tail).map(|(&a, x)| a as f64 * x).sum::<f64>() / 4096.0;
            self.tail.copy_within(..ORDER - 1, 1);
            self.tail[0] = excitation + predicted;
            *x += self.tail[0];
        }
    }
}

fn energy(x: &[f64]) -> f64 {
    x.iter().map(|x| x * x).sum()
}

impl Last {
    /// Keeps what is needed to go on from a frame.
    pub fn learn(&mut self, frame: &Sounding) {
        let Form { rate, parts } = frame.form;
        self.form = frame.form;
        self.harmonic = 0.0;
        if frame.voice == Voice::Voiced {
            // The strongest of the subframes that the last period covers.
            let covered = frame.lags[parts - 1].div_ceil(frame.form.part()).min(parts);
            for i in (parts - covered..parts).rev() {
                let gain = frame.taps[i].iter().sum::<i32>() as f64 / 16384.0;
                if gain > self.harmonic {
                    self.harmonic = gain;
                    self.lag = frame.lags[i] as f64;
                }
            }
            if self.harmonic > 0.0 {
                self.harmonic = self.harmonic.clamp(0.7, 0.95);
            }
        } else {
            self.lag = (18 * rate) as f64;
        }
        self.filter = *frame.filter;
        self.scale = frame.scale as f64 / 16384.0;
        self.gains = [frame.gains[parts - 2], frame.gains[parts - 1]].map(|gain| gain as f64 / 65536.0);
    }
}

impl Channel {
    /// Makes up a frame.
    pub fn conceal(&mut self, form: Form, out: &mut [f64]) {
        let order = self.book.order;
        let last = &mut self.last;
        if self.fresh {
            last.filter = [0; ORDER];
        }
        // The quieter of the last two subframes gives the noise.
        let part = last.form.part();
        let end = last.form.len();
        let excitation = self.excitation.map(|x| x as f64 / PULSE);
        let level = |i: usize| energy(&excitation[end - (2 - i) * part..][..part]) * last.gains[i].powi(2);
        let end = if level(0) < level(1) { end - part } else { end };
        let source = &excitation[end.saturating_sub(SOURCE)..][..SOURCE];

        let first = last.count == 0;
        let voiced = self.voice == Voice::Voiced;
        let harmonic_fade = if first { 32440.0 } else { 31130.0 } / 32768.0;
        let mut noise_fade = match (voiced, first) {
            (true, true) => 31130.0,
            (true, false) => 26214.0,
            (false, true) => 32440.0,
            (false, false) => 29491.0,
        } / 32768.0;
        expand(&mut last.filter, 64881);
        if first {
            if voiced {
                last.noise = (1.0 - last.harmonic).max(0.2) * last.scale;
            } else {
                last.noise = 1.0;
                // Less noise if the filter makes much of it.
                let gain = inverse_gain(&last.filter[..order]) as f64 / (1 << 30) as f64;
                noise_fade *= 8.0 * gain.clamp(1.0 / 256.0, 1.0 / 8.0);
            }
        }

        let rounded = |lag: f64| (lag + 0.5) as usize;
        let mut lag = rounded(last.lag);
        let from = HISTORY - lag - LTP / 2;
        let mut residual = [0.0; HISTORY + LONGEST];
        let white = whiten(&self.past, &last.filter[..order], from..HISTORY);
        residual[from..HISTORY].iter_mut().zip(white).for_each(|(to, x)| *to = x as f64);
        let mut at = HISTORY;
        for _ in 0..form.parts {
            for _ in 0..form.part() {
                last.seed = noise(last.seed);
                let new = source[(last.seed >> 25 & 127) as usize] * last.gains[1];
                residual[at] = last.harmonic * residual[at - lag] + last.noise * new;
                at += 1;
            }
            last.harmonic *= harmonic_fade;
            last.noise *= noise_fade;
            last.lag = (last.lag * (1.0 + 655.0 / 65536.0)).min((18 * form.rate) as f64);
            lag = rounded(last.lag);
        }
        let filter = last.filter.map(|a| a as f64 / 4096.0);
        // The memory of the filter is that of the decoder, at its scale.
        let scale = self.level as f64 / 65536.0 / PULSE;
        let mut line = [0.0; ORDER + LONGEST];
        line[..ORDER].copy_from_slice(&self.tail.map(|x| x as f64 * scale));
        for (i, out) in out.iter_mut().enumerate() {
            let past = line[ORDER + i - order..ORDER + i].iter().rev();
            *out = residual[HISTORY + i] + filter.iter().zip(past).map(|(a, x)| a * x).sum::<f64>();
            line[ORDER + i] = *out;
            self.past[HISTORY + i] = out.round() as i16;
        }
        for (tail, x) in self.tail.iter_mut().zip(&line[form.len()..]) {
            *tail = (x / scale).round() as i32;
        }
        last.count += 1;
        self.lag = lag;
    }

    /// Joins a frame to what was made up, and adds the noise of the room.
    pub fn glue(&mut self, frame: &mut [f64]) {
        if self.last.count > 0 {
            self.last.energy = Some(energy(frame));
            self.room.add(self.book.order, self.last.noise * self.last.gains[1], frame);
            return;
        }
        self.room.hush();
        let Some(before) = self.last.energy.take() else { return };
        let now = energy(frame);
        if now > before {
            // The voice comes back little by little.
            let mut gain = (before / now).sqrt();
            let step = 4.0 * (1.0 - gain) / frame.len() as f64;
            for x in frame {
                *x *= gain;
                gain += step;
                if gain > 1.0 {
                    break;
                }
            }
        }
    }
}
