//! TTA (True Audio): 8 to 24 bits, any number of channels.
//!
//! Frames of about a second that decode on their own, found through a table
//! of their sizes, each with a checksum of its bytes. A sample is a Rice
//! code, an adaptive filter of eight taps and a fixed predictor of one.
//! Aleksander Djuric's format, as FFmpeg's `tta.c` reads it
//! (`THIRD-PARTY.md`).

use crate::bits::Bits;
use crate::crc32::crc32;
use crate::{Blocks, Format, Info, Input, Result, invalid, read_up_to, u16_at, u32_at, unsupported};
use std::io::{Read, SeekFrom};

const HEADER: usize = 22;

pub fn open(mut source: Input, start: u64) -> Result<(Info, Box<dyn Blocks>)> {
    let mut header = [0; HEADER];
    source.seek(SeekFrom::Start(start))?;
    if read_up_to(&mut source, &mut header)? < HEADER {
        return invalid("a TTA file cut in its header");
    }
    match u16_at(&header, 4) {
        1 => {}
        2 => return unsupported("an encrypted TTA file"),
        other => return unsupported(format!("TTA of kind {other}")),
    }
    let channels = usize::from(u16_at(&header, 6));
    let bits = u32::from(u16_at(&header, 8));
    let rate = u32_at(&header, 10);
    let frames = u64::from(u32_at(&header, 14));
    if u32_at(&header, 18) != crc32(&header[..18]) {
        return invalid("a TTA file with a damaged header");
    }
    if !(1..=24).contains(&bits) {
        return unsupported(format!("TTA of {bits} bits"));
    }
    let block = u64::from(rate) * 256 / 245;
    if channels == 0 || channels > 64 || block == 0 || rate > 1 << 24 {
        return invalid("a TTA file with a header that makes no sense");
    }
    // Each block's size, then their checksum: where each one starts.
    let count = frames.div_ceil(block);
    let mut table = Vec::new();
    (&mut source).take(count * 4).read_to_end(&mut table)?;
    let mut at = start + HEADER as u64 + count * 4 + 4;
    let mut starts = Vec::with_capacity(table.len() / 4 + 1);
    starts.push(at);
    for size in table.chunks_exact(4) {
        at += u64::from(u32_at(size, 0));
        starts.push(at);
    }
    let info = Info { format: Format::Tta, rate, channels, bits, float: false, dsd: false, lossless: true, frames };
    Ok((info, Box::new(Tta { source, starts, block, frames, channels, bytes: bits.div_ceil(8), next: 0 })))
}

struct Tta {
    source: Input,
    /// Where each block starts, and the last one ends.
    starts: Vec<u64>,
    /// Frames in each block but the last.
    block: u64,
    frames: u64,
    channels: usize,
    bytes: u32,
    next: usize,
}

impl Blocks for Tta {
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        let first = self.next as u64 * self.block;
        let Some(&[from, to]) = self.starts.get(self.next..self.next + 2) else { return Ok(false) };
        if first >= self.frames {
            return Ok(false);
        }
        self.next += 1;
        let mut data = Vec::new();
        self.source.seek(SeekFrom::Start(from))?;
        (&mut self.source).take(to - from).read_to_end(&mut data)?;
        if (data.len() as u64) < to - from {
            return Ok(false); // the file was cut here
        }
        let frames = self.block.min(self.frames - first) as usize;
        out.resize(frames * self.channels, 0);
        if let Some((data, crc)) = data.split_last_chunk::<4>()
            && crc32(data) == u32::from_le_bytes(*crc)
            && decode(data, self.channels, self.bytes, out).is_none()
        {
            out.fill(0);
        }
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<u64> {
        self.next = usize::try_from(frame / self.block).unwrap_or(usize::MAX - 2);
        Ok(self.next as u64 * self.block)
    }
}

/// How the Rice code's parameter follows the size of what it codes.
struct Rice {
    k: u32,
    sum: u32,
}

impl Rice {
    fn new() -> Rice {
        Rice { k: 10, sum: 16 << 10 }
    }

