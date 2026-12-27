//! How many bits each coefficient has. It is not in the stream: the decoder
//! works it out as the encoder did, from the exponents and a model of what
//! the ear does not notice (ETSI TS 102 366, clause 6.2). It is defined in
//! integers, 128 of them for each 6 dB. Ported from FFmpeg's `ac3.c` and
//! `ac3dsp.c` (LGPL-2.1+).

use crate::Error;
use crate::bits::Bits;
use crate::tables::{
    BAND_OF, BAND_START, BAP, DB_PER_BIT, FAST_DECAY, FLOOR, HEARING, HEBAP, LOG_ADD, SLOW_DECAY, SLOW_GAIN,
};

const BANDS: usize = 50;

/// What the model needs to know, the same for all channels.
#[derive(Clone, Copy, Default)]
pub struct Model {
    slow_decay: i32,
    fast_decay: i32,
    slow_gain: i32,
    db_per_bit: i32,
    floor: i32,
    halved: u32,
    code: usize,
}

impl Model {
    pub fn new(codes: [u32; 5], halved: u32, code: usize) -> Model {
        let [slow_decay, fast_decay, slow_gain, db_per_bit, floor] = codes.map(|c| c as usize);
        Model {
            slow_decay: i32::from(SLOW_DECAY[slow_decay]) >> halved,
            fast_decay: i32::from(FAST_DECAY[fast_decay]) >> halved,
            slow_gain: i32::from(SLOW_GAIN[slow_gain]),
            db_per_bit: i32::from(DB_PER_BIT[db_per_bit]),
            floor: i32::from(FLOOR[floor]),
            halved,
            code,
        }
    }

    pub fn read(bits: &mut Bits, halved: u32, code: usize) -> Model {
        let codes = [bits.get(2), bits.get(2), bits.get(2), bits.get(2), bits.get(3)];
        Model::new(codes, halved, code)
    }

    /// The one for syncframes that do not say it.
    pub fn usual(halved: u32, code: usize) -> Model {
        Model::new([2, 1, 1, 2, 7], halved, code)
    }
}

/// Corrections to the model for one channel.
#[derive(Clone, Copy, Default)]
pub struct Deltas {
    /// How many bands to skip, how many to change and by how much.
    segments: [(u8, u8, i16); 8],
    count: usize,
    /// A block can do without them and a later one take them up again.
    pub on: bool,
}

impl Deltas {
    pub fn read(&mut self, bits: &mut Bits) {
        self.on = true;
        self.count = bits.get(3) as usize + 1;
        for segment in &mut self.segments[..self.count] {
            let (offset, len, code) = (bits.get(5), bits.get(4), bits.get(3) as i16);
            // Never zero: from -4 to 4.
            let steps = if code < 4 { code - 4 } else { code - 3 };
            *segment = (offset as u8, len as u8, steps * 128);
        }
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.on = false;
    }

    /// The bands to change and by how much, in a channel that starts in the
    /// band `first`. The standard counts them from the lowest one of all,
    /// FFmpeg from the first of the channel. It only matters for the coupling
    /// channel, whose corrections tell which of the two was meant: from the
    /// lowest one, none can be for a band that the channel does not have.
    fn bands(&self, first: usize) -> impl Iterator<Item = (std::ops::Range<usize>, i32)> {
        let segments = &self.segments[..if self.on { self.count } else { 0 }];
        let mut band = 0;
        for (skip, len, _) in segments {
            band += usize::from(*skip);
            if *len > 0 {
                break;
            }
        }
        let mut band = if band < first { first } else { 0 };
        segments.iter().map(move |(skip, len, delta)| {
            let start = band + usize::from(*skip);
            band = start + usize::from(*len);
            (start..band, i32::from(*delta))
        })
    }
}

/// Where the hiding by lower frequencies starts from, in a channel that does
/// not have them.
#[derive(Clone, Copy, Default)]
pub struct Leaks {
    pub fast: i32,
    pub slow: i32,
}

/// The allocation of one channel.
#[derive(Clone)]
pub struct Allocation {
    /// Power of each coefficient and of each band.
    power: [i16; 256],
    bands: [i32; BANDS + 1],
    /// What is noticed of each band.
    mask: [i32; BANDS],
    /// Which quantiser each coefficient has.
    pub pointers: [u8; 256],
}

impl Allocation {
    pub const NEW: Allocation =
        Allocation { power: [0; 256], bands: [0; BANDS + 1], mask: [0; BANDS], pointers: [0; 256] };

    /// First step: from exponents to powers.
    pub fn powers(&mut self, exponents: &[u8; 256], start: usize, end: usize) {
        for (power, e) in self.power[start..end].iter_mut().zip(&exponents[start..end]) {
            *power = 3072 - (i16::from(*e) << 7);
        }
        self.bands.fill(0);
        let mut bin = start;
        for band in usize::from(BAND_OF[start])..BANDS {
            if bin >= end {
                break;
            }
            let stop = usize::from(BAND_START[band + 1]).min(end);
            let powers = &self.power[bin..stop];
            self.bands[band] = powers[1..].iter().fold(i32::from(powers[0]), |sum, power| {
                let power = i32::from(*power);
                let max = sum.max(power);
                max + i32::from(LOG_ADD[(max - (sum + power + 1 >> 1)).min(255) as usize])
            });
            bin = stop;
        }
    }

