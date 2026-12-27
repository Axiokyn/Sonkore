//! DSD (DSF, DSDIFF and DST) to PCM, in double precision, for outputs that
//! take no DSD:
//!
//! 1. the 1-bit stream to 352.8 kHz (384 kHz on the 48 kHz family): a
//!    linear-phase FIR (Kaiser window, 160 dB stop band) flat up to the
//!    output's Nyquist frequency and closed from where content would fold onto
//!    it, evaluated a byte of bits at a time from tables (the filter's sum for
//!    each of the 256 patterns of 8 bits). Bit-exact with the recorded reference.
//! 2. 352.8 kHz to the output rate: a linear-phase FIR (Kaiser window, 190 dB
//!    stop band) computed on every fourth or second sample: DSD64 to 88.2 kHz,
//!    flat to 30 kHz; DSD128 to 176.4 kHz, flat to 50 and closed from 70 kHz;
//!    DSD256 and DSD512 to 176.4 kHz, flat to 70 kHz. See [`Stage2Design`].
//!
//! The level is kept: a stream of all ones is PCM full scale (the SACD 0 dB
//! reference, 50 % modulation, is -6 dBFS), so nothing clips. The output is
//! time-aligned with the DSD (both stages are linear phase and their delay is
//! taken out), its length is the file's, and a seek lands on the same samples
//! as playing from the start.

use std::f64::consts::PI;
use std::path::Path;

use crate::decoder::DsdDecoder;
use crate::{Decoder, DsdMode, DsdPacking, Result, SILENCE_BYTE, Source, StreamInfo, double_to_s32};

pub const STOPBAND_DB: f64 = 160.0;
const BLOCK_WORDS: usize = 4096; // DSD read per step: 16 KB per channel
const SEEK_PREROLL: u64 = 8192; // intermediate samples run before a seek's target (23 ms)

/// DSD bytes per intermediate sample: the intermediate rate is the DSD rate /
/// 8k, 352.8 or 384 kHz (DSD on the 44.1 or the 48 kHz family), k a power
/// of two. Rounding against 352.8 kHz alone gave DSD512 on the 48 kHz family
/// (24.576 MHz) k = 9: 341.3 kHz, and a 170.7 kHz output.
fn bytes_per_sample(dsd_rate: u32) -> u32 {
    let base = if dsd_rate % 44_100 == 0 { 352_800 } else { 384_000 };
    let k = ((dsd_rate / 8 + base / 2) / base).max(1);
    // The nearest power of two at or below (exact on both families).
    1 << (31 - k.leading_zeros())
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0f64, 1.0f64);
    for k in 1..200 {
        term *= (x / (2.0 * k as f64)) * (x / (2.0 * k as f64));
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// The second stage's band edges in Hz (flat to `pass_hz`, closed from `stop_hz`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub pass_hz: f64,
    pub stop_hz: f64,
}

/// How stage 2 is built for a DSD rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage2Design {
    /// 352800 (or 384000).
    pub input_rate: u32,
    pub output_rate: u32,
    pub band: Band,
    /// The filter's length at the input rate, odd.
    pub taps: usize,
}

const STAGE2_STOPBAND_DB: f64 = 195.0;

impl Stage2Design {
    pub fn for_rate(dsd_rate: u32) -> Self {
        let k = bytes_per_sample(dsd_rate);
        let input_rate = dsd_rate / (8 * k);
        let band = DsdToPcm::second_stage(dsd_rate);
        let width = (band.stop_hz - band.pass_hz) / input_rate as f64; // cycles per input sample
        // Kaiser's estimate, a little short for a stop band this deep.
        let half = (1.04 * (STAGE2_STOPBAND_DB - 7.95) / (14.36 * width) / 2.0).ceil() as usize;
        Stage2Design { input_rate, output_rate: DsdToPcm::output_rate(dsd_rate), band, taps: 2 * half + 1 }
    }
}

/// `taps` samples of a sinc in a Kaiser window, symmetric, with level 1 at
/// 0 Hz. `cutoff`: its -6 dB point, in cycles per sample.
fn kaiser_sinc(taps: usize, cutoff: f64, stopband_db: f64) -> Vec<f64> {
    let beta = 0.1102 * (stopband_db - 8.7);
    let centre = (taps as f64 - 1.0) / 2.0;
    let norm = bessel_i0(beta);
    let mut sum = 0.0;
    let mut h: Vec<f64> = (0..taps)
        .map(|n| {
            let t = n as f64 - centre;
            let x = 2.0 * PI * cutoff * t;
            let sinc = 2.0 * cutoff * if x == 0.0 { 1.0 } else { x.sin() / x };
            let r = t / centre;
            let v = sinc * bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / norm;
            sum += v;
            v
        })
        .collect();
    for v in &mut h {
        *v /= sum;
    }
    h
}

