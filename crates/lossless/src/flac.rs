//! FLAC (RFC 9639): one frame at a time, wherever it comes from. The file of
//! its own is in `flac/file.rs`; Ogg, Matroska and MP4 carry the same frames
//! as packets.

mod file;

use crate::bits::HighBits;
pub(crate) use file::open;

/// What the STREAMINFO block says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    /// Shortest and longest block, in frames.
    pub blocks: [u32; 2],
    /// The longest frame in bytes; 0 when it does not say.
    pub largest: u32,
    pub rate: u32,
    pub channels: usize,
    pub bits: u32,
    /// 0 when it does not say.
    pub frames: u64,
    pub md5: [u8; 16],
}

impl StreamInfo {
    /// The body of the block (34 bytes).
    pub fn parse(body: &[u8]) -> Option<StreamInfo> {
        let mut bits = HighBits::new(body.get(..34)?);
        let blocks = [bits.get(16) as u32, bits.get(16) as u32];
        bits.get(24);
        let largest = bits.get(24) as u32;
        let rate = bits.get(20) as u32;
        let channels = bits.get(3) as usize + 1;
        let depth = bits.get(5) as u32 + 1;
        let frames = bits.get(36);
        let md5 = std::array::from_fn(|i| body[18 + i]);
        Some(StreamInfo { blocks, largest, rate, channels, bits: depth, frames, md5 })
    }
}

/// How the two channels of a pair were stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pair {
    Apart,
    LeftSide,
    SideRight,
    MidSide,
}

#[derive(Clone, Copy, Debug)]
pub struct Header {
    /// Frames of sound in it.
    pub block: usize,
    /// None: the one of STREAMINFO.
    pub rate: Option<u32>,
    pub channels: usize,
    pair: Pair,
    pub bits: Option<u32>,
    /// The first of its frames of sound.
    pub start: u64,
    /// Bytes of this header.
    len: usize,
}

