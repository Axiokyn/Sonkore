//! Sample-rate conversion, in double precision, interleaved.
//!
//! The engine builds one only when it is needed (an output that refuses the
//! track's rate, upsampling, PCM→DSD, the convolver's impulse response at
//! another rate), so a bit-perfect session carries none.
//!
//! **How it converts.** [`Filter::Linear`] and [`Filter::LinearSteep`] work
//! in the frequency domain, a block at a time (`spectral.rs`), with a
//! Kaiser-windowed sinc whose length sets how steep it is: at least
//! [`LINEAR_TAPS`] or [`STEEP_TAPS`] samples of the lower rate. The stop band
//! starts at the lower Nyquist. [`Filter::Minimum`] and
//! [`Filter::Intermediate`] use a polyphase FIR (`polyphase.rs`): a
//! Kaiser-windowed sinc, flat to 0.96 of the lower Nyquist and ~190 dB down
//! from it, turned minimum phase by the cepstral method, or halfway between
//! that and linear phase. The same FIR takes the linear filters when the
//! rates have a large prime in them (22255 Hz), which would make the
//! transforms slow.
//!
//! Measured with sines (tests/resampler_quality.rs and, for soxr, reference
//! values recorded earlier), as fractions of the lower Nyquist:
//!
//! | | ripple to 0.9 | flat (±0.1 dB) to | stop band from 1.005 |
//! |---|---|---|---|
//! | soxr VHQ linear | 2–5·10⁻³ dB | 0.925 | 182 dB |
//! | this, `Linear` | < 4·10⁻¹⁰ dB | 0.945–0.965 | 214–245 dB |
//! | soxr VHQ steep | 1·10⁻³ dB | 0.985 | 189 dB |
//! | this, `LinearSteep` | < 1·10⁻¹⁰ dB | 0.985 | 218–231 dB |
//! | this, `Minimum`, `Intermediate` | < 2·10⁻⁷ dB | 0.965 | 191–195 dB |
//!
//! A click's energy more than 8 lower-rate samples before its peak: `Linear`
//! 4–6·10⁻³ (−23 dB), intermediate 7–10·10⁻⁶ (−51 dB), minimum none.
//!
//! **To DSD's rates.** Past 16× each filter only doubles the rate, and a
//! short FIR (`lift`) does the rest: the images it has to stop are far from
//! the music, so 32 samples are enough for 220 dB.
//!
//! **Timing.** The output starts at the input's first frame (the filter's
//! delay is taken off), and after [`Resampler::drain`] it holds exactly
//! `round(input frames · out / in)` frames, the count soxr gives. A click
//! peaks on its own time with every filter. [`Resampler::delay_frames`] is
//! soxr_delay(): the output frames still owed for the input taken so far
//! (filter delay plus what is buffered).
//!
//! Real-time use: everything is allocated by the constructor; `process` and
//! `drain` only write into the caller's `Vec`, which does not reallocate once
//! it has the capacity [`Resampler::max_output_frames`] gives for the block.

use crate::polyphase::{self, Phase, Polyphase, bessel_i0, sinc};
use crate::spectral::{Lowpass, Spectral};

/// The filter's phase response and steepness (`playback/resampleFilter` 0–3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Filter {
    /// Symmetric: pre- and post-ringing. Flat to ~0.95 of Nyquist.
    #[default]
    Linear,
    /// soxr's intermediate phase: the phase halfway between linear and
    /// minimum, a little pre-ringing (−51 dB of a click's energy).
    Intermediate,
    /// Minimum phase: no pre-ringing, all the ringing after the peak.
    Minimum,
    /// Linear with a steeper transition: flat to ~0.985 of Nyquist
    /// (21.7 kHz at 44.1 kHz instead of ~21 kHz).
    LinearSteep,
}

impl Filter {
    /// From the settings' index (0 linear, 1 intermediate, 2 minimum, 3 steep).
    pub fn from_index(i: i64) -> Self {
        match i {
            1 => Filter::Intermediate,
            2 => Filter::Minimum,
            3 => Filter::LinearSteep,
            _ => Filter::Linear,
        }
    }
}

/// The least length of [`Filter::Linear`], in samples of the lower rate.
pub const LINEAR_TAPS: usize = 400;
/// The least length of [`Filter::LinearSteep`].
pub const STEEP_TAPS: usize = 2048;
/// The most channels a resampler takes.
pub const MAX_CHANNELS: usize = 8;
fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

