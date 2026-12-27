//! The sound of the frames: noise, pulses and what was heard one pitch
//! before, through the filter that gives the shape of the voice.

use super::frame::{Block, FRAME, Frame, Pitch, Pitches, Source, Superframe};
use super::lines::{Coding, LINES, Lines};
use super::polish::Polish;
use super::tables::*;

/// Samples of a superframe.
pub const LONG: usize = 3 * FRAME;

/// How much each of the last gains says about the next one.
const EXPECTED: [f64; 6] = [0.8169, -0.06545, 0.1726, 0.0185, -0.0359, 0.0458];

pub struct Synthesis {
    coding: Coding,
    /// How far back the pitch reaches.
    back: usize,
    /// What goes in the filter, after `back` samples of before.
    source: Vec<f64>,
    /// What comes out, after [`LINES`] samples of before.
    voice: Vec<f64>,
    lines: Lines,
    /// The last gains, how far from the expected they were, for each eighth of
    /// a frame.
    gains: [f64; 6],
    polish: Option<Polish>,
    /// Frames so far, for the noise to be the one that FFmpeg makes.
    pub counted: Option<usize>,
}

impl Synthesis {
    pub fn new(coding: Coding, pitches: &Pitches, polish: Option<Polish>) -> Synthesis {
        let back = pitches.most as usize + 8;
        Synthesis {
            coding,
            back,
            source: vec![0.0; back + LONG],
            voice: vec![0.0; LINES + LONG],
            lines: coding.flat(),
            gains: [0.0; 6],
            polish,
            counted: None,
        }
    }

    pub fn reset(&mut self) {
        self.source.fill(0.0);
        self.voice.fill(0.0);
        self.lines = self.coding.flat();
        self.gains = [0.0; 6];
        if let Some(polish) = &mut self.polish {
            polish.reset();
        }
    }

    /// `noise` says which noise goes where the bits do not.
    pub fn add(&mut self, superframe: &Superframe, noise: u64, out: &mut Vec<f64>) {
        let start = out.len();
        for (n, frame) in superframe.frames.iter().enumerate() {
            let lines = &superframe.lines[n];
            self.frame(n, frame, lines, noise);
            let voice = &self.voice[LINES + n * FRAME - LINES..][..LINES + FRAME];
            match &mut self.polish {
                Some(polish) => {
                    for (half, part) in [0.5, 1.0].into_iter().enumerate() {
                        let filter = self.coding.filter(&self.lines, lines, part);
                        polish.add(&voice[half * FRAME / 2..][..LINES + FRAME / 2], &filter, frame, out);
                    }
                }
                None => out.extend_from_slice(&voice[LINES..]),
            }
            self.lines = *lines;
        }
        self.source.copy_within(LONG.., 0);
        self.voice.copy_within(LONG.., 0);
        out.truncate(start + superframe.samples);
    }

    fn frame(&mut self, n: usize, frame: &Frame, lines: &Lines, noise: u64) {
        let blocks = frame.blocks();
        let size = FRAME / blocks.len();
        for (i, block) in blocks.iter().enumerate() {
            let at = n * FRAME + i * size;
            match frame.kind.source {
                Source::Silence => {
                    let first = match &self.counted {
                        Some(count) => like_ffmpeg(*count, size),
                        // Any place in the table will do.
                        None => (noise.rotate_left(21 * n as u32) >> 32) as usize % (NOISE.len() - size + 1),
                    };
                    self.noise(at, &NOISE[first..first + size], SILENCE_GAINS[usize::from(frame.gain)]);
                }
                Source::Noise => {
                    let first = usize::from(block.noise);
                    self.noise(at, &NOISE[first..first + size], NOISE_GAINS[usize::from(block.gain)]);
                }
                Source::Window | Source::Pulses(_) => self.pitched(at, i * size, size, frame, block),
            }
            let part = (i as f64 + 0.5) / blocks.len() as f64;
            let filter = self.coding.filter(&self.lines, lines, part);
            let source = &self.source[self.back + at..][..size];
            shape(source, &filter[..self.coding.count], &mut self.voice[at..][..LINES + size]);
        }
        if let Some(count) = &mut self.counted {
            *count = (*count + 1) % 0xFFFF;
        }
    }

