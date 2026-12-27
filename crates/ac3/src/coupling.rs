//! Coupling: above some frequency several channels share the coefficients of
//! one, each with its own level in each band. The enhanced kind (E-AC-3
//! only) goes lower and says the levels in fewer bits.

use crate::bits::Bits;
use crate::frame::Frame;
use crate::mantissa::halves;
use crate::tables::COUPLING_JOINS;
use crate::{Error, SLOTS};

/// Where the enhanced kind's sub-bands start.
const ENHANCED_STARTS: [u8; 23] =
    [13, 19, 25, 31, 37, 49, 61, 73, 85, 97, 109, 121, 133, 145, 157, 169, 181, 193, 205, 217, 229, 241, 253];
/// Which of them join the one before unless the stream says otherwise.
const ENHANCED_JOINS: [bool; 22] = {
    let mut joins = [false; 22];
    let mut i = 0;
    let joined = [9, 11, 13, 15, 16, 17, 19, 20, 21];
    while i < joined.len() {
        joins[joined[i]] = true;
        i += 1;
    }
    joins
};
const BANDS: usize = 22;

#[derive(Clone)]
pub struct Coupling {
    pub on: bool,
    pub enhanced: bool,
    /// Which channels are in it.
    pub channels: [bool; SLOTS],
    /// The code of where it starts, by which the rematrixed bands are counted.
    pub begins: u32,
    phases: bool,
    joins: [bool; 18],
    enhanced_joins: [bool; 22],
    /// Where it starts, and where each band ends.
    start: usize,
    ends: [usize; BANDS],
    bands: usize,
    levels: [[f64; BANDS]; SLOTS],
    /// Bands of the second channel with the sign changed.
    flips: [bool; BANDS],
    /// Channels whose levels have to come before they are used.
    pending: [bool; SLOTS],
}

impl Coupling {
    pub fn new() -> Coupling {
        Coupling {
            on: false,
            enhanced: false,
            channels: [false; SLOTS],
            begins: 0,
            phases: false,
            joins: [false; 18],
            enhanced_joins: ENHANCED_JOINS,
            start: 0,
            ends: [0; BANDS],
            bands: 0,
            levels: [[0.0; BANDS]; SLOTS],
            flips: [false; BANDS],
            pending: [true; SLOTS],
        }
    }

    pub fn start_frame(&mut self) {
        self.on = false;
        self.joins = COUPLING_JOINS.map(|join| join != 0);
        self.enhanced_joins = ENHANCED_JOINS;
        self.pending.fill(true);
        self.channels.fill(false);
        // Bands that are used without having been told how loud are silent,
        // and not as in some syncframe before.
        self.levels.iter_mut().for_each(|levels| levels.fill(0.0));
        self.flips.fill(false);
    }

    pub fn stop(&mut self) {
        self.on = false;
        self.enhanced = false;
        self.phases = false;
        self.channels.fill(false);
        self.pending.fill(true);
    }

    /// Reads which channels share which bands, where the coupling channel is
    /// known to be in use. `extension`: the bin and the code where spectral
    /// extension starts, which is where this ends. Gives the bins of the
    /// coupling channel.
    pub fn read(
        &mut self,
        frame: &Frame,
        extension: Option<(usize, usize)>,
        bits: &mut Bits,
    ) -> Result<(usize, usize), Error> {
        if frame.mode < 2 {
            return Err(Error::Invalid("coupling without channels to couple"));
        }
        self.on = true;
        self.enhanced = frame.enhanced && bits.bit();
        let both = frame.enhanced && frame.mode == 2;
        for channel in 1..=frame.full {
            self.channels[channel] = both || bits.bit();
        }
        if self.enhanced { self.read_enhanced(extension, bits) } else { self.read_plain(frame, extension, bits) }
    }

    fn read_plain(
        &mut self,
        frame: &Frame,
        extension: Option<(usize, usize)>,
        bits: &mut Bits,
    ) -> Result<(usize, usize), Error> {
        self.phases = frame.mode == 2 && bits.bit();
        self.begins = bits.get(4);
        let begin = self.begins as usize;
        let end = match extension {
            Some((bin, _)) => (bin - 37) / 12,
            None => bits.get(4) as usize + 3,
        };
        if begin >= end {
            return Err(Error::Invalid("coupling that ends before it starts"));
        }
        if !frame.enhanced || bits.bit() {
            self.joins[begin + 1..end].iter_mut().for_each(|join| *join = bits.bit());
        }
        let bin = |band: usize| 37 + 12 * band;
        self.bands = join(&mut self.ends, &self.joins, begin, end, bin);
        self.start = bin(begin);
        Ok((bin(begin), bin(end)))
    }