    /// Second step: what each band hides of itself and of those near it.
    /// `leaks` is for the coupling channel, which does not start from the
    /// lowest frequencies.
    pub fn mask(
        &mut self,
        model: &Model,
        (start, end): (usize, usize),
        fast_gain: i32,
        lfe: bool,
        leaks: &Leaks,
        deltas: &Deltas,
    ) -> Result<(), Error> {
        let first = usize::from(BAND_OF[start]);
        let last = usize::from(BAND_OF[end - 1]) + 1;
        let bands = &self.bands;
        let mut excitation = [0; BANDS];
        let (mut fast, mut slow) = (leaks.fast, leaks.slow);
        let mut next = first;
        if first == 0 {
            let mut low = 0;
            for band in 0..2 {
                low = lowest(low, bands[band], bands[band + 1], 384);
                excitation[band] = bands[band] - fast_gain - low;
            }
            next = 7;
            for band in 2..7 {
                let end_of_lfe = lfe && band == 6;
                if !end_of_lfe {
                    low = lowest(low, bands[band], bands[band + 1], 384);
                }
                fast = bands[band] - fast_gain;
                slow = bands[band] - model.slow_gain;
                excitation[band] = fast - low;
                if !end_of_lfe && bands[band] <= bands[band + 1] {
                    next = band + 1;
                    break;
                }
            }
            for band in next..last.min(22) {
                if !(lfe && band == 6) {
                    low = match band {
                        ..7 => lowest(low, bands[band], bands[band + 1], 384),
                        ..20 => lowest(low, bands[band], bands[band + 1], 320),
                        _ => (low - 128).max(0),
                    };
                }
                fast = (fast - model.fast_decay).max(bands[band] - fast_gain);
                slow = (slow - model.slow_decay).max(bands[band] - model.slow_gain);
                excitation[band] = slow.max(fast - low);
            }
            next = 22;
        }
        for band in next..last {
            fast = (fast - model.fast_decay).max(bands[band] - fast_gain);
            slow = (slow - model.slow_decay).max(bands[band] - model.slow_gain);
            excitation[band] = fast.max(slow);
        }
        for band in first..last {
            // Loud bands hide a little less.
            let quiet = (model.db_per_bit - bands[band]).max(0) >> 2;
            let hearing = i32::from(HEARING[band >> model.halved][model.code]);
            self.mask[band] = hearing.max(excitation[band] + quiet);
        }
        for (bands, delta) in deltas.bands(first) {
            let bands = self.mask.get_mut(bands).ok_or(Error::Invalid("a correction past the last band"))?;
            bands.iter_mut().for_each(|mask| *mask += delta);
        }
        Ok(())
    }

    /// Last step: a quantiser for how much each coefficient stands out.
    pub fn point(&mut self, model: &Model, (start, end): (usize, usize), offset: i32, hybrid: bool) {
        // The lowest offset means that there is nothing.
        if offset == crate::frame::offset(0, 0) {
            self.pointers.fill(0);
            return;
        }
        let table = if hybrid { &HEBAP } else { &BAP };
        let mut bin = start;
        for band in usize::from(BAND_OF[start])..BANDS {
            if bin >= end {
                break;
            }
            let mask = ((self.mask[band] - offset - model.floor).max(0) & 0x1fe0) + model.floor;
            let stop = usize::from(BAND_START[band + 1]).min(end);
            for (pointer, power) in self.pointers[bin..stop].iter_mut().zip(&self.power[bin..stop]) {
                *pointer = table[(i32::from(*power) - mask >> 5).clamp(0, 63) as usize];
            }
            bin = stop;
        }
    }
}

/// How much less the lowest bands hide.
fn lowest(low: i32, this: i32, next: i32, most: i32) -> i32 {
    if this + 256 == next {
        most
    } else if this > next {
        (low - 64).max(0)
    } else {
        low
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bands(segments: &[(u8, u8, i16)], first: usize) -> Vec<(std::ops::Range<usize>, i32)> {
        let mut deltas = Deltas { on: true, count: segments.len(), ..Deltas::default() };
        deltas.segments[..segments.len()].copy_from_slice(segments);
        deltas.bands(first).collect()
    }

    /// Those of the coupling channel, that starts in band 30 here, mean the
    /// same counted from the lowest band and from its own first one.
    #[test]
    fn corrections_are_counted_from_either_band() {
        let all = vec![(32..35, 128), (37..38, -256)];
        assert_eq!(bands(&[(31, 0, 0), (1, 3, 128), (2, 1, -256)], 30)[1..], all);
        assert_eq!(bands(&[(2, 3, 128), (2, 1, -256)], 30), all);
        assert_eq!(bands(&[(2, 3, 128)], 0), [(2..5, 128)]);
        let off = Deltas { on: false, count: 1, ..Deltas::default() };
        assert_eq!(off.bands(0).count(), 0);
    }
}