    fn noise(&mut self, at: usize, noise: &[f64], gain: f64) {
        self.gains = [0.0; 6];
        for (source, noise) in self.source[self.back + at..].iter_mut().zip(noise) {
            *source = noise * gain;
        }
    }

    /// A block that starts at `within` in its frame.
    fn pitched(&mut self, at: usize, within: usize, size: usize, frame: &Frame, block: &Block) {
        let gain = PULSE_GAINS[usize::from(block.gain)];
        let expected: f64 = self.gains.iter().zip(EXPECTED).map(|(gain, part)| gain * part).sum();
        let loudness = (expected - 5.2409161640 + gain).exp();
        let eighths = 8 >> frame.kind.parts;
        self.gains.copy_within(..6 - eighths, eighths);
        self.gains[..eighths].fill(gain.clamp(0.05f64.ln(), 5f64.ln()));

        let at = self.back + at;
        if frame.kind.pitch == Pitch::Sliding {
            let mut n = 0;
            while n < size {
                let place = frame.start + frame.step * (within + n) as i32;
                let pitch = (place + 0x6FFF) >> 16;
                let eighth = ((pitch << 16) - place) * 8 + 0x58000;
                // Samples until the next eighth.
                let count = match frame.step {
                    0 => size - n,
                    step => {
                        let next = if step > 0 { eighth & !0xFFFF } else { (eighth + 0x10000) & !0xFFFF };
                        (((eighth - next) / step / 8).max(1) as usize).min(size - n)
                    }
                };
                self.repeat(at + n, count, pitch as usize, &EIGHTHS, 17, (eighth >> 16) as usize, 9);
                n += count;
            }
        } else {
            let (pitch, quarter) = ((block.pitch >> 2) as usize, (block.pitch & 3) as usize);
            if quarter == 0 {
                for n in at..at + size {
                    self.source[n] = self.source[n - pitch];
                }
            } else {
                self.repeat(at, size, pitch, &QUARTERS, 4, quarter, 8);
            }
        }
        let source = &mut self.source[at..at + size];
        let before = PITCH_GAINS[usize::from(block.gain)];
        source.iter_mut().for_each(|source| *source *= before);
        for pulse in &block.pulses[..block.count] {
            let height = if pulse.negative { -loudness } else { loudness };
            let step = if pulse.repeats { (block.pitch >> 2) as usize } else { size };
            for source in source.iter_mut().skip(usize::from(pulse.at)).step_by(step) {
                *source += height;
            }
        }
    }

    /// The samples of a pitch before, read `part` of `parts` after them through
    /// a window that takes `reach` samples of each side.
    #[expect(clippy::too_many_arguments)]
    fn repeat(
        &mut self,
        at: usize,
        count: usize,
        pitch: usize,
        window: &[f64],
        parts: usize,
        part: usize,
        reach: usize,
    ) {
        for n in at..at + count {
            let from = n - pitch;
            self.source[n] = (0..reach)
                .map(|i| {
                    self.source[from + i] * window[i * parts + part]
                        + self.source[from - i - 1] * window[(i + 1) * parts - part]
                })
                .sum();
        }
    }
}

/// Goes through the filter of the voice. `out` has [`LINES`] samples of before.
pub fn shape(source: &[f64], filter: &[f64], out: &mut [f64]) {
    for (n, source) in source.iter().enumerate() {
        let before = &out[n + LINES - filter.len()..n + LINES];
        let sum: f64 = before.iter().rev().zip(filter).map(|(out, part)| out * part).sum();
        out[n + LINES] = source - sum;
    }
}

/// Where FFmpeg takes the noise of a silent frame from.
fn like_ffmpeg(count: usize, size: usize) -> usize {
    let y = count % 9 * 5 + 6;
    (49995 * count / y) as u16 as usize % (NOISE.len() - size)
}
