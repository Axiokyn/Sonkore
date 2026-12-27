//! Layers I and II: samples of 32 bands, each with its number of levels and
//! its scale.

use crate::bits::{Bits, crc16};
use crate::header::{Mode, Version};
use crate::{Error, Header, invalid};
use std::sync::LazyLock;

/// The samples of the 32 bands, one row per moment, for each channel.
pub type Rows = [[[f64; 32]; 36]; 2];

/// 2·2^(-i/3). The last one is not a valid scale, but damages nothing.
static SCALES: LazyLock<[f64; 64]> = LazyLock::new(|| std::array::from_fn(|i| 2.0 * (-(i as f64) / 3.0).exp2()));

/// The bands from here up are shared by both channels.
fn shared_from(header: &Header) -> usize {
    if header.mode == Mode::Joint { 4 * (usize::from(header.joint) + 1) } else { 32 }
}

/// One of `levels` steps between -1 and 1, all the same height and one of
/// them zero.
#[inline(always)]
fn level(code: u32, levels: u32) -> f64 {
    f64::from(2 * code as i32 - (levels as i32 - 1)) / f64::from(levels)
}

/// Whether the checksum is right, or None if there isn't any. `ends`: where
/// what it protects may end.
fn check(header: &Header, frame: &[u8], ends: &[usize]) -> Option<bool> {
    let sum = u16::from_be_bytes(*frame.get(4..)?.first_chunk::<2>()?);
    header.crc.then(|| ends.iter().any(|&bits| crc16([frame[2], frame[3]], &frame[6..], bits) == sum))
}

/// The frame's bits after the header and the checksum.
fn body<'a>(header: &Header, frame: &'a [u8]) -> Result<&'a [u8], Error> {
    frame.get(if header.crc { 6 } else { 4 }..).ok_or(Error::Invalid("a frame cut short"))
}

/// Reads 12 rows. `trust` is told whether the checksum is right, and says
/// whether to go on.
pub fn layer1(header: &Header, frame: &[u8], rows: &mut Rows, trust: impl FnOnce(bool) -> bool) -> Result<(), Error> {
    let (channels, shared) = (header.channels, shared_from(header));
    let mut bits = Bits::new(body(header, frame)?);
    let mut sizes = [[0; 32]; 2];
    for band in 0..32 {
        for size in sizes.iter_mut().take(if band < shared { channels } else { 1 }) {
            size[band] = match bits.get(4) {
                0 => 0,
                15 => return invalid("a sample size that doesn't exist"),
                code => code + 1,
            };
        }
        if band >= shared {
            sizes[1][band] = sizes[0][band];
        }
    }
    // The standard counts all the sizes as if no band were shared, but there
    // are encoders that protect only those there are.
    let whole = if channels == 1 { 128 } else { 256 };
    if check(header, frame, &[whole, bits.pos]).is_some_and(|right| !trust(right)) {
        return invalid("a wrong checksum");
    }
    let mut scales = [[0.0; 32]; 2];
    for band in 0..32 {
        for ch in 0..channels {
            if sizes[ch][band] > 0 {
                scales[ch][band] = SCALES[bits.get(6) as usize];
            }
        }
    }
    for row in 0..12 {
        for band in 0..32 {
            let mut sample = 0.0;
            for ch in 0..channels {
                if ch == 0 || band < shared {
                    let size = sizes[ch][band];
                    sample = if size > 0 { level(bits.get(size), (1 << size) - 1) } else { 0.0 };
                }
                rows[ch][row][band] = sample * scales[ch][band];
            }
        }
    }
    if bits.past_the_end() { invalid("a frame cut short") } else { Ok(()) }
}

/// How many levels the samples of a band have, for each code that says it;
/// the first one, that there aren't any. (ISO/IEC 11172-3, tables B.2 and
/// 13818-3, table B.1; taken from FFmpeg's `mpegaudiodata.c`,
/// LGPL-2.1-or-later.)
struct Plan {
    /// Up to which band, and the levels.
    bands: &'static [(usize, &'static [u32])],
}

const FINE: &[u32] = &[0, 3, 7, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383, 32767, 65535];
const MIDDLE: &[u32] = &[0, 3, 5, 7, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 65535];
const COARSE: &[u32] = &[0, 3, 5, 7, 9, 15, 31, 65535];
const COARSEST: &[u32] = &[0, 3, 5, 65535];
const LOW: &[u32] = &[0, 3, 5, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383, 32767];
const LOW_HIGH: &[u32] = &[0, 3, 5, 9, 15, 31, 63, 127];
const HALF: &[u32] = &[0, 3, 5, 7, 9, 15, 31, 63, 127, 255, 511, 1023, 2047, 4095, 8191, 16383];
const HALF_HIGH: &[u32] = &[0, 3, 5, 9];

