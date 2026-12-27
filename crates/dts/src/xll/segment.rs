//! The residuals of the samples, by segments.

use super::header::{Band, Frame, Set, folded};
use crate::bits::Bits;

/// Samples of the lower band before the frame that joining the bands needs.
pub const PAST: usize = 8;

/// A channel in one of the bands of frequency.
#[derive(Clone, Default)]
pub struct Plane {
    pub samples: Vec<i32>,
    /// The low bits, if they come apart.
    pub low: Vec<i32>,
    /// Of the lower band before the frame; they come with the upper one.
    pub past: [i32; PAST],
}

/// How the segment, or the ones after it that say no other thing, is coded.
#[derive(Clone, Copy, Default)]
struct Coding {
    /// Codes of variable length, and not a fixed one.
    rice: bool,
    /// Bits of the samples that are too big for it; 0 if there are none.
    large: u32,
    /// Samples at the start of the frame, which are not predicted, and their
    /// parameter.
    start: usize,
    start_bits: u32,
    bits: u32,
}

#[derive(Default)]
pub struct Samples {
    /// The channels of all the sets, one after another.
    pub bands: [Vec<Plane>; 2],
    codings: Vec<[Coding; 16]>,
    /// The checksums of the high and of the low parts of segments have been
    /// right in this stream. Hardly any has them: until one is seen to be
    /// where it is looked for, a wrong one is not held against the segment.
    seen: [bool; 2],
}

impl Samples {
    /// Room for so many samples in each band.
    pub fn start(&mut self, sets: &[Set], count: usize) {
        let channels = sets.iter().map(|s| s.speakers.len()).sum();
        for (index, planes) in self.bands.iter_mut().enumerate().take(sets[0].bands.len()) {
            if planes.len() < channels {
                planes.resize_with(channels, Plane::default);
            }
            let low = sets.iter().any(|s| s.bands[index].low_size > 0);
            for plane in &mut planes[..channels] {
                plane.samples.resize(count, 0);
                if low {
                    plane.low.resize(count, 0);
                }
            }
        }
    }

    /// Reads the segments, which take `sizes` bytes of `data` each, and tells
    /// how many are sound in all the channels: each one is predicted from the
    /// ones before, so what comes after a damaged one is of no use.
    pub fn read(&mut self, data: &[u8], frame: &Frame, sets: &[Set], sizes: &[usize]) -> usize {
        self.start(sets, frame.samples());
        let bands = sets[0].bands.len();
        self.codings.resize(sets.len().max(self.codings.len()), [Coding::default(); 16]);
        let mut sound = frame.segments;
        let mut at = 0;
        let mut sizes = sizes.iter();
        for (index, planes) in self.bands[..bands].iter_mut().enumerate() {
            for segment in 0..frame.segments {
                let mut first = 0;
                for ((set, codings), &size) in sets.iter().zip(&mut self.codings).zip(&mut sizes) {
                    let channels = set.speakers.len();
                    let planes = &mut planes[first..first + channels];
                    let data = data.get(at..at + size).unwrap_or(&[]);
                    if segment < sound
                        && read(data, frame, set, index, segment, codings, planes, &mut self.seen).is_none()
                    {
                        sound = segment;
                    }
                    first += channels;
                    at += size;
                }
            }
        }
        sound
    }
}

/// A segment of the channels of a set.
fn read(
    data: &[u8],
    frame: &Frame,
    set: &Set,
    index: usize,
    segment: usize,
    codings: &mut [Coding; 16],
    planes: &mut [Plane],
    seen: &mut [bool; 2],
) -> Option<()> {
    let band = &set.bands[index];
    let (high, low) = data.split_at_checked(data.len().checked_sub(band.low_size)?)?;
    let checked = [band.high_checked(frame, index), band.low_size > 0 && band.low_checked(frame, index)];
    for ((data, _), seen) in [high, low].into_iter().zip(checked).zip(seen).filter(|((_, checked), _)| *checked) {
        let right = Bits::new(data).sound(0, data.len() * 8);
        *seen |= right;
        if *seen && !right {
            return None;
        }
    }
    let mut bits = Bits::new(high);
    let codings = &mut codings[..planes.len()];
    if segment == 0 || !bits.bit() {
        read_codings(&mut bits, set, band, segment, codings);
    }
    let range = segment * frame.segment..(segment + 1) * frame.segment;
    for (plane, coding) in planes.iter_mut().zip(&*codings) {
        if bits.over() {
            return None;
        }
        read_channel(&mut bits, coding, &mut plane.samples[range.clone()])?;
    }
    if index == 1 && segment == 0 {
        let wide = bits.get(5) + 1;
        for plane in &mut *planes {
            plane.past = std::array::from_fn(|i| if i > 0 { bits.signed(wide) } else { 0 });
        }
    }
    if bits.over() {
        return None;
    }
    let mut bits = Bits::new(low);
    for (plane, &wide) in planes.iter_mut().zip(&band.low).filter(|(_, wide)| **wide > 0) {
        plane.low[range.clone()].iter_mut().for_each(|x| *x = bits.get(wide) as i32);
    }
    (!bits.over()).then_some(())
}

fn read_codings(bits: &mut Bits, set: &Set, band: &Band, segment: usize, codings: &mut [Coding]) {
    let wide = set.parameter_bits;
    // All the channels may have the same.
    let common = bits.bit();
    let own = if common { 1 } else { codings.len() };
    for c in &mut codings[..own] {
        c.rice = bits.bit();
        c.large = if !common && c.rice && bits.bit() { bits.get(wide) + 1 } else { 0 };
    }
    for (ch, c) in codings[..own].iter_mut().enumerate() {
        // A number of 1 bit would be only its sign.
        let rice = c.rice;
        let mut length = || match bits.get(wide) {
            n if n > 0 && !rice => n + 1,
            n => n,
        };
        (c.start, c.start_bits) = match segment {
            0 if common => (band.highest(), length()),
            0 => (band.adaptive[ch], length()),
            _ => (0, 0),
        };
        c.bits = length();
    }
    let first = codings[0];
    codings[own..].fill(first);
}

fn read_channel(bits: &mut Bits, coding: &Coding, out: &mut [i32]) -> Option<()> {
    let wide = out.len().ilog2();
    let (start, rest) = out.split_at_mut_checked(coding.start)?;
    if !coding.rice {
        start.iter_mut().for_each(|x| *x = folded(bits.get(coding.start_bits)));
        rest.iter_mut().for_each(|x| *x = folded(bits.get(coding.bits)));
        return Some(());
    }
    start.iter_mut().for_each(|x| *x = rice(bits, coding.start_bits));
    if coding.large == 0 {
        rest.iter_mut().for_each(|x| *x = rice(bits, coding.bits));
        return Some(());
    }
    rest.fill(0);
    for _ in 0..bits.get(wide) {
        *rest.get_mut(bits.get(wide) as usize)? = 1;
    }
    for x in rest {
        *x = if *x > 0 { folded(bits.get(coding.large)) } else { rice(bits, coding.bits) };
    }
    Some(())
}

#[inline(always)]
fn rice(bits: &mut Bits, wide: u32) -> i32 {
    let high = bits.zeros();
    folded(high << wide | bits.get(wide))
}
