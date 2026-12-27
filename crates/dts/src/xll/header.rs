//! What a frame says of itself and of its channel sets.

use super::{DAMAGED, KEPT, SYNC};
use crate::Error;
use crate::bits::Bits;
use crate::core::xch::{MIX_FIRST, read_gain};
use crate::header::EXTENSION_RATES;
use crate::number::mul;
use crate::speaker::{L, R};
use crate::tables::xll::{MIX_INVERSE, REFLECTION};

/// Channels of a set.
const CHANNELS: usize = 16;
/// Order of the adaptive prediction.
const ORDER: usize = 16;

#[derive(Clone, Copy, Default, Debug)]
pub struct Frame {
    /// Bytes.
    pub len: usize,
    pub sets: usize,
    pub segments: usize,
    /// Samples of a segment, in each band.
    pub segment: usize,
    /// Bits of the size of a segment.
    size_bits: u32,
    /// Which segments end with a checksum: none, the high bits of the first
    /// band, its low bits too, or all.
    pub checksums: u32,
    /// The low bits of the samples come apart.
    pub split: bool,
    /// Bits of the masks of loudspeakers.
    mask_bits: u32,
    /// The low bits are always this many.
    pub low_bits: u32,
}

impl Frame {
    pub fn samples(&self) -> usize {
        self.segment * self.segments
    }

    pub fn read(bits: &mut Bits) -> Result<Frame, Error> {
        if bits.get(32) != SYNC {
            return Err(DAMAGED);
        }
        if bits.get(4) != 0 {
            return Err(Error::Unsupported("DTS-HD Master Audio of a later version"));
        }
        let header = (bits.get(8) as usize + 1) * 8;
        if !bits.sound(32, header) {
            return Err(Error::Invalid("DTS-HD Master Audio header with a wrong checksum"));
        }
        let n = bits.get(5) + 1;
        let len = bits.get(n) as usize + 1;
        let sets = bits.get(4) as usize + 1;
        let segments = 1 << bits.get(4);
        let segment = 1 << bits.get(4);
        let size_bits = bits.get(5) + 1;
        let checksums = bits.get(2);
        let split = bits.bit();
        let mask_bits = bits.get(5) + 1;
        let low_bits = if split { bits.get(4) } else { 0 };
        let frame = Frame { len, sets, segments, segment, size_bits, checksums, split, mask_bits, low_bits };
        let fits = len <= KEPT && segments <= 1024 && (2..=512).contains(&segment) && frame.samples() <= 65536;
        if fits && bits.reach(header) { Ok(frame) } else { Err(DAMAGED) }
    }
}

/// How the channels of a set are coded in one of its bands of frequency.
#[derive(Clone, Default, Debug)]
pub struct Band {
    /// Where each channel goes after decoding.
    pub order: [usize; CHANNELS],
    /// How much of the first channel of each pair is in the second, over 8.
    pub pairs: [i32; CHANNELS / 2],
    /// Order of the prediction: adaptive, or if 0 a fixed one.
    pub adaptive: [usize; CHANNELS],
    pub fixed: [u32; CHANNELS],
    pub reflection: [[i32; ORDER]; CHANNELS],
    /// The set was mixed into the ones before.
    pub mixed: bool,
    /// Bytes at the end of each segment with the low bits.
    pub low_size: usize,
    pub low: [u32; CHANNELS],
    /// Zeros below the low bits.
    pub zeros: [u32; CHANNELS],
}

impl Band {
    pub fn highest(&self) -> usize {
        self.adaptive.into_iter().max().unwrap_or(0)
    }