pub struct Resampler {
    engine: Engine,
    channels: usize,
    in_rate: u32,
    out_rate: u32,
    /// in / gcd and out / gcd: the exact ratio is b / a.
    a: u64,
    b: u64,
    in_total: u64,
    out_total: u64,
    drained: bool,
}

enum Engine {
    Spectral(Box<Spectral>),
    Fir(Polyphase),
    /// To a rate over [`ONE_STAGE_MAX`] times higher (PCM→DSD): the filter
    /// to twice the input's rate, then [`lift`].
    TwoStage {
        first: Box<Resampler>,
        rest: Box<Resampler>,
        mid: Vec<f64>,
    },
}

/// The most a rate is raised in one stage (44.1 → 705.6 kHz).
const ONE_STAGE_MAX: u64 = 16;
/// Input frames the two-stage converter passes through at a time.
const STAGE_CHUNK: usize = 1024;

/// From twice a rate to a much higher one: the music ends at a quarter of
/// the rate and its first image starts at three quarters, so the filter has
/// all that to close in.
fn lift(a: u64, b: u64, channels: usize) -> Polyphase {
    const HALF: f64 = 15.0;
    const BETA: f64 = 23.3; // 220 dB
    let norm = bessel_i0(BETA);
    Polyphase::with(HALF, HALF, a, b, channels, |t| {
        let r = t / HALF;
        if r.abs() > 1.0 { 0.0 } else { sinc(t) * bessel_i0(BETA * (1.0 - r * r).sqrt()) / norm }
    })
}

impl Resampler {
    /// A converter from `in_rate` to `out_rate`.
    pub fn new(in_rate: u32, out_rate: u32, channels: usize, filter: Filter) -> Result<Self, String> {
        Self::check(in_rate, out_rate, channels)?;
        let g = gcd(in_rate as u64, out_rate as u64);
        let (a, b) = (in_rate as u64 / g, out_rate as u64 / g);
        if b > ONE_STAGE_MAX * a {
            let double = in_rate * 2;
            let first = Box::new(Self::new(in_rate, double, channels, filter)?);
            let g = gcd(double as u64, out_rate as u64);
            let (c, d) = (double as u64 / g, out_rate as u64 / g);
            let rest = Box::new(Self::build(Engine::Fir(lift(c, d, channels)), double, out_rate, channels, c, d));
            let mid = Vec::with_capacity(first.max_output_frames(STAGE_CHUNK) * channels);
            return Ok(Self::build(Engine::TwoStage { first, rest, mid }, in_rate, out_rate, channels, a, b));
        }
        let linear = |taps: usize| {
            if Spectral::suits(a, b) {
                return Engine::Spectral(Box::new(Spectral::new(a, b, taps, channels)));
            }
            let lowpass = Lowpass::new(taps as f64);
            // Input frames per sample of the lower rate.
            let stretch = (a as f64 / b as f64).max(1.0);
            let reach = lowpass.half * stretch;
            Engine::Fir(Polyphase::with(reach, reach, a, b, channels, |t| lowpass.at(t / stretch)))
        };
        let engine = match filter {
            Filter::Linear => linear(LINEAR_TAPS),
            Filter::LinearSteep => linear(STEEP_TAPS),
            Filter::Minimum => Engine::Fir(Polyphase::new(polyphase::kernel(Phase::Minimum), a, b, channels)),
            Filter::Intermediate => Engine::Fir(Polyphase::new(polyphase::kernel(Phase::Intermediate), a, b, channels)),
        };
        Ok(Self::build(engine, in_rate, out_rate, channels, a, b))
    }

    fn check(in_rate: u32, out_rate: u32, channels: usize) -> Result<(), String> {
        if in_rate == 0 || out_rate == 0 {
            return Err("Resampler: invalid sample rate".into());
        }
        if channels == 0 || channels > MAX_CHANNELS {
            return Err("Resampler: 1 to 8 channels".into());
        }
        Ok(())
    }