impl Header {
    /// None when these bytes are not the start of a frame.
    pub fn parse(data: &[u8], info: &StreamInfo) -> Option<Header> {
        let [0xFF, second @ (0xF8 | 0xF9), third, fourth, ..] = *data else { return None };
        let mut at = 4;
        let mut number = u64::from(*data.get(at)?);
        at += 1;
        // Coded like UTF-8, up to 36 bits.
        let more = match number.leading_zeros() - 56 {
            _ if number == 0xFF => return None,
            _ if number < 0x80 => 0,
            _ => (number as u8).leading_ones(),
        };
        if more > 0 {
            if !(2..=7).contains(&more) {
                return None;
            }
            number &= 0x7F >> more;
            for _ in 1..more {
                let byte = *data.get(at)?;
                if byte & 0xC0 != 0x80 {
                    return None;
                }
                number = number << 6 | u64::from(byte & 0x3F);
                at += 1;
            }
        }
        let mut read = |bytes: usize| {
            let value = data.get(at..at + bytes)?.iter().fold(0, |v, &b| v << 8 | u32::from(b));
            at += bytes;
            Some(value)
        };
        let block = match third >> 4 {
            0 => return None,
            1 => 192,
            n @ 2..=5 => 576 << (n - 2),
            6 => read(1)? as usize + 1,
            7 => read(2)? as usize + 1,
            n => 256 << (n - 8),
        };
        let rate = match third & 15 {
            0 => None,
            n @ 1..=11 => Some(
                [88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000]
                    [usize::from(n) - 1],
            ),
            12 => Some(read(1)? * 1000),
            13 => Some(read(2)?),
            14 => Some(read(2)? * 10),
            _ => return None,
        };
        let (channels, pair) = match fourth >> 4 {
            n @ 0..=7 => (usize::from(n) + 1, Pair::Apart),
            8 => (2, Pair::LeftSide),
            9 => (2, Pair::SideRight),
            10 => (2, Pair::MidSide),
            _ => return None,
        };
        let bits = match fourth >> 1 & 7 {
            0 => None,
            3 => return None,
            n => Some([8, 12, 0, 16, 20, 24, 32][usize::from(n) - 1]),
        };
        if fourth & 1 != 0 || rate == Some(0) || *data.get(at)? != crc8(&data[..at]) {
            return None;
        }
        // The number is of the frame, or of its first frame of sound when the
        // blocks have several lengths (which old encoders did not flag).
        let start = if second & 1 != 0 || info.blocks[0] != info.blocks[1] {
            number
        } else {
            number * u64::from(info.blocks[1])
        };
        Some(Header { block, rate, channels, pair, bits, start, len: at + 1 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// The data ends before the frame does.
    Short,
    Damaged,
}

/// What a frame held.
#[derive(Clone, Copy, Debug)]
pub struct Decoded {
    pub header: Header,
    /// Its length.
    pub bytes: usize,
}

pub struct Decoder {
    info: StreamInfo,
    residual: Vec<i32>,
    channels: Vec<Vec<i32>>,
    /// The difference of two channels of 32 bits takes 33.
    side: Vec<i64>,
}

impl Decoder {
    pub fn new(info: StreamInfo) -> Decoder {
        Decoder { info, residual: Vec::new(), channels: Vec::new(), side: Vec::new() }
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Decodes the frame at the start of `data`, adding its samples to `out`:
    /// interleaved, s32, left-justified. Nothing is added when it is damaged.
    pub fn decode(&mut self, data: &[u8], out: &mut Vec<i32>) -> Result<Decoded, Bad> {
        let missing = if data.len() < 16 { Bad::Short } else { Bad::Damaged };
        let header = Header::parse(data, &self.info).ok_or(missing)?;
        let depth = header.bits.unwrap_or(self.info.bits);
        if !(4..=32).contains(&depth) {
            return Err(Bad::Damaged);
        }
        let mut bits = HighBits::new(&data[header.len..]);
        self.residual.resize(header.block, 0);
        if self.channels.len() < header.channels {
            self.channels.resize(header.channels, Vec::new());
        }
        let side_at = match header.pair {
            Pair::Apart => None,
            Pair::LeftSide | Pair::MidSide => Some(1),
            Pair::SideRight => Some(0),
        };
        let wide = depth == 32 && side_at.is_some();
        for (c, channel) in self.channels[..header.channels].iter_mut().enumerate() {
            let depth = depth + u32::from(side_at == Some(c));
            let read = if depth == 33 {
                self.side.resize(header.block, 0);
                subframe(&mut bits, depth, &mut self.residual, &mut self.side)
            } else {
                channel.resize(header.block, 0);
                subframe(&mut bits, depth, &mut self.residual, channel)
            };
            if read.is_none() {
                return Err(if bits.past_end() { Bad::Short } else { Bad::Damaged });
            }
        }
        bits.align();
        let end = header.len + bits.position() / 8;
        let Some(&[high, low]) = data.get(end..end + 2) else { return Err(Bad::Short) };
        if crc16(&data[..end]) != u16::from_be_bytes([high, low]) {
            return Err(Bad::Damaged);
        }
        if wide {
            self.join_wide(&header);
        } else {
            self.join(&header);
        }
        let up = 32 - depth;
        let block = header.block;
        match &self.channels[..header.channels] {
            [one] => out.extend(one[..block].iter().map(|&s| s << up)),
            [left, right] => {
                out.extend(left[..block].iter().zip(&right[..block]).flat_map(|(&l, &r)| [l << up, r << up]));
            }
            many => {
                let from = out.len();
                out.resize(from + block * many.len(), 0);
                for (c, channel) in many.iter().enumerate() {
                    for (out, &s) in out[from..].iter_mut().skip(c).step_by(many.len()).zip(channel) {
                        *out = s << up;
                    }
                }
            }
        }
        Ok(Decoded { header, bytes: end + 2 })
    }

    fn join(&mut self, header: &Header) {
        let [a, b, ..] = &mut self.channels[..] else { return };
        let pairs = a[..header.block].iter_mut().zip(&mut b[..header.block]);
        match header.pair {
            Pair::Apart => {}
            Pair::LeftSide => pairs.for_each(|(left, side)| *side = left.wrapping_sub(*side)),
            Pair::SideRight => pairs.for_each(|(side, right)| *side = side.wrapping_add(*right)),
            Pair::MidSide => pairs.for_each(|(a, b)| {
                // The side's lowest bit is the one the mean lost.
                let (mid, side) = (*a, *b);
                let both = mid.wrapping_shl(1) | side & 1;
                *a = both.wrapping_add(side) >> 1;
                *b = both.wrapping_sub(side) >> 1;
            }),
        }
    }

    fn join_wide(&mut self, header: &Header) {
        let [a, b, ..] = &mut self.channels[..] else { return };
        // (Only the channel that is not the side was filled.)
        a.resize(header.block, 0);
        b.resize(header.block, 0);
        for ((a, b), &side) in a.iter_mut().zip(b).zip(&self.side) {
            match header.pair {
                Pair::Apart => {}
                Pair::LeftSide => *b = (i64::from(*a) - side) as i32,
                Pair::SideRight => *a = (i64::from(*b) + side) as i32,
                Pair::MidSide => {
                    let both = i64::from(*a) << 1 | side & 1;
                    *a = ((both + side) >> 1) as i32;
                    *b = ((both - side) >> 1) as i32;
                }
            }
        }
    }
}

/// A sample while it is decoded: i32, or i64 for the 33 bits of a difference.
trait Sample: Copy {
    fn from_wide(value: i64) -> Self;
    fn wide(self) -> i64;
}
impl Sample for i32 {
    #[inline(always)]
    fn from_wide(value: i64) -> i32 {
        value as i32
    }
    #[inline(always)]
    fn wide(self) -> i64 {
        i64::from(self)
    }
}
impl Sample for i64 {
    #[inline(always)]
    fn from_wide(value: i64) -> i64 {
        value
    }
    #[inline(always)]
    fn wide(self) -> i64 {
        self
    }
}

/// One channel. None when it makes no sense or the data ends.
fn subframe<S: Sample>(bits: &mut HighBits, depth: u32, residual: &mut [i32], out: &mut [S]) -> Option<()> {
    if bits.get(1) != 0 {
        return None;
    }
    let kind = bits.get(6) as usize;
    // Zeros at the end of every sample, left out.
    let wasted = if bits.get(1) != 0 { bits.zeros()? + 1 } else { 0 };
    let depth = depth.checked_sub(wasted).filter(|&d| d > 0)?;
    match kind {
        0 => out.fill(S::from_wide(bits.signed(depth))),
        1 => out.iter_mut().for_each(|s| *s = S::from_wide(bits.signed(depth))),
        8..=12 | 32..=63 => {
            let order = if kind < 32 { kind - 8 } else { kind - 31 };
            if order > out.len() {
                return None;
            }
            for s in &mut out[..order] {
                *s = S::from_wide(bits.signed(depth));
            }
            let mut coefs = [0i32; 32];
            let (mut shift, mut precision) = (0, 4);
            if kind < 32 {
                let fixed: [&[i32]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
                coefs[..order].copy_from_slice(fixed[order]);
            } else {
                precision = bits.get(4) as u32 + 1;
                shift = bits.signed(5);
                if precision == 16 || shift < 0 {
                    return None;
                }
                for c in &mut coefs[..order] {
                    *c = bits.signed(precision) as i32;
                }
            }
            rice(bits, order, residual)?;
            // (The sum of the products fits in 32 bits.)
            let narrow = depth + precision + order.next_power_of_two().trailing_zeros() <= 32;
            predict_by(order, &coefs, shift as u32, narrow, residual, out);
        }
        _ => return None,
    }
    if bits.past_end() {
        return None;
    }
    if wasted > 0 {
        out.iter_mut().for_each(|s| *s = S::from_wide(s.wide() << wasted));
    }
    Some(())
}

/// The residual, in partitions of Rice codes, past the first `order` samples.
fn rice(bits: &mut HighBits, order: usize, residual: &mut [i32]) -> Option<()> {
    let wide = match bits.get(2) {
        0 => 4,
        1 => 5,
        _ => return None,
    };
    let parts = bits.get(4) as u32;
    let length = residual.len() >> parts;
    if length << parts != residual.len() || length < order {
        return None;
    }
    let mut from = order;
    for part in 1..=1usize << parts {
        let to = part * length;
        let part = &mut residual[from..to];
        from = to;
        let k = bits.get(wide) as u32;
        if k == (1 << wide) - 1 {
            // Not coded: so many bits each.
            match bits.get(5) as u32 {
                0 => part.fill(0),
                n => part.iter_mut().for_each(|r| *r = bits.signed(n) as i32),
            }
        } else {
            for r in part {
                bits.load();
                let held = bits.peek();
                let zeros = held.leading_zeros();
                let code = if zeros + 1 + k <= 56 {
                    // (Two shifts each: neither may be by 64.)
                    let low = (held << zeros << 1) >> 1 >> (63 - k);
                    bits.drop(zeros + 1 + k);
                    zeros << k | low as u32
                } else {
                    // (Real ones are below 2^32; these can only be damage.)
                    let zeros = bits.zeros()?;
                    zeros.wrapping_shl(k) | bits.get(k) as u32
                };
                *r = (code >> 1) as i32 ^ -((code & 1) as i32);
            }
        }
        if bits.past_end() {
            return None;
        }
    }
    Some(())
}

fn predict_by<S: Sample>(order: usize, coefs: &[i32; 32], shift: u32, narrow: bool, residual: &[i32], out: &mut [S]) {
    #[cfg(target_arch = "x86_64")]
    if order > 4 && is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has it.
        return unsafe { predict_fast(order, coefs, shift, narrow, residual, out) };
    }
    predict_order(order, coefs, shift, narrow, residual, out);
}

/// The same, in eights or fours.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn predict_fast<S: Sample>(order: usize, coefs: &[i32; 32], shift: u32, narrow: bool, residual: &[i32], out: &mut [S]) {
    predict_order(order, coefs, shift, narrow, residual, out);
}

#[inline(always)]
fn predict_order<S: Sample>(
    order: usize,
    coefs: &[i32; 32],
    shift: u32,
    narrow: bool,
    residual: &[i32],
    out: &mut [S],
) {
    macro_rules! orders {
        ($($n:literal)*) => {
            match order {
                0 => out.iter_mut().zip(residual).for_each(|(s, &r)| *s = S::from_wide(i64::from(r))),
                $($n => predict::<$n, S>(coefs, shift, narrow, residual, out),)*
                _ => {}
            }
        };
    }
    orders!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);
}

/// Each sample is what the `N` before it foretell, plus its residual.
#[inline(always)]
fn predict<const N: usize, S: Sample>(coefs: &[i32; 32], shift: u32, narrow: bool, residual: &[i32], out: &mut [S]) {
    // The oldest first, as the samples are.
    let coefs: [i32; N] = std::array::from_fn(|i| coefs[N - 1 - i]);
    for (n, &r) in residual.iter().enumerate().skip(N) {
        let (before, now) = out.split_at_mut(n);
        let (Some(last), Some(now)) = (before.last_chunk::<N>(), now.first_mut()) else { return };
        let foretold = if narrow {
            let mut sum = 0i32;
            for (c, s) in coefs.iter().zip(last) {
                sum = sum.wrapping_add(c.wrapping_mul(s.wide() as i32));
            }
            i64::from(sum >> shift)
        } else {
            let mut sum = 0i64;
            for (c, s) in coefs.iter().zip(last) {
                sum += i64::from(*c) * s.wide();
            }
            sum >> shift
        };
        *now = S::from_wide(foretold + i64::from(r));
    }
}

fn crc8(bytes: &[u8]) -> u8 {
    const TABLE: [u8; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut value = i as u8;
            let mut bit = 0;
            while bit < 8 {
                value = value << 1 ^ if value & 0x80 != 0 { 0x07 } else { 0 };
                bit += 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    bytes.iter().fold(0, |crc, &b| TABLE[usize::from(crc ^ b)])
}

fn crc16(bytes: &[u8]) -> u16 {
    /// TABLES[n][b]: what byte `b` amounts to with `n` more after it.
    const TABLES: [[u16; 256]; 8] = {
        let mut tables = [[0; 256]; 8];
        let mut i = 0;
        while i < 256 {
            let mut value = (i as u16) << 8;
            let mut bit = 0;
            while bit < 8 {
                value = value << 1 ^ if value & 0x8000 != 0 { 0x8005 } else { 0 };
                bit += 1;
            }
            tables[0][i] = value;
            i += 1;
        }
        let mut table = 1;
        while table < 8 {
            let mut i = 0;
            while i < 256 {
                let before: u16 = tables[table - 1][i];
                tables[table][i] = before << 8 ^ tables[0][(before >> 8) as usize];
                i += 1;
            }
            table += 1;
        }
        tables
    };
    let mut crc = 0u16;
    let (eights, rest) = bytes.as_chunks::<8>();
    for b in eights {
        crc = TABLES[7][usize::from(b[0] ^ (crc >> 8) as u8)]
            ^ TABLES[6][usize::from(b[1] ^ crc as u8)]
            ^ TABLES[5][usize::from(b[2])]
            ^ TABLES[4][usize::from(b[3])]
            ^ TABLES[3][usize::from(b[4])]
            ^ TABLES[2][usize::from(b[5])]
            ^ TABLES[1][usize::from(b[6])]
            ^ TABLES[0][usize::from(b[7])];
    }
    rest.iter().fold(crc, |crc, &b| crc << 8 ^ TABLES[0][usize::from((crc >> 8) as u8 ^ b)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksums_known_values() {
        // (CRC-8/SMBUS and CRC-16/UMTS.)
        assert_eq!(crc8(b"123456789"), 0xF4);
        assert_eq!(crc16(b"123456789"), 0xFEE8);
        let bytes: Vec<u8> = (0..99u32).map(|i| (i * 7) as u8).collect();
        let plain = bytes.iter().fold(0u16, |crc, &b| {
            (0..8).fold(crc ^ u16::from(b) << 8, |c, _| c << 1 ^ if c & 0x8000 != 0 { 0x8005 } else { 0 })
        });
        assert_eq!(crc16(&bytes), plain);
    }
}
