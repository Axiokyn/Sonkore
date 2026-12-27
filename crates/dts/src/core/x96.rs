//! The subbands over 24 kHz (X96), for a rate of 96 kHz.

use super::{Channel, Core, DAMAGED, PAST, predict, read_joint, read_levels, read_predictors, read_scale, share, xch};
use crate::Error;
use crate::bits::Bits;
use crate::exss::Parts;
use crate::number::Number;
use crate::tables::quant::{STEP_LOSSLESS, STEP_LOSSY};
use crate::tables::vq::SHAPES;
use crate::tables::{BOOKS, QUANT_BIAS, QUANT_CHOICE_BITS};

const SYNC: u32 = 0x1d95f262;

/// How the 64 subbands are coded.
struct Upper {
    fine: bool,
    /// First one that is here; those below are only the core's.
    first: usize,
}

impl Core<f64> {
    /// Reads the subbands over the core's, from the extension substream or
    /// from the core's own frame. If there are none, or they are damaged,
    /// there is only the core.
    pub fn extend_upper(&mut self, data: &[u8], substream: &[u8], parts: &Parts) {
        let done = if let Some(data) = parts.x96.clone().and_then(|part| substream.get(part)) {
            self.read_upper_sets(&mut Bits::new(data))
        } else if self.head.extension == Some(2)
            && let Some((at, _)) = xch::find(data, self.head.size, SYNC, 12, 0).next()
        {
            let mut bits = Bits::new(data);
            bits.seek(at * 8 + 44);
            self.read_upper_frame(&mut bits)
        } else {
            Err(DAMAGED)
        };
        if done.is_err() {
            self.upper = 0;
        }
        for band in self.upper_bands[self.upper..].iter_mut().flatten() {
            band.fill(0.0);
        }
    }

    /// The extension at the end of a core frame.
    fn read_upper_frame(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let revision = bits.get(4);
        if !(1..=8).contains(&revision) {
            return Err(DAMAGED);
        }
        self.upper = self.count;
        self.read_upper(bits, revision, None, 0)?;
        if bits.over() { Err(DAMAGED) } else { Ok(()) }
    }

    /// The extension of its own, whose channels come in sets.
    fn read_upper_sets(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let start = bits.pos();
        if bits.get(32) != SYNC {
            return Err(DAMAGED);
        }
        let header = start + (bits.get(6) as usize + 1) * 8;
        if !bits.sound(start + 32, header) {
            return Err(DAMAGED);
        }
        let revision = bits.get(4);
        if !(1..=8).contains(&revision) {
            return Err(DAMAGED);
        }
        let checksum = bits.bit();
        let sets = bits.get(2) as usize + 1;
        let mut sizes = [0; 4];
        sizes[..sets].iter_mut().for_each(|size| *size = bits.get(12) as usize + 1);
        let mut counts = [0; 4];
        counts[..sets].iter_mut().for_each(|count| *count = bits.get(3) as usize + 1);
        if !bits.reach(header) {
            return Err(DAMAGED);
        }
        let (mut at, mut base) = (header, 0);
        for (size, count) in sizes.into_iter().zip(counts).take(sets) {
            if base + count <= self.count {
                self.upper = base + count;
                self.read_upper(bits, revision, Some(checksum), base)?;
            }
            base += count;
            at += size * 8;
            if !bits.reach(at) {
                return Err(DAMAGED);
            }
        }
        Ok(())
    }

    /// Channels `base` to `self.upper`. `own`: they come with a header of
    /// their own, which may have a checksum.
    fn read_upper(&mut self, bits: &mut Bits, revision: u32, own: Option<bool>, base: usize) -> Result<(), Error> {
        let upper = self.read_upper_coding(bits, revision, own, base)?;
        let mut at = 0;
        for subframe in 0..self.subframes {
            if bits.over() {
                return Err(DAMAGED);
            }
            let channels = &mut self.channels[..self.upper];
            read_predictors(&mut channels[base..], bits, upper.first);
            read_upper_alloc(&mut channels[base..], bits, &upper)?;
            for c in &mut channels[base..] {
                let mut index = 0;
                for band in upper.first..c.bands {
                    c.scales[band / 2][band % 2] = read_scale(bits, c.scale_book, &mut index)?;
                }
            }
            read_joint(channels, bits, base)?;
            if self.head.checksums {
                bits.skip(16);
            }
            let samples = self.groups[subframe] * 8;
            if at + samples > self.head.blocks {
                return Err(DAMAGED);
            }
            self.read_upper_samples(bits, &upper, base, subframe, at)?;
            at += samples;
        }
        let blocks = self.head.blocks;
        for ch in base..self.upper {
            let c = &self.channels[ch];
            let end = if c.joint > 0 { c.bands.max(self.channels[c.joint - 1].bands) } else { c.bands };
            for (i, band) in self.upper_bands[ch].iter_mut().enumerate() {
                if (upper.first..end).contains(&i) {
                    band[PAST + at..PAST + blocks].fill(0.0);
                    band.copy_within(blocks..blocks + PAST, 0);
                } else {
                    band.fill(0.0);
                }
            }
        }
        Ok(())
    }