    /// Bits below the ones of the high part.
    pub fn below(&self, frame: &Frame, ch: usize) -> u32 {
        let (low, zeros) = (self.low[ch], self.zeros[ch]);
        if frame.low_bits > 0 {
            frame.low_bits
        } else if low > 0 && zeros > 0 {
            low + zeros - 1
        } else {
            low + zeros
        }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Set {
    /// Channels that are whole and not what the core lacks.
    whole: u32,
    /// Bits of the samples, and of the ones they are stored in.
    pub bits: u32,
    storage: u32,
    /// Of each band.
    pub rate: u32,
    pub primary: bool,
    /// It was mixed into the sets before it.
    pub mixed: bool,
    pub hierarchy: bool,
    /// Channels of the hierarchy before this set.
    pub before: usize,
    /// How it was mixed: for each of the channels before, how much of each of
    /// its own, over 2^15.
    pub gains: Vec<i32>,
    /// What each of the channels before was scaled by, over 2^15, and one
    /// over it, over 2^16.
    scales: Vec<i32>,
    pub inverses: Vec<i32>,
    pub speakers: Vec<usize>,
    pub bands: Vec<Band>,
    /// Bits of the coding parameters.
    pub parameter_bits: u32,
}

impl Set {
    pub fn is_whole(&self, ch: usize) -> bool {
        self.whole >> ch & 1 != 0
    }

    pub fn needs_core(&self) -> bool {
        self.whole.count_ones() as usize != self.speakers.len()
    }

    /// Bits of the samples that come out: 16 or 24, as usual decoders give,
    /// with zeros below if the sound has less.
    pub fn width(&self) -> u32 {
        if self.storage == 16 { 16 } else { 24 }
    }

    /// It has to be taken out of the sets before.
    pub fn is_mixed(&self) -> bool {
        !self.primary && self.mixed && self.hierarchy
    }

    fn read(&mut self, bits: &mut Bits, frame: &Frame, one_to_one: bool, first: bool) -> Result<(), Error> {
        const UNKNOWN: Error = Error::Unsupported("DTS-HD Master Audio with an unknown layout");
        let start = bits.pos();
        let end = start + (bits.get(10) as usize + 1) * 8;
        if !bits.sound(start, end) {
            return Err(Error::Invalid("DTS-HD Master Audio header with a wrong checksum"));
        }
        let channels = bits.get(4) as usize + 1;
        self.whole = bits.get(channels as u32);
        self.bits = bits.get(5) + 1;
        self.storage = bits.get(5) + 1;
        if !matches!(self.storage, 16 | 20 | 24) {
            return Err(Error::Unsupported("DTS-HD Master Audio of an unknown resolution"));
        }
        if self.bits > self.storage {
            return Err(DAMAGED);
        }
        self.rate = EXTENSION_RATES[bits.get(4) as usize];
        // Interpolated rates and sets that replace others.
        if self.rate > 192000 || bits.get(2) != 0 || bits.get(2) != 0 {
            return Err(Error::Unsupported("DTS-HD Master Audio of an unknown rate"));
        }
        self.speakers.clear();
        self.gains.clear();
        self.scales.clear();
        self.inverses.clear();
        self.primary = true;
        self.mixed = false;
        self.hierarchy = false;
        if one_to_one {
            self.primary = bits.bit();
            if self.primary != first {
                return Err(DAMAGED);
            }
            let gains = bits.bit();
            self.mixed = gains && bits.bit();
            let kind = if gains && first { bits.get(3) } else { 0 };
            self.hierarchy = bits.bit();
            if !self.hierarchy && frame.sets != 1 {
                return Err(UNKNOWN);
            }
            if gains {
                self.read_gains(bits, channels, kind)?;
            }
            if !bits.bit() {
                return Err(UNKNOWN);
            }
            let mask = bits.get(frame.mask_bits);
            self.speakers.extend((0..32).filter(|s| mask >> s & 1 != 0));
            if self.speakers.len() != channels {
                return Err(DAMAGED);
            }
        } else {
            // Two channels of a matrix or for headphones.
            if channels != 2 || frame.sets != 1 || bits.bit() {
                return Err(UNKNOWN);
            }
            self.speakers.extend([L, R]);
        }
        let mut bands = 1;
        if self.rate > 96000 {
            if bits.bit() {
                return Err(Error::Unsupported("DTS-HD Master Audio of an unknown rate"));
            }
            bands = 2;
            self.rate /= 2;
        }
        // Room for what mixing and joining the bands may add.
        self.parameter_bits = if self.storage > 16 || frame.sets > 1 || bands > 1 { 5 } else { 4 };
        self.bands.resize_with(bands, Band::default);
        for (i, band) in self.bands.iter_mut().enumerate() {
            band.read(bits, frame, channels, i, self.mixed)?;
        }
        if bits.reach(end) { Ok(()) } else { Err(DAMAGED) }
    }

    /// The gains of a mix into fewer channels. The first set's are for two
    /// loudspeakers, and are not used here.
    fn read_gains(&mut self, bits: &mut Bits, channels: usize, kind: u32) -> Result<(), Error> {
        if self.primary {
            let outputs = [1, 2, 2, 3, 3, 4, 4].get(kind as usize).ok_or(DAMAGED)?;
            for _ in 0..outputs * channels {
                read_gain(bits, 9).ok_or(DAMAGED)?;
            }
            return Ok(());
        }
        for _ in 0..self.before {
            let place = (bits.clone().get(9) & 0xff) as usize;
            let scale = read_gain(bits, 9).ok_or(DAMAGED)?;
            let inverse = *place.checked_sub(MIX_FIRST).and_then(|i| MIX_INVERSE.get(i)).ok_or(DAMAGED)? as i32;
            self.scales.push(scale);
            self.inverses.push(if scale < 0 { -inverse } else { inverse });
            for _ in 0..channels {
                let gain = read_gain(bits, 9).ok_or(DAMAGED)?;
                // The rounding is of the size alone.
                self.gains.push(mul(inverse, gain.abs(), 16) * gain.signum());
            }
        }
        Ok(())
    }

    /// The set was mixed before another one, `outer`, was: its gains take on
    /// the scales of that.
    fn scale_by(&mut self, outer: &Set) {
        let channels = self.speakers.len();
        for i in 0..self.before {
            let inverse = outer.inverses[i];
            self.scales[i] = mul(self.scales[i], outer.scales[i], 15);
            self.inverses[i] = mul(self.inverses[i], inverse, 16);
            for ch in 0..channels {
                let gain = &mut self.gains[i * channels + ch];
                *gain = mul(mul(*gain, inverse, 16), outer.scales[self.before + ch], 15);
            }
        }
    }
}

/// A number of `n` bits with its sign in the lowest one.
#[inline(always)]
pub fn folded(v: u32) -> i32 {
    (v >> 1) as i32 ^ -((v & 1) as i32)
}

impl Band {
    fn read(
        &mut self,
        bits: &mut Bits,
        frame: &Frame,
        channels: usize,
        index: usize,
        mixed: bool,
    ) -> Result<(), Error> {
        self.order = std::array::from_fn(|i| i);
        self.pairs = [0; CHANNELS / 2];
        if bits.bit() && channels > 1 {
            let wide = (channels as u32 - 1).ilog2() + 1;
            let mut seen = 0u32;
            for order in &mut self.order[..channels] {
                *order = bits.get(wide) as usize;
                seen |= 1 << *order;
            }
            if seen != (1 << channels) - 1 {
                return Err(DAMAGED);
            }
            for pair in &mut self.pairs[..channels / 2] {
                *pair = if bits.bit() { folded(bits.get(7)) } else { 0 };
            }
        }
        self.adaptive = [0; CHANNELS];
        self.adaptive[..channels].iter_mut().for_each(|order| *order = bits.get(4) as usize);
        if self.highest() > frame.segment {
            return Err(DAMAGED);
        }
        for (fixed, &adaptive) in self.fixed.iter_mut().zip(&self.adaptive[..channels]) {
            *fixed = if adaptive > 0 { 0 } else { bits.get(2) };
        }
        for (reflection, &order) in self.reflection.iter_mut().zip(&self.adaptive[..channels]) {
            for reflection in &mut reflection[..order] {
                let index = folded(bits.get(8));
                let size = *REFLECTION.get(index.unsigned_abs() as usize).ok_or(DAMAGED)?;
                *reflection = i32::from(size) * index.signum();
            }
        }
        self.mixed = mixed && (index == 0 || bits.bit());
        self.low_size = 0;
        self.low = [0; CHANNELS];
        self.zeros = [0; CHANNELS];
        if if index == 0 { frame.split } else { bits.bit() } {
            self.low_size = bits.get(frame.size_bits) as usize;
            if self.low_size > frame.len {
                return Err(DAMAGED);
            }
            if self.low_size > 0 && self.low_checked(frame, index) {
                self.low_size += 2;
            }
            for low in &mut self.low[..channels] {
                *low = bits.get(4);
                if *low > 0 && self.low_size == 0 {
                    return Err(DAMAGED);
                }
            }
        }
        if if index == 0 { frame.split } else { bits.bit() } {
            self.zeros[..channels].iter_mut().for_each(|zeros| *zeros = bits.get(4));
        }
        Ok(())
    }

    /// The low bits of a segment end with a checksum.
    pub fn low_checked(&self, frame: &Frame, index: usize) -> bool {
        frame.checksums > if index == 0 { 1 } else { 2 }
    }

    /// The high ones do.
    pub fn high_checked(&self, frame: &Frame, index: usize) -> bool {
        frame.checksums > if index == 0 { 0 } else { 2 }
    }
}

/// Reads the headers of all the sets.
pub fn read_sets(bits: &mut Bits, frame: &Frame, one_to_one: bool, sets: &mut Vec<Set>) -> Result<(), Error> {
    sets.resize_with(frame.sets, Set::default);
    let mut before = 0;
    let mut all = 0u32;
    for i in 0..frame.sets {
        sets[i].before = before;
        sets[i].read(bits, frame, one_to_one, i == 0)?;
        let (first, set) = (&sets[0], &sets[i]);
        if set.bands.len() != first.bands.len()
            || (set.rate, set.bits, set.storage) != (first.rate, first.bits, first.storage)
        {
            return Err(Error::Unsupported("DTS-HD Master Audio with channels of several kinds"));
        }
        // Two channels for one loudspeaker: only the last would be heard.
        if set.speakers.iter().any(|s| all >> s & 1 != 0) {
            return Err(DAMAGED);
        }
        all |= crate::speaker::set(&set.speakers);
        if set.hierarchy {
            before += set.speakers.len();
        }
    }
    for i in (1..sets.len()).rev() {
        if sets[i].is_mixed()
            && let Some(outer) = next_mixed(sets, i)
        {
            let (sets, outer) = sets.split_at_mut(outer);
            sets[i].scale_by(&outer[0]);
        }
    }
    Ok(())
}

/// The next set that was mixed into this one.
pub fn next_mixed(sets: &[Set], of: usize) -> Option<usize> {
    let after = sets[of].hierarchy.then(|| sets[of + 1..].iter().position(Set::is_mixed))?;
    after.map(|i| of + 1 + i)
}

/// Reads the bytes that each segment has, in the order they come: by band,
/// segment and set. Gives where the first one starts.
pub fn read_sizes(bits: &mut Bits, frame: &Frame, sets: &[Set], sizes: &mut Vec<usize>) -> Result<usize, Error> {
    let start = bits.pos();
    let bands = sets[0].bands.len();
    sizes.clear();
    let count = bands * frame.segments * sets.len();
    if bits.len().saturating_sub(bits.pos()) < count * frame.size_bits as usize {
        return Err(DAMAGED);
    }
    let mut end = 0;
    for _ in 0..count {
        let size = bits.get(frame.size_bits) as usize + 1;
        end += size;
        sizes.push(size);
    }
    let data = (bits.pos() + 7) / 8 + 2;
    if !bits.sound(start, data * 8) {
        return Err(Error::Invalid("DTS-HD Master Audio table with a wrong checksum"));
    }
    if end > frame.len.saturating_sub(data) { Err(DAMAGED) } else { Ok(data) }
}