    fn read_enhanced(&mut self, extension: Option<(usize, usize)>, bits: &mut Bits) -> Result<(usize, usize), Error> {
        self.phases = false;
        self.begins = bits.get(4);
        let begin = match self.begins as usize {
            code @ ..3 => code * 2,
            code @ ..13 => code + 2,
            code => code * 2 - 10,
        };
        let end = match extension {
            Some((_, code @ ..6)) => code + 5,
            Some((_, code)) => code * 2,
            None => bits.get(4) as usize + 7,
        };
        if begin >= end {
            return Err(Error::Invalid("coupling that ends before it starts"));
        }
        if bits.bit() {
            let from = (begin + 1).max(9);
            self.enhanced_joins[from.min(end)..end].iter_mut().for_each(|join| *join = bits.bit());
        }
        let bin = |band: usize| usize::from(ENHANCED_STARTS[band]);
        self.bands = join(&mut self.ends, &self.enhanced_joins, begin, end, bin);
        self.start = bin(begin);
        Ok((bin(begin), bin(end)))
    }

    /// Reads the levels of the channels.
    pub fn levels(&mut self, frame: &Frame, bits: &mut Bits) -> Result<(), Error> {
        if self.enhanced {
            self.levels_enhanced(frame, bits);
            return Ok(());
        }
        let mut any = false;
        for channel in 1..=frame.full {
            if !self.channels[channel] {
                self.pending[channel] = true;
                continue;
            }
            if !(frame.enhanced && self.pending[channel] || bits.bit()) {
                if self.pending[channel] {
                    return Err(Error::Invalid("coupling without levels"));
                }
                continue;
            }
            self.pending[channel] = false;
            any = true;
            let all = bits.get(2) * 3;
            for level in &mut self.levels[channel][..self.bands] {
                let exponent = bits.get(4);
                let mantissa = f64::from(bits.get(4));
                let value = if exponent == 15 { mantissa / 16.0 } else { (mantissa + 16.0) / 32.0 };
                *level = value * halves(exponent + all) * 8.0;
            }
        }
        if frame.mode == 2 && any {
            self.flips[..self.bands].iter_mut().for_each(|flip| *flip = self.phases && bits.bit());
        }
        Ok(())
    }

    /// The fields that the standard has as reserved are where its first
    /// editions had a phase and how random it is.
    fn levels_enhanced(&mut self, frame: &Frame, bits: &mut Bits) {
        self.flips.fill(false);
        bits.skip(1);
        let mut first = true;
        for channel in 1..=frame.full {
            if !self.channels[channel] {
                self.pending[channel] = true;
                continue;
            }
            let pending = std::mem::replace(&mut self.pending[channel], false);
            let new = pending || bits.bit();
            let reserved = !first && (pending || bits.bit());
            if new {
                for level in &mut self.levels[channel][..self.bands] {
                    *level = match bits.get(5) {
                        0 => 1.0,
                        31 => 0.0,
                        // 1.5 dB each, more or less.
                        n => [27.0, 23.0, 19.0, 16.0][(n - 1) as usize % 4] / 32.0 * halves((n - 1) / 4),
                    };
                }
            }
            if reserved {
                bits.seek(bits.pos() + 9 * (self.bands - 1));
            }
            bits.skip(u32::from(!first));
            first = false;
        }
    }

    /// The bands: where each one starts and ends, and its level in `channel`.
    pub fn bands(&self, channel: usize) -> impl Iterator<Item = (std::ops::Range<usize>, f64)> {
        let starts = std::iter::once(self.start).chain(self.ends);
        let ends = self.ends[..self.bands].iter().zip(&self.flips);
        starts.zip(ends).zip(&self.levels[channel]).map(move |((start, (end, flip)), level)| {
            (start..*end, if *flip && channel == 2 { -level } else { *level })
        })
    }
}

/// Joins sub-bands into bands, and says how many there are.
pub fn join(ends: &mut [usize], joins: &[bool], begin: usize, end: usize, bin: impl Fn(usize) -> usize) -> usize {
    let mut count = 0;
    for band in begin..end {
        if band == begin || !joins[band] {
            count += 1;
        }
        ends[count - 1] = bin(band + 1);
    }
    count
}
