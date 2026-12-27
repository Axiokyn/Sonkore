//! The DSD that WavPack 5 holds: each byte is eight samples of a channel, the
//! first in the highest bit. A block packs its bytes in one of three ways:
//! as they are, each by how often it comes after the one before ("fast"), or
//! each bit by what a filter over the ones before says of it ("high").

/// The decoder of numbers coded in as many bits as they are rare.
struct Range<'a> {
    low: u32,
    high: u32,
    value: u32,
    data: std::slice::Iter<'a, u8>,
}

impl<'a> Range<'a> {
    fn new(data: &'a [u8]) -> Option<Range<'a>> {
        let (first, rest) = data.split_first_chunk()?;
        Some(Range { low: 0, high: u32::MAX, value: u32::from_be_bytes(*first), data: rest.iter() })
    }

    /// Drops the bits that are known.
    #[inline(always)]
    fn settle(&mut self) {
        while (self.low ^ self.high) >> 24 == 0
            && let Some(&byte) = self.data.next()
        {
            self.value = self.value << 8 | u32::from(byte);
            self.high = self.high << 8 | 0xFF;
            self.low <<= 8;
        }
    }
}

/// The bytes of a block, interleaved, from the piece that has them; `None`
/// when it is damaged.
pub fn decode(piece: &[u8], crc: u32, frames: usize, channels: usize, out: &mut Vec<i32>) -> Option<()> {
    let [_, mode, data @ ..] = piece else { return None };
    out.clear();
    out.reserve(frames * channels);
    match mode {
        0 if data.len() == frames * channels => out.extend(data.iter().map(|&b| i32::from(b))),
        1 => fast(data, frames * channels, channels, out)?,
        3 => high(data, frames, channels, out)?,
        _ => return None,
    }
    let sum = out.iter().fold(u32::MAX, |sum, &byte| sum.wrapping_mul(3).wrapping_add(byte as u32));
    (sum == crc).then_some(())
}

/// How many times the bytes after each kind of byte may come, on average.
const MOST: usize = 1280;

fn fast(data: &[u8], count: usize, channels: usize, out: &mut Vec<i32>) -> Option<()> {
    let [bits, most, rest @ ..] = data else { return None };
    let mut data = rest;
    if *bits > 5 {
        return None;
    }
    // How often each byte comes, for each way the one before may end.
    let kinds = 1usize << bits;
    let mut often = Vec::with_capacity(kinds * 256);
    if *most == 0xFF {
        let (table, rest) = data.split_at_checked(kinds * 256)?;
        often.extend_from_slice(table);
        data = rest;
    } else {
        // (More than the most there is: so many zeros.)
        loop {
            let (&code, rest) = data.split_first()?;
            data = rest;
            match code {
                0 => break,
                code if code > *most => often.resize(often.len() + usize::from(code - most), 0),
                code => often.push(code),
            }
        }
        if often.len() != kinds * 256 {
            return None;
        }
    }
    if often.iter().map(|&n| usize::from(n)).sum::<usize>() > kinds * MOST {
        return None;
    }
    // For each kind: where each byte starts, and which byte is at each place.
    let mut starts = vec![0u32; kinds * 257];
    let mut places = Vec::new();
    let mut tables = Vec::with_capacity(kinds);
    for (often, starts) in often.chunks_exact(256).zip(starts.chunks_exact_mut(257)) {
        tables.push(places.len());
        for (byte, &n) in often.iter().enumerate() {
            starts[byte + 1] = starts[byte] + u32::from(n);
            places.resize(places.len() + usize::from(n), byte as u8);
        }
    }
    let mut range = Range::new(data)?;
    let mut before = [0usize; 2];
    for i in 0..count {
        let before = &mut before[i % channels];
        let starts = starts[*before * 257..].first_chunk::<257>()?;
        let total = starts[256];
        let mut step = (range.high - range.low).checked_div(total)?;
        if step == 0 {
            if let Some((next, rest)) = range.data.as_slice().split_first_chunk() {
                (range.value, range.data) = (u32::from_be_bytes(*next), rest.iter());
            }
            (range.low, range.high) = (0, u32::MAX);
            step = u32::MAX / total;
        }
        let place = range.value.wrapping_sub(range.low) / step;
        if place >= total {
            return None;
        }
        let byte = usize::from(places[tables[*before] + place as usize]);
        range.low = range.low.wrapping_add(starts[byte] * step);
        range.high = range.low.wrapping_add((starts[byte + 1] - starts[byte]) * step).wrapping_sub(1);
        range.settle();
        out.push(byte as i32);
        *before = byte & (kinds - 1);
    }
    Some(())
}

/// How likely a one is, in 1/2^16 of [`UP`]'s highest: where it goes after a
/// one, and after a zero.
const UP: i32 = 0x0100_00FE;
const DOWN: i32 = 0x0001_0000;
/// One, for the filters.
const ONE: i32 = 1 << 20;

fn likelihoods(rate: i32, speed: i32) -> [i32; 256] {
    let mut table = [0; 256];
    let (mut value, mut rate) = (0x80_8000, rate << 8);
    for _ in 0..(rate + 128) >> 8 {
        value += (DOWN - value) >> 8;
    }
    for i in 0..128 {
        table[i] = value;
        table[255 - i] = 0x0100_FFFF - value;
        if value > DOWN {
            rate += (rate * speed + 128) >> 8;
            for _ in 0..(rate + 64) >> 7 {
                value += (DOWN - value) >> 8;
            }
        }
    }
    table
}

/// What the bits of a channel so far say of the next one.
#[derive(Clone, Copy, Default)]
struct Filter {
    quick: i32,
    smooth: [i32; 3],
    slow: i32,
    slope: i32,
    factor: i32,
    value: i32,
}

impl Filter {
    #[inline(always)]
    fn guess(&self) -> i32 {
        self.quick - self.slow + (self.slope.wrapping_mul(self.factor) >> 2)
    }