/// Sum of products (`a` and `b` of one length).
fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut s = [0.0f64; 8];
    let (a, rest_a) = a.as_chunks::<8>();
    let (b, rest_b) = b.as_chunks::<8>();
    for (x, y) in a.iter().zip(b) {
        for k in 0..8 {
            s[k] += x[k] * y[k];
        }
    }
    let rest: f64 = rest_a.iter().zip(rest_b).map(|(x, y)| x * y).sum();
    ((s[0] + s[4]) + (s[1] + s[5])) + ((s[2] + s[6]) + (s[3] + s[7])) + rest
}

/// One frame out of every `ratio`, filtered: output frame m is centred on
/// input frame `m * ratio`. Interleaved in and out.
struct Stage2 {
    taps: Vec<f64>,
    ratio: usize,
    /// Per channel, the input the next outputs read, the next one's window
    /// first.
    held: Vec<Vec<f64>>,
    fed: u64,
    produced: u64,
}

impl Stage2 {
    fn new(design: &Stage2Design, channels: usize) -> Self {
        let cutoff = (design.band.pass_hz + design.band.stop_hz) / 2.0 / design.input_rate as f64;
        let mut s = Stage2 {
            taps: kaiser_sinc(design.taps, cutoff, STAGE2_STOPBAND_DB),
            ratio: (design.input_rate / design.output_rate) as usize,
            held: vec![Vec::new(); channels],
            fed: 0,
            produced: 0,
        };
        s.clear();
        s
    }

    fn clear(&mut self) {
        // Silence before the input, as far back as the first output reads.
        for held in &mut self.held {
            held.clear();
            held.resize(self.taps.len() / 2, 0.0);
        }
        self.fed = 0;
        self.produced = 0;
    }

    /// Every output whose window is in, up to `limit` of them.
    fn run(&mut self, limit: usize, out: &mut Vec<f64>) {
        let (ch, taps) = (self.held.len(), self.taps.len());
        let count = match self.held[0].len().checked_sub(taps) {
            Some(more) => (more / self.ratio + 1).min(limit),
            None => 0,
        };
        let at = out.len();
        out.resize(at + count * ch, 0.0);
        for (c, held) in self.held.iter_mut().enumerate() {
            for (m, frame) in out[at..].chunks_exact_mut(ch).enumerate() {
                // (The filter reads the same backwards.)
                frame[c] = dot(&self.taps, &held[m * self.ratio..][..taps]);
            }
            held.drain(..count * self.ratio);
        }
        self.produced += count as u64;
    }

    fn process(&mut self, x: &[f64], out: &mut Vec<f64>) {
        let ch = self.held.len();
        for (c, held) in self.held.iter_mut().enumerate() {
            held.extend(x.iter().skip(c).step_by(ch));
        }
        self.fed += (x.len() / ch) as u64;
        self.run(usize::MAX, out);
    }

    /// End of input: silence after it, up to the input's length.
    fn drain(&mut self, out: &mut Vec<f64>) {
        let owed = (self.fed.div_ceil(self.ratio as u64) - self.produced) as usize;
        for held in &mut self.held {
            held.resize(held.len() + self.taps.len() / 2, 0.0);
        }
        self.run(owed, out);
    }
}

/// DSD to PCM: f64 at 88.2 kHz (DSD64) or 176.4 kHz.
pub struct DsdToPcm {
    dsd: DsdDecoder,
    info: StreamInfo,
    channels: usize,
    bytes_per_sample: u32, // DSD bytes per intermediate sample (1 at DSD64, 8 at DSD512)
    ratio: u32,            // intermediate samples per output frame
    table_bytes: u32,      // filter length in bytes (taps / 8)
    intermediate_total: u64,
    table: Vec<f64>, // [table_bytes][256]