    fn read_upper_coding(
        &mut self,
        bits: &mut Bits,
        revision: u32,
        own: Option<bool>,
        base: usize,
    ) -> Result<Upper, Error> {
        let start = bits.pos();
        let end = own.map(|checksum| (start + (bits.get(7) as usize + 1) * 8, checksum));
        if let Some((end, true)) = end
            && !bits.sound(start, end)
        {
            return Err(DAMAGED);
        }
        let fine = bits.bit();
        let first = if revision < 8 { bits.get(5) as usize } else { 32 };
        if revision < 8 && first > 27 {
            return Err(DAMAGED);
        }
        let count = self.upper;
        let channels = &mut self.channels[base..count];
        for c in &mut *channels {
            c.bands = bits.get(6) as usize + 1;
            if c.bands < 32 {
                return Err(DAMAGED);
            }
        }
        for c in &mut *channels {
            c.joint = bits.get(3) as usize;
            if c.joint > 0 {
                c.joint += base.saturating_sub(1);
            }
            if c.joint > count {
                return Err(DAMAGED);
            }
        }
        for c in &mut *channels {
            c.scale_book = bits.get(3);
            if c.scale_book > 5 {
                return Err(DAMAGED);
            }
        }
        for c in &mut *channels {
            c.alloc_book = bits.get(3);
        }
        for (n, &wide) in QUANT_CHOICE_BITS.iter().enumerate().take(if fine { 10 } else { 6 }) {
            for c in &mut *channels {
                c.books[n] = bits.get(wide) as u8;
            }
        }
        match end {
            Some((end, _)) if !bits.reach(end) => return Err(DAMAGED),
            None if self.head.checksums => bits.skip(16),
            _ => {}
        }
        Ok(Upper { fine, first })
    }

    fn read_upper_samples(
        &mut self,
        bits: &mut Bits,
        upper: &Upper,
        base: usize,
        subframe: usize,
        at: usize,
    ) -> Result<(), Error> {
        let groups = self.groups[subframe];
        let samples = groups * 8;
        let first = PAST + at;
        let channels = &self.channels[..self.upper];
        for (c, bands) in channels.iter().zip(&mut self.upper_bands).skip(base) {
            for band in upper.first..c.bands {
                let scale = c.scales[band / 2][band % 2];
                let out = &mut bands[band][first..first + samples];
                match c.alloc[band] {
                    0 if scale <= 1 => out.fill(0.0),
                    // Nothing but its loudness: noise.
                    0 => {
                        for x in out {
                            self.random = self.random.wrapping_mul(1103515245).wrapping_add(12345);
                            let random = (self.random & 0x7fff_ffff) as i32 - 0x4000_0000;
                            *x = f64::from(random) * f64::from(scale) / 2147483648.0;
                        }
                    }
                    1 => {
                        for out in out.chunks_mut(16) {
                            let shape = &SHAPES[bits.get(10) as usize];
                            for (x, &level) in out.iter_mut().zip(shape) {
                                *x = f64::shape(level, scale);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let steps = if self.head.open { &STEP_LOSSLESS } else { &STEP_LOSSY };
        for group in 0..groups {
            let first = first + group * 8;
            for (c, bands) in channels.iter().zip(&mut self.upper_bands).skip(base) {
                if bits.over() {
                    return Err(DAMAGED);
                }
                for band in (upper.first..c.bands).filter(|&b| c.alloc[b] > 1) {
                    let alloc = usize::from(c.alloc[band]) - 1;
                    let mut levels = [0; 8];
                    read_levels(bits, &mut levels, alloc, &c.books)?;
                    let step = f64::step(steps[alloc], c.scales[band / 2][band % 2], None);
                    for (x, level) in bands[band][first..first + 8].iter_mut().zip(levels) {
                        *x = f64::quantised(level, step);
                    }
                }
            }
            if (group + 1 == groups || self.head.synced) && bits.get(16) != 0xffff {
                return Err(DAMAGED);
            }
        }
        predict(&channels[base..], &mut self.upper_bands[base..], upper.first, first, samples);
        share(channels, &mut self.upper_bands, base, first, samples);
        Ok(())
    }
}

/// The quantiser of each subband: 0 for noise, 1 for a shape.
fn read_upper_alloc(channels: &mut [Channel], bits: &mut Bits, upper: &Upper) -> Result<(), Error> {
    let (kind, most) = if upper.fine { (7, 15) } else { (5, 7) };
    for c in channels {
        let mut alloc = 0;
        for band in upper.first..c.bands {
            // With codes, the difference from the one before.
            alloc = match BOOKS.quant[kind].get(c.alloc_book as usize) {
                Some(book) => alloc + book.read(bits) as i32 - QUANT_BIAS[kind],
                None => bits.get(if upper.fine { 4 } else { 3 }) as i32,
            };
            if !(0..=most).contains(&alloc) {
                return Err(DAMAGED);
            }
            c.alloc[band] = alloc as u8;
        }
    }
    Ok(())
}