    /// Takes in a bit: 0, or all ones.
    #[inline(always)]
    fn learn(&mut self, bit: i32) {
        let value = self.value + self.slope * 8;
        self.factor += (((value ^ bit) >> 31) | 1) & ((value ^ (value - self.slope * 16)) >> 31);
        self.quick += ((bit & ONE) - self.quick) >> 6;
        self.smooth[0] += ((bit & ONE) - self.smooth[0]) >> 4;
        self.smooth[1] += (self.smooth[0] - self.smooth[1]) >> 4;
        self.smooth[2] += (self.smooth[1] - self.smooth[2]) >> 4;
        let step = (self.smooth[2] - self.slow) >> 4;
        self.slow += step;
        self.slope += (step - self.slope) >> 3;
        self.value = self.guess();
    }
}

fn high(data: &[u8], frames: usize, channels: usize, out: &mut Vec<i32>) -> Option<()> {
    let [rate, 20, rest @ ..] = data else { return None };
    let mut data = rest;
    let mut table = likelihoods(i32::from(*rate), 20);
    let mut filters = [Filter::default(); 2];
    let filters = &mut filters[..channels];
    for filter in &mut *filters {
        let ([quick, a, b, c, slow, low, high], rest) = data.split_first_chunk()?;
        let level = |byte: &u8| i32::from(*byte) << 12;
        let factor = i32::from(i16::from_le_bytes([*low, *high]));
        *filter = Filter {
            quick: level(quick),
            smooth: [level(a), level(b), level(c)],
            slow: level(slow),
            factor,
            ..*filter
        };
        data = rest;
    }
    let mut range = Range::new(data)?;
    for _ in 0..frames {
        let mut bytes = [0u32; 2];
        filters.iter_mut().for_each(|f| f.value = f.guess());
        for _ in 0..8 {
            for (filter, byte) in filters.iter_mut().zip(&mut bytes) {
                let likely = &mut table[(filter.value >> 8 & 255) as usize];
                let split =
                    range.low.wrapping_add(((range.high - range.low) >> 8).wrapping_mul((*likely >> 16) as u32));
                let one = range.value <= split;
                if one {
                    range.high = split;
                } else {
                    range.low = split.wrapping_add(1);
                }
                *likely += (if one { UP } else { DOWN } - *likely) >> 8;
                if range.low > range.high {
                    return None;
                }
                range.settle();
                *byte = *byte << 1 | u32::from(one);
                filter.learn(-i32::from(one));
            }
        }
        for (filter, byte) in filters.iter_mut().zip(bytes) {
            filter.factor -= (filter.factor + 512) >> 10;
            out.push(byte as i32);
        }
    }
    Some(())
}