    // DSD bytes of each channel, absolute byte `buffer_start` first.
    bytes: Vec<Vec<u8>>,
    buffer_start: i64,
    next_intermediate: u64, // the next intermediate sample to compute
    input_ended: bool,
    drained: bool,
    words: Vec<i32>,
    mid: Vec<f64>,

    stage2: Option<Stage2>, // None: the intermediate samples themselves (tests)
    pending: Vec<f64>,      // converted output not handed out yet (1.0 = full scale)
    pending_pos: usize,
    discard: u64,  // output frames to drop (the pre-roll of a seek)
    position: u64, // output frames handed out
}

trait OutSample: Copy + Default {
    fn from_f64(v: f64) -> Self;
}

impl OutSample for f64 {
    #[inline]
    fn from_f64(v: f64) -> Self {
        v
    }
}

impl OutSample for i32 {
    #[inline]
    fn from_f64(v: f64) -> Self {
        double_to_s32(v)
    }
}

impl DsdToPcm {
    pub const STOPBAND_DB: f64 = STOPBAND_DB;

    pub fn open(path: &Path) -> Result<Self> {
        Self::with_decoder(DsdDecoder::open(path, DsdPacking::NativeU32Be)?, true)
    }

    pub fn from_source(source: Box<dyn Source>) -> Result<Self> {
        Self::with_decoder(DsdDecoder::from_source(source, DsdPacking::NativeU32Be)?, true)
    }

    /// Stage 1 alone: the 352.8 kHz intermediate samples (for comparisons).
    #[doc(hidden)]
    pub fn open_intermediate(path: &Path) -> Result<Self> {
        Self::with_decoder(DsdDecoder::open(path, DsdPacking::NativeU32Be)?, false)
    }

    fn with_decoder(dsd: DsdDecoder, stage2: bool) -> Result<Self> {
        let format = dsd.format();
        let dsd_rate = format.dsd_rate;
        let channels = format.channels as usize;
        let bytes_per_sample = bytes_per_sample(dsd_rate);
        // The DSD reader pads its last word with silence: the file's own length.
        let intermediate_total = format.bytes_per_channel / bytes_per_sample as u64;

        let h = Self::first_stage(dsd_rate);
        let table_bytes = (h.len() / 8) as u32;
        let mut table = vec![0.0f64; table_bytes as usize * 256];
        for b in 0..table_bytes as usize {
            for v in 0..256usize {
                let mut s = 0.0f64;
                for j in 0..8 {
                    // MSB first: the oldest bit meets the first tap
                    s += (if (v >> (7 - j)) & 1 != 0 { 1.0 } else { -1.0 }) * h[b * 8 + j];
                }
                table[b * 256 + v] = s;
            }
        }

        let mid = dsd_rate / (8 * bytes_per_sample);
        let (stage2, out_rate) = if stage2 {
            let design = Stage2Design::for_rate(dsd_rate);
            (Some(Stage2::new(&design, channels)), design.output_rate)
        } else {
            (None, mid)
        };
        let ratio = mid / out_rate;
        let dst = dsd.is_dst();
        let kind = if dsd.is_wavpack() { " WavPack" } else { "" };
        let info = StreamInfo {
            rate: out_rate,
            channels,
            bits: 0,         // a conversion: no source depth to keep
            float: true,     // f64 samples
            lossless: false, // ... and nothing bit-perfect about it
            total_frames: intermediate_total / ratio as u64,
            codec: crate::rate_label(dsd_rate) + if dst { " DST" } else { kind },
            dsd: DsdMode::None,
            dsd_rate, // PCM made from DSD (the signal path says so)
            decoder: if dst { "DST decoder" } else { "DSD reader" },
        };
        let mut d = DsdToPcm {
            dsd,
            info,
            channels,
            bytes_per_sample,
            ratio,
            table_bytes,
            intermediate_total,
            table,
            bytes: vec![Vec::new(); channels],
            buffer_start: 0,
            next_intermediate: 0,
            input_ended: false,
            drained: false,
            words: Vec::new(),
            mid: Vec::new(),
            stage2,
            pending: Vec::new(),
            pending_pos: 0,
            discard: 0,
            position: 0,
        };
        d.restart(0)?;
        Ok(d)
    }