const WIDE_27: Plan = Plan { bands: &[(3, FINE), (11, MIDDLE), (23, COARSE), (27, COARSEST)] };
const WIDE_30: Plan = Plan { bands: &[(3, FINE), (11, MIDDLE), (23, COARSE), (30, COARSEST)] };
const NARROW_8: Plan = Plan { bands: &[(2, LOW), (8, LOW_HIGH)] };
const NARROW_12: Plan = Plan { bands: &[(2, LOW), (12, LOW_HIGH)] };
const LATER: Plan = Plan { bands: &[(4, HALF), (11, LOW_HIGH), (30, HALF_HIGH)] };

fn plan(header: &Header) -> &'static Plan {
    if header.version != Version::Mpeg1 {
        return &LATER;
    }
    // Free format goes with the high bit rates.
    let each = header.bitrate.map_or(u32::MAX, |bits| bits / header.channels as u32);
    match header.rate {
        48000 if each >= 56000 => &WIDE_27,
        _ if (56000..=80000).contains(&each) => &WIDE_27,
        _ if each >= 96000 => &WIDE_30,
        32000 => &NARROW_12,
        _ => &NARROW_8,
    }
}

/// Reads 36 rows; `trust` as in [`layer1`].
pub fn layer2(header: &Header, frame: &[u8], rows: &mut Rows, trust: impl FnOnce(bool) -> bool) -> Result<(), Error> {
    let plan = plan(header);
    let limit = plan.bands.last().map_or(0, |&(end, _)| end);
    let (channels, shared) = (header.channels, shared_from(header).min(limit));
    let mut bits = Bits::new(body(header, frame)?);

    let mut levels = [[0; 32]; 2];
    let mut start = 0;
    for &(end, choices) in plan.bands {
        for band in start..end {
            for levels in levels.iter_mut().take(if band < shared { channels } else { 1 }) {
                levels[band] = choices[bits.get(choices.len().ilog2()) as usize];
            }
            if band >= shared {
                levels[1][band] = levels[0][band];
            }
        }
        start = end;
    }
    let mut repeats = [[0; 32]; 2];
    for band in 0..limit {
        for ch in 0..channels {
            if levels[ch][band] > 0 {
                repeats[ch][band] = bits.get(2);
            }
        }
    }
    if check(header, frame, &[bits.pos]).is_some_and(|right| !trust(right)) {
        return invalid("a wrong checksum");
    }
    // One scale for each third of the frame.
    let mut scales = [[[0.0; 3]; 32]; 2];
    for band in 0..limit {
        for ch in 0..channels {
            if levels[ch][band] > 0 {
                let mut next = || SCALES[bits.get(6) as usize];
                let first = next();
                scales[ch][band] = match repeats[ch][band] {
                    0 => [first, next(), next()],
                    1 => [first, first, next()],
                    2 => [first; 3],
                    _ => {
                        let second = next();
                        [first, second, second]
                    }
                };
            }
        }
    }
    for (third, chunk) in (0..36).step_by(3).enumerate() {
        for band in 0..32 {
            let mut three = [0.0; 3];
            for ch in 0..channels {
                if ch == 0 || band < shared {
                    three = samples(&mut bits, levels[ch][band])?;
                }
                let scale = scales[ch][band][third / 4];
                for (i, sample) in three.into_iter().enumerate() {
                    rows[ch][chunk + i][band] = sample * scale;
                }
            }
        }
    }
    if bits.past_the_end() { invalid("a frame cut short") } else { Ok(()) }
}

/// Three samples in a row; those of few levels share one code.
#[inline(always)]
fn samples(bits: &mut Bits, levels: u32) -> Result<[f64; 3], Error> {
    let size = match levels {
        0 => return Ok([0.0; 3]),
        3 => 5,
        5 => 7,
        9 => 10,
        _ => {
            let size = levels.trailing_ones();
            return Ok(std::array::from_fn(|_| level(bits.get(size), levels)));
        }
    };
    let code = bits.get(size);
    if code >= levels * levels * levels {
        return invalid("three samples out of range");
    }
    Ok([code % levels, code / levels % levels, code / levels / levels].map(|code| level(code, levels)))
}