    fn build(engine: Engine, in_rate: u32, out_rate: u32, channels: usize, a: u64, b: u64) -> Self {
        let mut r = Resampler { engine, channels, in_rate, out_rate, a, b, in_total: 0, out_total: 0, drained: false };
        r.clear();
        r
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// out / in.
    pub fn ratio(&self) -> f64 {
        self.b as f64 / self.a as f64
    }

    /// An upper bound of the frames one `process` call with `input_frames`
    /// frames (or a `drain`) writes: reserve this much to keep the path free
    /// of allocations.
    pub fn max_output_frames(&self, input_frames: usize) -> usize {
        match &self.engine {
            Engine::Spectral(s) => s.max_output(input_frames),
            // Every output the input completes, and the look-ahead's when
            // draining.
            Engine::Fir(f) => ((input_frames + f.lead() + 2) as u64 * self.b).div_ceil(self.a) as usize + 2,
            Engine::TwoStage { first, rest, .. } => {
                rest.max_output_frames(first.max_output_frames(input_frames)) + rest.max_output_frames(0)
            }
        }
    }

    /// Converts interleaved frames; `output` is cleared and gets what is
    /// ready. Returns the frames written.
    pub fn process(&mut self, input: &[f64], output: &mut Vec<f64>) -> usize {
        output.clear();
        self.feed(input, output);
        output.len() / self.channels
    }

    /// `process`, appending to `output`.
    fn feed(&mut self, input: &[f64], output: &mut Vec<f64>) {
        let ch = self.channels;
        let rest = &input[..input.len() / ch * ch];
        self.in_total += (rest.len() / ch) as u64;
        self.drained = false;
        match &mut self.engine {
            Engine::Spectral(s) => self.out_total += s.push(rest, output),
            Engine::Fir(f) => self.out_total += f.push(Some(rest), rest.len() / ch, output, u64::MAX),
            Engine::TwoStage { first, rest: next, mid } => {
                let before = output.len();
                for chunk in rest.chunks(STAGE_CHUNK * ch) {
                    mid.clear();
                    first.feed(chunk, mid);
                    next.feed(mid, output);
                }
                self.out_total += ((output.len() - before) / ch) as u64;
            }
        }
    }

    /// End of input: everything still owed, up to exactly
    /// `round(input · out / in)` frames in all. Returns the frames written;
    /// 0 once drained (so `while drain() > 0` loops end as with soxr).
    pub fn drain(&mut self, output: &mut Vec<f64>) -> usize {
        output.clear();
        self.finish(output);
        output.len() / self.channels
    }

    /// `drain`, appending to `output`.
    fn finish(&mut self, output: &mut Vec<f64>) {
        if self.drained {
            return;
        }
        let ch = self.channels;
        // round(in · b / a), exactly.
        let target = ((self.in_total as u128 * self.b as u128 * 2 + self.a as u128) / (2 * self.a as u128)) as u64;
        let owed = target.saturating_sub(self.out_total);
        match &mut self.engine {
            Engine::Spectral(s) => self.out_total += s.finish(owed, output),
            // Silence past the end, as far as the last output looks.
            Engine::Fir(f) => self.out_total += f.push(None, f.lead() + 2, output, owed),
            Engine::TwoStage { first, rest, mid } => {
                // Both stages keep the length rule, so the second ends on
                // round(in · out / in) too.
                let before = output.len();
                mid.clear();
                first.finish(mid);
                rest.feed(mid, output);
                rest.finish(output);
                self.out_total += ((output.len() - before) / ch) as u64;
            }
        }
        self.drained = true;
    }

    /// Back to the start: no input held, the filter's delay to drop again.
    pub fn clear(&mut self) {
        match &mut self.engine {
            Engine::Spectral(s) => s.clear(),
            Engine::Fir(f) => f.clear(),
            Engine::TwoStage { first, rest, .. } => {
                first.clear();
                rest.clear();
            }
        }
        self.in_total = 0;
        self.out_total = 0;
        self.drained = false;
    }

    /// Output frames the converter owes for the input taken so far (its
    /// filter's delay plus what is buffered): heard later than the input
    /// that went in. soxr_delay().
    pub fn delay_frames(&self) -> f64 {
        if self.drained {
            return 0.0;
        }
        self.in_total as f64 * self.ratio() - self.out_total as f64
    }

    /// The same delay in input frames (for position arithmetic).
    pub fn delay_input_frames(&self) -> f64 {
        self.delay_frames() / self.ratio()
    }
}