    /// The first stage's length for a DSD rate (a multiple of 16).
    pub fn first_stage_taps(dsd_rate: u32) -> usize {
        let fs = dsd_rate as f64;
        let mid = fs / (8.0 * bytes_per_sample(dsd_rate) as f64); // 352.8 kHz
        let pass = Self::output_rate(dsd_rate) as f64 / 2.0; // the output's Nyquist frequency
        let stop = mid - pass; // what folds onto it after decimation
        // Kaiser's estimate of the length.
        let taps = ((STOPBAND_DB - 7.95) / (14.36 * (stop - pass) / fs)).ceil() as usize + 1;
        taps.div_ceil(16) * 16 // whole bytes, and an even number of them
    }

    /// The rate it converts a DSD rate to: 88.2 kHz for DSD64, 176.4 kHz from
    /// DSD128 (96 / 192 kHz on the 48 kHz family).
    pub fn output_rate(dsd_rate: u32) -> u32 {
        let k = bytes_per_sample(dsd_rate);
        dsd_rate / (8 * k) / if k <= 1 { 4 } else { 2 }
    }

    /// The first stage's taps for a DSD rate (DC gain 1).
    pub fn first_stage(dsd_rate: u32) -> Vec<f64> {
        let fs = dsd_rate as f64;
        let mid = fs / (8.0 * bytes_per_sample(dsd_rate) as f64);
        let taps = Self::first_stage_taps(dsd_rate);
        // The cut-off is in the middle of the transition.
        kaiser_sinc(taps, mid / 2.0 / fs, STOPBAND_DB)
    }

    /// The second stage's band edges.
    pub fn second_stage(dsd_rate: u32) -> Band {
        let k = bytes_per_sample(dsd_rate);
        let nyquist = Self::output_rate(dsd_rate) as f64 / 2.0;
        match k {
            0 | 1 => Band { pass_hz: 30_000.0, stop_hz: nyquist }, // DSD64: the noise rises from ~25 kHz
            2 => Band { pass_hz: 50_000.0, stop_hz: 70_000.0 },    // DSD128
            _ => Band { pass_hz: 70_000.0, stop_hz: nyquist },     // DSD256 and DSD512
        }
    }

    /// Positions the reader so the next sample out is intermediate sample `start`.
    fn restart(&mut self, start: u64) -> Result<()> {
        let half = (self.table_bytes / 2) as i64;
        let window = (start * self.bytes_per_sample as u64) as i64 - half; // first byte the sample reads
        let mut read = 0i64;
        for b in &mut self.bytes {
            b.clear();
        }
        if window < 0 {
            self.buffer_start = window;
            for b in &mut self.bytes {
                b.resize((-window) as usize, SILENCE_BYTE);
            }
        } else {
            read = window & !3; // whole 32-bit words
            self.buffer_start = read;
        }
        self.dsd.seek((read / 4) as u64)?;
        self.next_intermediate = start;
        self.input_ended = false;
        self.drained = false;
        if let Some(s) = &mut self.stage2 {
            s.clear();
        }
        self.pending.clear();
        self.pending_pos = 0;
        Ok(())
    }

