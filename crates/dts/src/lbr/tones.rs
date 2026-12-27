//! The tones: sinusoids of five lengths, written right into the spectrum.

use std::f64::consts::PI;

use super::read::Reader;
use super::{DAMAGED, MOST, Setup};
use crate::Error;
use crate::tables::LBR_BOOKS;
use crate::tables::lbr::{AMPLITUDE, FIRST_AMP, FREQ_TO_SUBBAND, PHASE_SHIFT, TONE_SHAPE, TONE_SPREAD};

/// Amplitudes from this one on do not exist.
const LOUDEST: u32 = 56;

#[derive(Clone, Copy, Default)]
struct Tone {
    /// The line of the spectrum it is closest to, and how far it is from it.
    line: u8,
    off: u8,
    /// What its phase turns in each step, over 256.
    turn: u8,
    amplitude: [u8; MOST],
    phase: [u8; MOST],
}

pub struct Tones {
    scales: [u32; 6],
    /// The last ones, over the oldest when they do not fit.
    tones: [Tone; 512],
    /// Where the next one goes.
    next: usize,
    /// Those that begin in each of the last 32 parts, by length.
    bounds: [[(u16, u16); 32]; 5],
    cosine: [f64; 256],
}

impl Tones {
    pub fn new() -> Tones {
        Tones {
            scales: [0; 6],
            tones: [Tone::default(); 512],
            next: 0,
            bounds: [[(0, 0); 32]; 5],
            cosine: std::array::from_fn(|i| (i as f64 * PI / 128.0).cos()),
        }
    }

    pub fn reset(&mut self) {
        self.next = 0;
        self.bounds = [[(0, 0); 32]; 5];
    }

    /// A new frame, without tones yet.
    pub fn start(&mut self, frame: u32) {
        self.scales = [0; 6];
        for (group, bounds) in self.bounds.iter_mut().enumerate() {
            for part in 0..1 << group {
                bounds[((frame as usize) << group) + part & 31] = (self.next as u16, self.next as u16);
            }
        }
    }

    pub fn read_scales(&mut self, bits: &mut Reader) -> Result<(), Error> {
        if bits.left() < 36 {
            return Err(DAMAGED);
        }
        self.scales.iter_mut().for_each(|scale| *scale = bits.get(6));
        Ok(())
    }

    /// The tones of a length: `group` 0 is the longest.
    pub fn read(&mut self, bits: &mut Reader, setup: &Setup, frame: u32, group: usize) -> Result<(), Error> {
        let books = &*LBR_BOOKS;
        let fine = 5 - group as u32;
        let wide = setup.all.next_power_of_two().ilog2();
        let mut part = 0;
        while part < 1 << group {
            let index = ((frame as usize) << group) + part & 31;
            self.bounds[group][index].0 = self.next as u16;
            let mut frequency = 1;
            let last = loop {
                if bits.left() < 1 {
                    return Err(DAMAGED);
                }
                let code = bits.code(&books.tone_group[group]) as usize;
                let ahead = bits.get(code as u32 / 4 % 32) + u32::from(*FIRST_AMP.get(code).ok_or(DAMAGED)?);
                if ahead <= 1 {
                    break ahead;
                }
                frequency += ahead - 2;
                if frequency >> fine > setup.subbands as u32 * 4 - 6 {
                    return Err(DAMAGED);
                }
                self.read_tone(bits, setup, group, frequency, wide);
                frequency += 1;
            };
            self.bounds[group][index].1 = self.next as u16;
            // An end may be of eight parts at once.
            part += if last == 1 { 8 } else { 1 };
        }
        Ok(())
    }

    fn read_tone(&mut self, bits: &mut Reader, setup: &Setup, group: usize, frequency: u32, wide: u32) {
        let books = &*LBR_BOOKS;
        let fine = 5 - group as u32;
        // The channel where it is loudest, and the others from it.
        let main = bits.get(wide) as usize;
        let mut amplitude = [0u32; 32];
        let mut phase = [0u32; 32];
        let scale = self.scales[usize::from(FREQ_TO_SUBBAND[(frequency >> (fine + 2)) as usize])];
        let loud = (bits.code(&books.tone_scale) + scale + setup.coded_range).wrapping_sub(2);
        amplitude[main] = if loud < LOUDEST { loud } else { 0 };
        phase[main] = bits.get(3);
        for ch in (0..setup.all).filter(|&ch| ch != main) {
            if bits.bit() {
                amplitude[ch] = amplitude[main].wrapping_sub(bits.code(&books.damp));
                phase[ch] = phase[main].wrapping_sub(bits.code(&books.phase));
            }
        }
        if amplitude[main] == 0 {
            return;
        }
        let line = frequency >> fine;
        let off = (frequency & (1 << fine) - 1) << group;
        let turn = 256 - (line & 1) * 128 - off * 4;
        let shift = i32::from(PHASE_SHIFT[((line & 3) * 2 + (frequency & 1)) as usize]);
        let turn = turn as u8;
        let shift = shift - ((i32::from(turn) << fine) - i32::from(turn));
        self.tones[self.next] = Tone {
            line: line as u8,
            off: off as u8,
            turn,
            amplitude: std::array::from_fn(|ch| if amplitude[ch] < LOUDEST { amplitude[ch] as u8 } else { 0 }),
            phase: std::array::from_fn(|ch| (128 - phase[ch] as i32 * 32 + shift) as u8),
        };
        self.next = (self.next + 1) % self.tones.len();
    }

    /// Adds to the spectrum the tones of step `at` of the 32 of a frame.
    pub fn render(&mut self, ch: usize, frame: u32, at: usize, spectrum: &mut [f64; 128]) {
        // They come 22 steps late.
        let at = at as i32 - 22;
        for group in 0..5 {
            let part = ((frame as i32) << group) + (at >> (5 - group));
            let step = (at << group & 31) + (1 << group) - 1;
            // The ones that fade out, and the ones that come in.
            if step <= 30 {
                self.render_part(ch, group, part - 1, 30 - step, spectrum);
            }
            self.render_part(ch, group, part, step, spectrum);
        }
    }

    fn render_part(&mut self, ch: usize, group: usize, part: i32, step: i32, spectrum: &mut [f64; 128]) {
        let (start, end) = self.bounds[group][(part & 31) as usize];
        let count = self.tones.len();
        let (start, end) = (usize::from(start), usize::from(end));
        let shape = TONE_SHAPE[step as usize];
        for i in 0..(end + count - start) % count {
            let tone = &mut self.tones[(start + i) % count];
            let phase = tone.phase[ch];
            tone.phase[ch] = phase.wrapping_add(tone.turn);
            if tone.amplitude[ch] == 0 {
                continue;
            }
            let loud = shape * AMPLITUDE[usize::from(tone.amplitude[ch])];
            let c = loud * self.cosine[usize::from(phase)];
            let s = loud * self.cosine[usize::from(phase.wrapping_add(64))];
            let line = usize::from(tone.line);
            for (k, by) in TONE_SPREAD[usize::from(tone.off)].iter().enumerate() {
                let value = by * [-s, c, s, -c][k % 4];
                // What falls below the first line comes back from it.
                match (line + k).checked_sub(5) {
                    Some(to) => spectrum[to] += value,
                    None if line > 0 => spectrum[4 - line - k] += value,
                    None => {}
                }
            }
        }
    }
}