    #[inline(always)]
    fn follow(&mut self, value: u32) {
        // (16 times the average that a parameter is for, up to 2^31.)
        let bound = |k: u32| 1u32 << (k + 4).min(31);
        self.sum = self.sum.wrapping_add(value).wrapping_sub(self.sum >> 4);
        if self.k > 0 && self.sum < bound(self.k) {
            self.k -= 1;
        } else if self.sum > bound(self.k + 1) {
            self.k += 1;
        }
    }
}

struct Channel {
    small: Rice,
    large: Rice,
    /// The filter: weights, what each learns with, and the last samples (the
    /// last four as differences).
    weights: [i32; 8],
    steps: [i32; 8],
    history: [i32; 8],
    error: i32,
    last: i32,
}

impl Channel {
    fn new() -> Channel {
        Channel {
            small: Rice::new(),
            large: Rice::new(),
            weights: [0; 8],
            steps: [0; 8],
            history: [0; 8],
            error: 0,
            last: 0,
        }
    }

    #[inline(always)]
    fn residual(&mut self, bits: &mut Bits) -> Option<i32> {
        // Zero ones: a small value. Else a larger one, coded with the other
        // parameter and counted from where the small ones end.
        let ones = bits.ones(u32::MAX >> 8)?;
        let value = if ones == 0 {
            bits.get(self.small.k.min(31))
        } else {
            let k = self.large.k.min(31);
            let value = ((ones - 1) << k).wrapping_add(bits.get(k));
            self.large.follow(value);
            value.wrapping_add(1 << self.small.k.min(31))
        };
        self.small.follow(value);
        Some((value >> 1 ^ (value & 1).wrapping_sub(1)).wrapping_add(1) as i32)
    }

    #[inline(always)]
    fn sample(&mut self, bits: &mut Bits, bytes: u32) -> Option<i32> {
        let error = self.residual(bits)?;
        let (h, s) = (&mut self.history, &mut self.steps);
        let direction = self.error.signum();
        let shift = if bytes == 2 { 9 } else { 10 };
        let mut sum = 1 << (shift - 1);
        for i in 0..8 {
            self.weights[i] = self.weights[i].wrapping_add(s[i].wrapping_mul(direction));
            sum = i32::wrapping_add(sum, h[i].wrapping_mul(self.weights[i]));
        }
        s.copy_within(1..5, 0);
        h.copy_within(1..5, 0);
        s[4] = h[4] >> 30 | 1;
        s[5] = (h[5] >> 30 | 2) & !1;
        s[6] = (h[6] >> 30 | 2) & !1;
        s[7] = (h[7] >> 30 | 4) & !3;
        self.error = error;
        let filtered = error.wrapping_add(sum >> shift);
        h[4] = h[5].wrapping_neg();
        h[5] = h[6].wrapping_neg();
        h[6] = filtered.wrapping_sub(h[7]);
        h[7] = filtered;
        h[5] = h[5].wrapping_add(h[6]);
        h[4] = h[4].wrapping_add(h[5]);
        // Most of the sample before: 15/16 or 31/32 of it.
        let near = if bytes == 1 { 4 } else { 5 };
        let before = i64::from(self.last);
        self.last = filtered.wrapping_add((((before << near) - before) >> near) as i32);
        Some(self.last)
    }
}

fn decode(data: &[u8], channels: usize, bytes: u32, out: &mut [i32]) -> Option<()> {
    let mut bits = Bits::new(data);
    let mut states: Vec<Channel> = (0..channels).map(|_| Channel::new()).collect();
    for frame in out.chunks_exact_mut(channels) {
        for (sample, state) in frame.iter_mut().zip(&mut states) {
            *sample = state.sample(&mut bits, bytes)?;
        }
        // Each channel but the last is coded as the difference to the next.
        if let [.., before, last] = frame {
            *last = last.wrapping_add(*before / 2);
        }
        for i in (0..channels - 1).rev() {
            frame[i] = frame[i + 1].wrapping_sub(frame[i]);
        }
        for sample in frame {
            *sample <<= 32 - 8 * bytes;
        }
    }
    Some(())
}
