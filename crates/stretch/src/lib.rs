//! Pitch, tempo and rate in f64: [`Shifter`] stretches time with a phase
//! vocoder ([`vocoder`]) and then reads the result faster or slower
//! ([`resample`]).
//!
//! - A pitch ratio P and a tempo T: stretched by P / T, then read at P.
//! - The rate R is only the reading: nothing but the resampler touches the
//!   sound.
//!
//! [`Stage`] is what the engine runs: a [`Shifter`] that follows its
//! [`StretchControl`].

#[macro_use]
mod phase;
mod control;
mod onsets;
pub mod resample;
mod stage;
pub mod vocoder;

pub use control::StretchControl;
pub use stage::Stage;

use resample::Resample;
use vocoder::Vocoder;

pub struct Shifter {
    channels: usize,
    vocoder: Vocoder,
    /// Output over source frames in the vocoder.
    stretch: f64,
    /// The vocoder is at work: it is left out until something needs it.
    stretching: bool,
    resample: Resample,
    ready: Vec<f64>,
    given: usize,
    /// Source frames taken since the start.
    taken: i64,
    /// Frames the resampler got since the start.
    passed: i64,
    plane: Vec<f64>,
}

impl Shifter {
    pub fn new(rate: u32, channels: usize) -> Shifter {
        Self::with_vocoder(rate, channels, Vocoder::new(rate, channels))
    }

    pub fn with_vocoder(rate: u32, channels: usize, vocoder: Vocoder) -> Shifter {
        Shifter {
            channels,
            vocoder,
            stretch: 1.0,
            stretching: false,
            resample: Resample::new(rate, channels),
            ready: Vec::new(),
            given: 0,
            taken: 0,
            passed: 0,
            plane: Vec::new(),
        }
    }

    /// The ratios from the next frames on (1 = as it is).
    pub fn set(&mut self, pitch: f64, tempo: f64, rate: f64) {
        self.stretch = pitch / tempo;
        self.stretching |= self.stretch != 1.0;
        self.vocoder.set_stretch(self.stretch);
        self.resample.set_step(pitch * rate);
    }

    /// Takes interleaved frames.
    pub fn put(&mut self, frames: &[f64]) {
        let ch = self.channels;
        self.taken += (frames.len() / ch) as i64;
        if self.stretching {
            for c in 0..ch {
                self.vocoder.put(c, frames.iter().skip(c).step_by(ch).copied());
            }
            let (resample, passed) = (&mut self.resample, &mut self.passed);
            self.vocoder.run(&mut |c, x| {
                resample.put(c, x);
                if c == 0 {
                    *passed += x.len() as i64;
                }
            });
        } else {
            for c in 0..ch {
                self.plane.clear();
                self.plane.extend(frames.iter().skip(c).step_by(ch));
                self.resample.put(c, &self.plane);
            }
        }
        self.tidy();
        self.resample.run(&mut self.ready);
    }

    /// Frames ready to be received.
    pub fn available(&self) -> usize {
        self.ready.len() / self.channels - self.given
    }

    /// Copies up to `out.len() / channels` frames; returns how many.
    pub fn receive(&mut self, out: &mut [f64]) -> usize {
        let ch = self.channels;
        let n = self.available().min(out.len() / ch);
        out[..n * ch].copy_from_slice(&self.ready[self.given * ch..(self.given + n) * ch]);
        self.given += n;
        n
    }

    fn tidy(&mut self) {
        if self.given > 0 {
            self.ready.drain(..self.given * self.channels);
            self.given = 0;
        }
    }

    /// The end of the stream: everything goes out, and it is ready for
    /// another one.
    pub fn finish(&mut self) {
        self.end(false);
    }

    /// The settings went back to neutral: what it holds goes out, easing
    /// into the source as it is, so that the source can go on after it.
    pub fn finish_plain(&mut self) {
        self.end(true);
    }

    fn end(&mut self, plain: bool) {
        self.tidy();
        if self.stretching {
            let resample = &mut self.resample;
            self.vocoder.finish(plain, &mut |c, x| resample.put(c, x));
        }
        if plain {
            // A whole number of frames is left, so the last one falls right
            // before the source's next.
            let held = self.resample.held();
            self.resample.set_step(held / held.round().max(1.0));
        }
        self.resample.finish(&mut self.ready);
        if plain {
            self.set(1.0, 1.0, 1.0);
        }
        self.stretching = self.stretch != 1.0;
        self.taken = 0;
        self.passed = 0;
    }

    /// Drops everything (a seek).
    pub fn clear(&mut self) {
        self.vocoder.clear();
        self.resample.clear();
        self.ready.clear();
        self.given = 0;
        self.taken = 0;
        self.passed = 0;
        self.stretching = self.stretch != 1.0;
    }

    /// Source frames taken that have not been received yet.
    pub fn held(&self) -> f64 {
        let inside = self.resample.held() + self.available() as f64 * self.resample.step();
        if !self.stretching {
            return inside;
        }
        let at = self.vocoder.source_time(self.passed as f64 - inside);
        (self.taken as f64 - at).max(0.0)
    }
}
