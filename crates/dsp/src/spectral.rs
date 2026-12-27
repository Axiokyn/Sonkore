//! Linear-phase sample-rate conversion by overlap-add in the frequency
//! domain.
//!
//! A block of `k·a` input frames (a/b = in/out reduced) becomes `k·b` output
//! frames. The block is padded with as much silence, transformed, multiplied
//! by the anti-alias filter's response and transformed back at the output's
//! size: dropping or adding bins changes the rate, and what hangs over the
//! block's end is added to the next one. The filter is a Kaiser-windowed sinc
//! as long as a block, so `k` sets how steep it is. It is applied with zero
//! phase (its response is real), so it adds no rounding of its own to the
//! phase, and the output comes half a block late.

use sonkore_fft::{Complex, RealFft};

use crate::polyphase::{bessel_i0, sinc};

/// How far down the filter leaves what it has to stop.
const STOP_DB: f64 = 200.0;

/// A linear-phase low-pass of `taps` samples at the lower rate: closed
/// ([`STOP_DB`]) from that rate's Nyquist on, and as flat as the length
/// allows below it.
pub struct Lowpass {
    /// Half its length, in samples of the lower rate.
    pub half: f64,
    /// The -6 dB point, as a fraction of the lower Nyquist.
    cutoff: f64,
    beta: f64,
    norm: f64,
}

impl Lowpass {
    pub fn new(taps: f64) -> Self {
        // Kaiser's formulas: the transition's width in cycles per sample, and
        // the window that gives that attenuation.
        let width = (STOP_DB - 7.95) / (14.36 * taps);
        let beta = 0.1102 * (STOP_DB - 8.7);
        Lowpass { half: taps / 2.0, cutoff: 1.0 - width, beta, norm: bessel_i0(beta) }
    }

    /// Its value `t` samples of the lower rate from the centre.
    pub fn at(&self, t: f64) -> f64 {
        let r = t / self.half;
        if r.abs() > 1.0 {
            return 0.0;
        }
        sinc(t * self.cutoff) * bessel_i0(self.beta * (1.0 - r * r).sqrt()) / self.norm
    }
}

pub struct Spectral {
    channels: usize,
    /// Input and output frames per block.
    block_in: usize,
    block_out: usize,
    analysis: RealFft,
    synthesis: RealFft,
    /// The filter's response at the bins both sizes have.
    gain: Vec<f64>,
    /// Per channel, the block being filled and as much silence.
    input: Vec<f64>,
    held: usize,
    spectrum_in: Vec<Complex>,
    spectrum_out: Vec<Complex>,
    time: Vec<f64>,
    /// Per channel, what the last block left for this one.
    tails: Vec<f64>,
    /// Per channel, a converted block.
    ready: Vec<f64>,
    /// Output frames of the filter's delay still to drop.
    skip: usize,
}

/// The sizes the transforms are quick at.
fn quick(mut n: usize) -> bool {
    for p in [2, 3, 5, 7] {
        while n % p == 0 {
            n /= p;
        }
    }
    n == 1
}

impl Spectral {
    /// Whether the transforms are quick for these rates: a large prime in
    /// them would be in every block.
    pub fn suits(a: u64, b: u64) -> bool {
        [a, b].into_iter().all(|mut n| {
            for p in [2, 3, 5, 7, 11, 13] {
                while n % p == 0 {
                    n /= p;
                }
            }
            n == 1
        })
    }