    /// Converts the next block.
    fn produce(&mut self) -> Result<()> {
        let ch = self.channels;
        if !self.input_ended {
            self.words.resize(BLOCK_WORDS * ch, 0);
            let got = self.dsd.read_i32(&mut self.words)?;
            for (c, b) in self.bytes.iter_mut().enumerate() {
                b.reserve(got * 4);
                for f in 0..got {
                    b.extend_from_slice(&self.words[f * ch + c].to_ne_bytes()); // the word's bytes are in time order
                }
            }
            if got < BLOCK_WORDS {
                // The end: silence after it, enough for the last windows.
                self.input_ended = true;
                for b in &mut self.bytes {
                    b.resize(b.len() + self.table_bytes as usize + 8, SILENCE_BYTE);
                }
            }
        }

        // Every intermediate sample whose window is in.
        let half = (self.table_bytes / 2) as i64;
        let k = self.bytes_per_sample as u64;
        let end = self.buffer_start + self.bytes[0].len() as i64;
        let mut last = self.next_intermediate;
        while last < self.intermediate_total && (last * k) as i64 - half + self.table_bytes as i64 <= end {
            last += 1;
        }
        let count = (last - self.next_intermediate) as usize;
        self.mid.resize(count * ch, 0.0);
        let table_bytes = self.table_bytes as usize;
        for (c, bytes) in self.bytes.iter().enumerate() {
            for i in 0..count {
                let first = (((self.next_intermediate + i as u64) * k) as i64 - half - self.buffer_start) as usize;
                let p = &bytes[first..first + table_bytes];
                let t = &self.table[..];
                // Four running sums: independent additions the CPU overlaps.
                let (mut s0, mut s1, mut s2, mut s3) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
                let mut b = 0;
                while b + 4 <= table_bytes {
                    let tb = &t[b * 256..b * 256 + 1024];
                    s0 += tb[p[b] as usize];
                    s1 += tb[256 + p[b + 1] as usize];
                    s2 += tb[512 + p[b + 2] as usize];
                    s3 += tb[768 + p[b + 3] as usize];
                    b += 4;
                }
                while b < table_bytes {
                    s0 += t[b * 256 + p[b] as usize];
                    b += 1;
                }
                self.mid[i * ch + c] = (s0 + s1) + (s2 + s3);
            }
        }
        self.next_intermediate = last;
        // Bytes no window reads any more.
        let keep = (self.next_intermediate * k) as i64 - half;
        if keep > self.buffer_start {
            let drop = ((keep - self.buffer_start) as usize).min(self.bytes[0].len());
            for b in &mut self.bytes {
                b.drain(..drop);
            }
            self.buffer_start += drop as i64;
        }

        let at_end = self.next_intermediate >= self.intermediate_total;
        match &mut self.stage2 {
            Some(s) => {
                if count > 0 {
                    s.process(&self.mid, &mut self.pending);
                }
                if at_end {
                    s.drain(&mut self.pending);
                }
            }
            None => self.pending.extend_from_slice(&self.mid),
        }
        if at_end {
            self.drained = true;
        }
        Ok(())
    }

    fn read<T: OutSample>(&mut self, out: &mut [T]) -> Result<usize> {
        let ch = self.channels;
        let total = self.info.total_frames;
        let frames = ((out.len() / ch) as u64).min(total - total.min(self.position)) as usize;
        let mut done = 0usize;
        while done < frames {
            if self.pending_pos >= self.pending.len() {
                self.pending.clear();
                self.pending_pos = 0;
                if self.drained {
                    // The filters gave a frame or two fewer than the length: silence.
                    out[done * ch..frames * ch].fill(T::default());
                    done = frames;
                    break;
                }
                self.produce()?;
                continue;
            }
            let available = (self.pending.len() - self.pending_pos) / ch;
            if self.discard > 0 {
                let skip = self.discard.min(available as u64) as usize;
                self.pending_pos += skip * ch;
                self.discard -= skip as u64;
                continue;
            }
            let n = available.min(frames - done);
            for (o, &v) in out[done * ch..(done + n) * ch].iter_mut().zip(&self.pending[self.pending_pos..]) {
                *o = T::from_f64(v);
            }
            self.pending_pos += n * ch;
            done += n;
        }
        self.position += done as u64;
        Ok(done)
    }
}

