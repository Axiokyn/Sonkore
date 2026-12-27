//! The residual that makes the core's samples finer (XBR), at high bit rates.

use super::{Core, DAMAGED, KINDS, MOST, PAST, read_blocks};
use crate::Error;
use crate::bits::Bits;
use crate::number::Number;
use crate::tables::quant::{SCALE_6, SCALE_7, STEP_LOSSLESS};

const SYNC: u32 = 0x655e315e;

/// Channels of all the sets together, those the core does not have included.
const LISTED: usize = 4 * 8;

impl<N: Number> Core<N> {
    pub(super) fn read_finer(&mut self, bits: &mut Bits) -> Result<(), Error> {
        // Once to see that it is sound, and only then on top of the core.
        self.read_finer_sets(&mut bits.clone(), false)?;
        self.read_finer_sets(bits, true)
    }

    fn read_finer_sets(&mut self, bits: &mut Bits, add: bool) -> Result<(), Error> {
        let start = bits.pos();
        if bits.get(32) != SYNC {
            return Err(DAMAGED);
        }
        let header = start + (bits.get(6) as usize + 1) * 8;
        if !bits.sound(start + 32, header) {
            return Err(DAMAGED);
        }
        let sets = bits.get(2) as usize + 1;
        let mut sizes = [0; 4];
        sizes[..sets].iter_mut().for_each(|size| *size = bits.get(14) as usize + 1);
        let transients = bits.bit();
        let mut counts = [0; 4];
        let mut bands = [0; LISTED];
        let mut listed = 0;
        for count in &mut counts[..sets] {
            *count = bits.get(3) as usize + 1;
            let wide = bits.get(2) + 5;
            for bands in &mut bands[listed..listed + *count] {
                *bands = bits.get(wide) as usize + 1;
                if *bands > 32 {
                    return Err(DAMAGED);
                }
            }
            listed += *count;
        }
        if !bits.reach(header) {
            return Err(DAMAGED);
        }
        let (mut end, mut base) = (header, 0);
        for (size, count) in sizes.into_iter().zip(counts).take(sets) {
            if base + count <= self.count {
                let mut at = 0;
                for subframe in 0..self.subframes {
                    self.read_finer_samples(bits, base, &bands[base..base + count], transients, subframe, at, add)?;
                    at += self.groups[subframe] * 8;
                }
            }
            base += count;
            end += size * 8;
            if !bits.reach(end) {
                return Err(DAMAGED);
            }
        }
        Ok(())
    }

    /// Of the channels from `base` on, with `bands` subbands each.
    fn read_finer_samples(
        &mut self,
        bits: &mut Bits,
        base: usize,
        bands: &[usize],
        transients: bool,
        subframe: usize,
        at: usize,
        add: bool,
    ) -> Result<(), Error> {
        let groups = self.groups[subframe];
        if at + groups * 8 > self.head.blocks || bits.over() {
            return Err(DAMAGED);
        }
        let channels = &self.channels[base..];
        let mut wide = [0; MOST];
        let mut allocs = [[0u8; 32]; MOST];
        let mut scales = [[[0u32; 2]; 32]; MOST];
        let wide = &mut wide[..bands.len()];
        wide.iter_mut().for_each(|wide| *wide = bits.get(2) + 2);
        for ((alloc, &wide), &bands) in allocs.iter_mut().zip(&*wide).zip(bands) {
            for alloc in &mut alloc[..bands] {
                *alloc = bits.get(wide) as u8;
                if u32::from(*alloc) > KINDS {
                    return Err(DAMAGED);
                }
            }
        }
        for wide in &mut *wide {
            *wide = bits.get(3);
            if *wide == 0 {
                return Err(DAMAGED);
            }
        }
        for (ch, &bands) in bands.iter().enumerate() {
            let c = &channels[ch];
            let table: &[u32] = if c.scale_book > 5 { &SCALE_7 } else { &SCALE_6 };
            for band in (0..bands).filter(|&b| allocs[ch][b] > 0) {
                let two = transients && c.transients[subframe][band] > 0;
                for scale in &mut scales[ch][band][..1 + usize::from(two)] {
                    *scale = *table.get(bits.get(wide[ch]) as usize).ok_or(DAMAGED)?;
                }
            }
        }
        for group in 0..groups {
            let first = PAST + at + group * 8;
            for (ch, &bands) in bands.iter().enumerate() {
                if bits.over() {
                    return Err(DAMAGED);
                }
                for band in (0..bands).filter(|&b| allocs[ch][b] > 0) {
                    let alloc = usize::from(allocs[ch][band]);
                    let mut levels = [0; 8];
                    if alloc > 7 {
                        levels.iter_mut().for_each(|l| *l = bits.signed(alloc as u32 - 3));
                    } else {
                        read_blocks(bits, &mut levels, alloc)?;
                    }
                    if !add {
                        continue;
                    }
                    let transient = if transients { usize::from(channels[ch].transients[subframe][band]) } else { 0 };
                    let scale = scales[ch][band][usize::from(transient > 0 && group >= transient)];
                    let step = N::step(STEP_LOSSLESS[alloc], scale, None);
                    for (x, level) in self.bands[base + ch][band][first..first + 8].iter_mut().zip(levels) {
                        *x += N::quantised(level, step);
                    }
                }
            }
            if (group + 1 == groups || self.head.synced) && bits.get(16) != 0xffff {
                return Err(DAMAGED);
            }
        }
        Ok(())
    }
}
