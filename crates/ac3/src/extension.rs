//! Spectral extension: the highest frequencies are made out of lower ones and
//! noise (E-AC-3, clause E.2.6).

use crate::bits::Bits;
use crate::coupling::join;
use crate::frame::Frame;
use crate::mantissa::halves;
use crate::noise::Noise;
use crate::tables::EXTENSION_JOINS;
use crate::{Error, SLOTS};

const BANDS: usize = 17;

fn bin(band: usize) -> usize {
    25 + 12 * band
}

#[derive(Clone)]
pub struct Extension {
    pub on: bool,
    pub channels: [bool; SLOTS],
    /// The code of where it starts.
    pub begins: usize,
    /// Copies start from here, and end where the extension begins.
    source: usize,
    start: usize,
    joins: [bool; BANDS],
    ends: [usize; BANDS],
    bands: usize,
    /// How much of what is copied and how much noise there is in each band.
    copied: [[f64; BANDS]; SLOTS],
    noise: [[f64; BANDS]; SLOTS],
    /// Channels whose levels have to come before they are used.
    pending: [bool; SLOTS],
}

impl Extension {
    pub fn new() -> Extension {
        Extension {
            on: false,
            channels: [false; SLOTS],
            begins: 0,
            source: 0,
            start: 0,
            joins: [false; BANDS],
            ends: [0; BANDS],
            bands: 0,
            copied: [[0.0; BANDS]; SLOTS],
            noise: [[0.0; BANDS]; SLOTS],
            pending: [true; SLOTS],
        }
    }

    pub fn start_frame(&mut self) {
        self.joins = EXTENSION_JOINS.map(|join| join != 0);
        self.stop();
    }

    fn stop(&mut self) {
        self.on = false;
        self.channels.fill(false);
        self.pending.fill(true);
    }

    /// Where it starts, for the rest of the block: the bin and the code.
    pub fn place(&self) -> Option<(usize, usize)> {
        self.on.then_some((self.start, self.begins))
    }

    /// Reads which bands are made, and in which channels.
    pub fn read(&mut self, frame: &Frame, bits: &mut Bits) -> Result<(), Error> {
        if !bits.bit() {
            self.stop();
            return Ok(());
        }
        self.on = true;
        for channel in 1..=frame.full {
            self.channels[channel] = frame.mode == 1 || bits.bit();
        }
        self.source = bin(bits.get(2) as usize);
        self.begins = bits.get(3) as usize;
        let begin = if self.begins < 6 { self.begins + 2 } else { self.begins * 2 - 3 };
        let end = match bits.get(3) as usize {
            code @ ..3 => code + 5,
            code => code * 2 + 3,
        };
        self.start = bin(begin);
        if begin >= end || self.source >= self.start {
            return Err(Error::Invalid("extension that ends before it starts"));
        }
        if bits.bit() {
            self.joins[begin + 1..end].iter_mut().for_each(|join| *join = bits.bit());
        }
        self.bands = join(&mut self.ends, &self.joins, begin, end, bin);
        Ok(())
    }

    /// Reads the levels of the channels.
    pub fn levels(&mut self, frame: &Frame, bits: &mut Bits) {
        let last = self.ends[self.bands - 1] as f64;
        for channel in 1..=frame.full {
            if !self.channels[channel] {
                self.pending[channel] = true;
                continue;
            }
            if !(std::mem::replace(&mut self.pending[channel], false) || bits.bit()) {
                continue;
            }
            let blend = f64::from(bits.get(5)) / 32.0;
            let all = bits.get(2) * 3;
            let mut start = self.start;
            for (band, end) in self.ends[..self.bands].iter().enumerate() {
                let exponent = bits.get(4);
                let mantissa = f64::from(bits.get(2));
                let value = if exponent == 15 { mantissa / 4.0 } else { (mantissa + 4.0) / 8.0 };
                let level = value * halves(exponent + all) * 32.0;
                let middle = (start + end) as f64 / 2.0;
                let noise = (middle / last - blend).clamp(0.0, 1.0);
                self.copied[channel][band] = level * (1.0 - noise).sqrt();
                self.noise[channel][band] = level * noise.sqrt();
                start = *end;
            }
        }
    }

    /// Makes the bands of a channel. `notch`: how deep to cut where copies
    /// meet.
    pub fn apply(&self, channel: usize, notch: Option<u8>, noise: &mut Noise, x: &mut [f64; 256]) {
        let mut power = [0.0; BANDS];
        let mut seams = [false; BANDS];
        let mut from = self.source;
        let mut start = self.start;
        for (band, end) in self.ends[..self.bands].iter().enumerate() {
            seams[band] = band == 0;
            if from + (end - start) > self.start {
                from = self.source;
                seams[band] = true;
            }
            let mut sum = 0.0;
            for to in start..*end {
                if from == self.start {
                    from = self.source;
                }
                x[to] = x[from];
                sum += x[to] * x[to];
                from += 1;
            }
            power[band] = (sum / (end - start) as f64).sqrt();
            start = *end;
        }
        if let Some(code) = notch {
            let depth = |n: f64| (-n * f64::from(code + 1) / 15.0).exp2();
            let cuts = [depth(1.0), depth(2.0), depth(3.0), depth(2.0), depth(1.0)];
            let starts = std::iter::once(self.start).chain(self.ends);
            for (start, _) in starts.zip(seams).filter(|(_, seam)| *seam) {
                x[start - 2..start + 3].iter_mut().zip(cuts).for_each(|(x, cut)| *x *= cut);
            }
        }
        let mut start = self.start;
        for (band, end) in self.ends[..self.bands].iter().enumerate() {
            let copied = self.copied[channel][band];
            // Even noise from -1 to 1 has a power of 1/3.
            let level = self.noise[channel][band] * power[band] * 3f64.sqrt();
            x[start..*end].iter_mut().for_each(|x| *x = *x * copied + noise.next() * level);
            start = *end;
        }
    }
}