impl Decoder for DsdToPcm {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        self.read(out)
    }

    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        self.read(out)
    }

    /// From a little before the target, so the filters hold the music that
    /// leads to it, then the pre-roll's output is dropped.
    fn seek(&mut self, frame: u64) -> Result<u64> {
        let frame = frame.min(self.info.total_frames);
        let target = frame * self.ratio as u64;
        let start = target.saturating_sub(SEEK_PREROLL); // a whole number of output frames before
        self.restart(start)?;
        self.discard = (target - start) / self.ratio as u64;
        self.position = frame;
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stage 2's whole impulse response at the input rate: an impulse at
    /// each of the `ratio` phases, the outputs interleaved back.
    fn stage2_impulse(dsd_rate: u32) -> (Stage2Design, Vec<f64>) {
        let design = Stage2Design::for_rate(dsd_rate);
        let ratio = (design.input_rate / design.output_rate) as usize;
        let n = 4 * design.taps + 64;
        let centre = n / 2;
        let mut h = vec![0.0; n];
        for phase in 0..ratio {
            let mut s = Stage2::new(&design, 1);
            let mut x = vec![0.0; n];
            x[centre + phase] = 1.0;
            let mut y = Vec::new();
            s.process(&x, &mut y);
            s.drain(&mut y);
            // y[m] = sum h[k] x[m*ratio - k]: tap (m*ratio - centre - phase).
            for (m, v) in y.iter().enumerate() {
                let k = (m * ratio) as isize - (centre + phase) as isize + centre as isize;
                if (0..n as isize).contains(&k) {
                    h[k as usize] = *v;
                }
            }
        }
        (design, h)
    }

    fn response_db(h: &[f64], f: f64, fs: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (k, v) in h.iter().enumerate() {
            let a = -2.0 * PI * f / fs * k as f64;
            re += v * a.cos();
            im += v * a.sin();
        }
        20.0 * (re * re + im * im).sqrt().max(1e-30).log10()
    }

    /// Flat to the pass edge and closed from the stop edge.
    #[test]
    fn stage2_bands() {
        for rate in [2_822_400u32, 5_644_800, 11_289_600, 22_579_200] {
            let (d, h) = stage2_impulse(rate);
            let fs = d.input_rate as f64;
            let dc: f64 = h.iter().sum::<f64>();
            // Linear phase: symmetric about the centre sample.
            let c = h.len() / 2;
            let asym = (1..d.taps / 2).map(|k| (h[c + k] - h[c - k]).abs()).fold(0.0, f64::max);
            let mut pass_dev = 0.0f64;
            let mut f = 0.0;
            while f <= d.band.pass_hz {
                pass_dev = pass_dev.max(response_db(&h, f, fs).abs());
                f += 250.0;
            }
            let mut stop = f64::MIN;
            let mut f = d.band.stop_hz;
            while f <= fs / 2.0 {
                stop = stop.max(response_db(&h, f, fs));
                f += 125.0;
            }
            eprintln!(
                "DSD{}: {} taps, DC {:.12}, pass ±{:.2e} dB to {} Hz, stop {:.1} dB from {} Hz, asym {:.1e}",
                rate / 44100,
                d.taps,
                dc,
                pass_dev,
                d.band.pass_hz,
                stop,
                d.band.stop_hz,
                asym
            );
            assert!((dc - 1.0).abs() < 1e-9);
            assert!(pass_dev < 1e-7, "pass band");
            assert!(stop < -188.0, "stop band");
            assert!(asym < 1e-12, "linear phase");
        }
    }

    #[test]
    fn every_dsd_rate_lands_on_its_family() {
        // DSD64 … DSD1024 on both families: the intermediate rate is 352.8
        // or 384 kHz exactly, and the output an integer division of it.
        for (multiple, out44, out48) in
            [(64u32, 88_200u32, 96_000u32), (128, 176_400, 192_000), (256, 176_400, 192_000), (512, 176_400, 192_000)]
                .into_iter()
                .chain([(1024, 176_400, 192_000)])
        {
            for (dsd_rate, mid, out) in [(44_100 * multiple, 352_800, out44), (48_000 * multiple, 384_000, out48)] {
                let k = bytes_per_sample(dsd_rate);
                assert!(k.is_power_of_two(), "DSD{multiple} at {dsd_rate}: {k} bytes per sample");
                assert_eq!(dsd_rate / (8 * k), mid, "DSD{multiple} at {dsd_rate}");
                assert_eq!(dsd_rate % (8 * k), 0, "DSD{multiple} at {dsd_rate}");
                assert_eq!(DsdToPcm::output_rate(dsd_rate), out, "DSD{multiple} at {dsd_rate}");
                let design = Stage2Design::for_rate(dsd_rate);
                assert_eq!((design.input_rate, design.output_rate), (mid, out));
                assert_eq!(mid % out, 0);
            }
        }
    }

    #[test]
    fn rates_and_lengths() {
        assert_eq!(DsdToPcm::output_rate(2_822_400), 88_200);
        assert_eq!(DsdToPcm::output_rate(5_644_800), 176_400);
        assert_eq!(DsdToPcm::output_rate(11_289_600), 176_400);
        assert_eq!(DsdToPcm::output_rate(22_579_200), 176_400);
        assert_eq!(DsdToPcm::output_rate(3_072_000), 96_000);
        assert_eq!(DsdToPcm::first_stage_taps(2_822_400), 128);
        for rate in [2_822_400, 5_644_800, 11_289_600, 22_579_200] {
            let h = DsdToPcm::first_stage(rate);
            assert_eq!(h.len() % 16, 0);
            let dc: f64 = h.iter().sum();
            assert!((dc - 1.0).abs() < 1e-12);
            // Symmetric (linear phase).
            for i in 0..h.len() / 2 {
                assert!((h[i] - h[h.len() - 1 - i]).abs() < 1e-18);
            }
        }
    }
}