    /// `taps`: the least length of the filter, at the lower of the rates.
    pub fn new(a: u64, b: u64, taps: usize, channels: usize) -> Self {
        let (a, b) = (a as usize, b as usize);
        let low = a.min(b);
        // Even, so that half a block is a whole number of frames.
        let mut k = taps.div_ceil(low).next_multiple_of(2);
        while !quick(k) {
            k += 2;
        }
        let (block_in, block_out) = (k * a, k * b);
        let mut analysis = RealFft::new(2 * block_in);
        let synthesis = RealFft::new(2 * block_out);
        let mut spectrum_in = analysis.spectrum();
        let spectrum_out = synthesis.spectrum();

        // The filter around frame 0, its first half at the end.
        let lowpass = Lowpass::new((k * low) as f64);
        let step = low as f64 / a as f64;
        let mut h = vec![0.0; 2 * block_in];
        for i in 0..=block_in / 2 {
            let v = lowpass.at(i as f64 * step);
            h[i] = v;
            if i > 0 {
                h[2 * block_in - i] = v;
            }
        }
        analysis.forward(&h, &mut spectrum_in);
        // Level 1 at 0 Hz, over the transforms' own.
        let scale = 1.0 / (spectrum_in[0].re * (2 * block_in) as f64);
        let gain = spectrum_in[..block_in.min(block_out)].iter().map(|h| h.re * scale).collect();

        let mut s = Spectral {
            channels,
            block_in,
            block_out,
            analysis,
            synthesis,
            gain,
            input: vec![0.0; 2 * block_in * channels],
            held: 0,
            spectrum_in,
            spectrum_out,
            time: vec![0.0; 2 * block_out],
            tails: vec![0.0; block_out * channels],
            ready: vec![0.0; block_out * channels],
            skip: 0,
        };
        s.clear();
        s
    }

    pub fn clear(&mut self) {
        self.input.fill(0.0);
        self.held = 0;
        self.tails.fill(0.0);
        self.skip = self.block_out / 2;
    }

    /// The most output frames `frames` more of input can complete, or the
    /// silence that ends it.
    pub fn max_output(&self, frames: usize) -> usize {
        ((self.held + frames) / self.block_in).max(2) * self.block_out
    }

    /// Takes interleaved frames and appends to `out` what they complete.
    pub fn push(&mut self, mut input: &[f64], out: &mut Vec<f64>) -> u64 {
        let ch = self.channels;
        let mut given = 0;
        while !input.is_empty() {
            let n = (self.block_in - self.held).min(input.len() / ch);
            let (now, later) = input.split_at(n * ch);
            for (c, block) in self.input.chunks_exact_mut(2 * self.block_in).enumerate() {
                for (x, frame) in block[self.held..].iter_mut().zip(now.chunks_exact(ch)) {
                    *x = frame[c];
                }
            }
            self.held += n;
            input = later;
            if self.held == self.block_in {
                given += self.convert(u64::MAX, out);
            }
        }
        given
    }

    /// Silence after the input until `owed` more frames have been appended.
    pub fn finish(&mut self, owed: u64, out: &mut Vec<f64>) -> u64 {
        let mut given = 0;
        while given < owed {
            for block in self.input.chunks_exact_mut(2 * self.block_in) {
                block[self.held..self.block_in].fill(0.0);
            }
            given += self.convert(owed - given, out);
        }
        given
    }

    /// Converts the block and appends it, up to `limit` frames.
    fn convert(&mut self, limit: u64, out: &mut Vec<f64>) -> u64 {
        let (ch, n) = (self.channels, self.block_out);
        let bins = self.gain.len();
        for c in 0..ch {
            self.analysis.forward(&self.input[2 * self.block_in * c..][..2 * self.block_in], &mut self.spectrum_in);
            for ((y, x), g) in self.spectrum_out.iter_mut().zip(&self.spectrum_in).zip(&self.gain) {
                *y = Complex::new(x.re * g, x.im * g);
            }
            self.spectrum_out[bins..].fill(Complex::new(0.0, 0.0));
            self.synthesis.inverse(&self.spectrum_out, &mut self.time);
            // The filter reaches half a block back: that part is at the end.
            let (ready, tail) = (&mut self.ready[n * c..][..n], &mut self.tails[n * c..][..n]);
            let half = n / 2;
            for i in 0..half {
                ready[i] = tail[i] + self.time[2 * n - half + i];
                ready[half + i] = tail[half + i] + self.time[i];
            }
            tail.copy_from_slice(&self.time[half..half + n]);
        }
        self.held = 0;
        let from = self.skip.min(n);
        self.skip -= from;
        let count = ((n - from) as u64).min(limit) as usize;
        let at = out.len();
        out.resize(at + count * ch, 0.0);
        for (c, ready) in self.ready.chunks_exact(n).enumerate() {
            for (frame, v) in out[at..].chunks_exact_mut(ch).zip(&ready[from..]) {
                frame[c] = *v;
            }
        }
        count as u64
    }
}
