//! One frame of TAK: each channel as up to eight stretches of residuals and
//! the filter that they correct, then what is common between channels.

use crate::bits::Bits;

/// Samples that a filter looks back at.
const ORDERS: [usize; 16] = [4, 8, 12, 16, 24, 32, 48, 64, 80, 96, 128, 160, 192, 224, 256, 0];
/// The kinds of `between` that a frame of many channels names.
const MANY: [u32; 4] = [1, 3, 4, 6];
/// A frame of fewer samples has them as they are.
pub const PLAIN: usize = 16;

/// A code for residuals: `bits` of them, from `escape` on one more, and from
/// `long` on as many times `step` as are said after it.
#[derive(Clone, Copy)]
pub struct Code {
    pub bits: u32,
    pub escape: u32,
    pub step: u32,
    pub long: u32,
    pub bias: u32,
}

/// From the smallest residuals to the largest, in half bits.
pub const CODES: [Code; 50] = {
    let mut codes = [Code { bits: 0, escape: 0, step: 0, long: 0, bias: 0 }; 50];
    // (The first ones do not follow the rule: they are too small for it.)
    let first = [(1, 1, 1, 3, 8), (2, 3, 1, 7, 6), (3, 5, 2, 14, 13), (3, 3, 3, 13, 24), (4, 11, 4, 28, 25)];
    let mut i = 0;
    while i < 50 {
        codes[i] = if i < first.len() {
            let (bits, escape, step, long, bias) = first[i];
            Code { bits, escape, step, long, bias }
        } else {
            let half = i as u32 / 2;
            if i % 2 == 0 {
                Code {
                    bits: half + 2,
                    escape: 11 << (half - 2),
                    step: 1 << half,
                    long: 7 << half,
                    bias: 25 << (half - 2),
                }
            } else {
                Code {
                    bits: half + 2,
                    escape: 3 << (half - 1),
                    step: 3 << (half - 1),
                    long: 13 << (half - 1),
                    bias: 3 << (half + 2),
                }
            }
        };
        i += 1;
    }
    codes
};

/// Samples that a residual's code lasts at least, and the unit that the
/// stretches of a channel are measured in.
pub fn units(rate: u32) -> (usize, usize) {
    let unit = ((rate + 511) >> 9).next_multiple_of(4) as usize;
    let finer = match rate {
        ..11025 => 3,
        11025..22050 => 2,
        22050..44100 => 1,
        _ => 0,
    };
    (unit << finer, unit << 1)
}

#[derive(Default)]
pub struct Decoder {
    /// Samples that a residual's code lasts, and a stretch's unit.
    unit: usize,
    stretch: usize,
    bits: u32,
    many: bool,
    channels: Vec<Channel>,
    /// The samples that a filter looks at, as it sees them.
    seen: Vec<i16>,
}

#[derive(Default)]
struct Channel {
    samples: Vec<i32>,
    /// How many times they were differenced.
    order: u32,
    /// Bits at the bottom that all have at zero.
    empty: u32,
}

impl Decoder {
    pub fn new(rate: u32, bits: u32, channels: usize, many: bool) -> Decoder {
        let (unit, stretch) = units(rate);
        let channels = (0..channels).map(|_| Channel::default()).collect();
        Decoder { unit, stretch, bits, many, channels, seen: Vec::new() }
    }

    /// Decodes what follows a frame's header into `out`, interleaved and
    /// left-justified; returns the bytes it had, which may be more than there
    /// are: then what came out is worth nothing.
    pub fn decode(&mut self, data: &[u8], samples: usize, out: &mut Vec<i32>) -> Option<usize> {
        let mut bits = Bits::new(data);
        let count = self.channels.len();
        for channel in &mut self.channels {
            channel.samples.clear();
            channel.samples.resize(samples, 0);
            (channel.order, channel.empty) = (0, 0);
        }
        if samples < PLAIN {
            for channel in &mut self.channels {
                channel.samples.fill_with(|| bits.signed(self.bits));
            }
        } else if self.many {
            self.channels_of_many(&mut bits)?;
        } else {
            for i in 0..count {
                self.channel(&mut bits, i)?;
            }
            if count == 2 {
                // (Stretches with their own relation: no encoder is known to
                // write them, nor what they would be like.)
                if bits.bit() {
                    return None;
                }
                let kind = bits.get(3);
                self.between(&mut bits, kind, 0, 1)?;
            }
        }
        for channel in &mut self.channels {
            add_up(&mut channel.samples, channel.order);
        }
        out.clear();
        out.resize(samples * count, 0);
        for (i, channel) in self.channels.iter().enumerate() {
            let shift = 32 - self.bits + channel.empty;
            for (out, &sample) in out[i..].iter_mut().step_by(count).zip(&channel.samples) {
                *out = sample << shift;
            }
        }
        Some(bits.used().div_ceil(8))
    }

    /// Channels in any order, each one maybe with another that it is like.
    fn channels_of_many(&mut self, bits: &mut Bits) -> Option<()> {
        let count = self.channels.len();
        if !bits.bit() {
            return (0..count).try_for_each(|i| self.channel(bits, i));
        }
        let steps = bits.get(4) as usize + 1;
        if steps > count {
            return None;
        }
        // (Everything that says how they go is before the first of them.)
        let mut plan = [(0, None); 16];
        let mut known = 0u32;
        for step in &mut plan[..steps] {
            let own = bits.get(4) as usize;
            if own >= count || known >> own & 1 != 0 {
                return None;
            }
            let mut other = None;
            if bits.bit() {
                let kind = bits.get(2) as usize;
                let with = bits.get(4) as usize;
                let first = kind == 1;
                if with >= count || with == own || (known >> with & 1 != 0) == first {
                    return None;
                }
                known |= 1 << with;
                other = Some((kind, with));
            }
            known |= 1 << own;
            *step = (own, other);
        }
        for &(own, other) in &plan[..steps] {
            if let Some((1, with)) = other {
                self.channel(bits, with)?;
            }
            self.channel(bits, own)?;
            if let Some((kind, with)) = other {
                self.between(bits, MANY[kind], with, own)?;
            }
        }
        Some(())
    }

    fn channel(&mut self, bits: &mut Bits, index: usize) -> Option<()> {
        let mut samples = std::mem::take(&mut self.channels[index].samples);
        let empty = small(bits);
        if empty >= self.bits {
            return None;
        }
        samples[0] = bits.signed(self.bits - empty);
        let order = bits.get(2);
        let count = bits.get(3) as usize + 1;
        let mut ends = [samples.len(); 8];
        let mut at = 1;
        for end in &mut ends[..count - 1] {
            *end = 1 + bits.get(6) as usize * self.stretch;
            if *end <= at || *end >= samples.len() {
                return None;
            }
            at = *end;
        }
        let (mut at, mut before) = (1, 0);
        for &end in &ends[..count] {
            self.stretch(bits, &mut samples[..end], at, before)?;
            (before, at) = (end - at, end);
        }
        self.channels[index] = Channel { samples, order, empty };
        Some(())
    }

    /// The samples from `at` to the end, after a stretch of `before`.
    fn stretch(&mut self, bits: &mut Bits, samples: &mut [i32], at: usize, before: usize) -> Option<()> {
        if !bits.bit() {
            return self.residuals(bits, &mut samples[at..]);
        }
        let order = ORDERS[bits.get(4) as usize];
        // What the filter looks at first: the stretch before, or samples
        // coded without it.
        let mut from = at;
        if before > 0 && bits.bit() {
            if order > before {
                return None;
            }
            from -= order;
        } else {
            let start = samples.get_mut(at..at + order)?;
            let order = bits.get(2);
            if order > 2 {
                return None;
            }
            self.residuals(bits, start)?;
            add_up(start, order);
        }
        let filter = Filter::read(bits, order)?;
        self.residuals(bits, &mut samples[from + order..])?;
        filter.run(&mut samples[from..], &mut self.seen);
        Some(())
    }

    fn residuals(&self, bits: &mut Bits, out: &mut [i32]) -> Option<()> {
        if !bits.bit() {
            let code = bits.get(6);
            return residuals(bits, code as i32, out);
        }
        // Pieces of a unit, the last one of half to one and a half.
        let (mut pieces, rest) = (out.len() / self.unit, out.len() % self.unit);
        if rest >= self.unit / 2 {
            pieces += 1;
        }
        if !(2..=128).contains(&pieces) {
            return None;
        }
        let mut codes = [0i32; 128];
        codes[0] = bits.get(6) as i32;
        for i in 1..pieces {
            let zeros = (bits.zeros(6)) as i32;
            codes[i] = match zeros {
                0 => codes[i - 1],
                1 => codes[i - 1] - 1,
                2 => codes[i - 1] + 1,
                3..=5 if bits.bit() => codes[i - 1] - (zeros - 1),
                3..=5 => codes[i - 1] + (zeros - 1),
                _ => bits.get(6) as i32,
            };
        }
        let (whole, last) = out.split_at_mut((pieces - 1) * self.unit);
        for (piece, &code) in whole.chunks_exact_mut(self.unit).zip(&codes) {
            residuals(bits, code, piece)?;
        }
        residuals(bits, codes[pieces - 1], last)
    }

    /// Undoes what `one` and `two` were coded with of each other.
    fn between(&mut self, bits: &mut Bits, kind: u32, one: usize, two: usize) -> Option<()> {
        let [one, two] = self.channels.get_disjoint_mut([one, two]).ok()?;
        let (one, two) = (&mut one.samples[1..], &mut two.samples[1..]);
        match kind {
            0 => {}
            // The second one is a difference, or the first one, or both are:
            // the difference and the middle.
            1 => two.iter_mut().zip(one).for_each(|(b, a)| *b = b.wrapping_add(*a)),
            2 => one.iter_mut().zip(two).for_each(|(a, b)| *a = b.wrapping_sub(*a)),
            3 => {
                for (a, b) in one.iter_mut().zip(two) {
                    *a = a.wrapping_sub(*b >> 1);
                    *b = b.wrapping_add(*a);
                }
            }
            // One of them, from a part of the other.
            4 | 5 => {
                let (part, whole) = if kind == 4 { (two, one) } else { (one, two) };
                let shift = small(bits);
                let factor = bits.signed(10);
                for (a, b) in part.iter_mut().zip(whole) {
                    let near = (factor.wrapping_mul(*b >> shift).wrapping_add(128) >> 8) << shift;
                    *a = near.wrapping_sub(*a);
                }
            }
            // Or from several samples of the other, around it.
            _ => {
                let (part, whole) = if kind == 6 { (two, one) } else { (one, two) };
                if part.len() < 256 {
                    return None;
                }
                let shift = small(bits);
                let order = 8 << u32::from(bits.bit());
                let (first, last) = (bits.bit(), bits.bit());
                let mut weights = [0i16; 16];
                let mut width = 0;
                for (i, weight) in weights[..order].iter_mut().enumerate() {
                    if i % 4 == 0 {
                        width = 14 - bits.get(3);
                    }
                    *weight = bits.signed(width) as i16;
                }
                // (Where it would look out of the frame, the sum may do.)
                let half = order / 2;
                let end = part.len() - (half - 1);
                let sum = |part: &mut [i32], whole: &[i32]| {
                    part.iter_mut().zip(whole).for_each(|(a, b)| *a = a.wrapping_add(*b));
                };
                if first {
                    sum(&mut part[..half], &whole[..half]);
                }
                if last {
                    sum(&mut part[end..], &whole[end..]);
                }
                self.seen.clear();
                self.seen.extend(whole.iter().map(|&b| (b >> shift) as i16));
                for (a, seen) in part[half..end].iter_mut().zip(self.seen.windows(order)) {
                    let near = dot(seen, &weights[..order]).wrapping_add(1 << 9) >> 10;
                    *a = (near.clamp(-8192, 8191) << shift).wrapping_sub(*a);
                }
            }
        }
        Some(())
    }
}

/// Zero, or a number from 1 to 16.
fn small(bits: &mut Bits) -> u32 {
    if bits.bit() { bits.get(4) + 1 } else { 0 }
}

/// Undoes differences of up to three orders. Each one starts at its own
/// sample.
fn add_up(samples: &mut [i32], order: u32) {
    if order == 0 || samples.is_empty() {
        return;
    }
    let (mut value, mut slope, mut bend) = (samples[0], 0i32, 0i32);
    let mut from = 1;
    if order > 1 && samples.len() > 1 {
        slope = samples[1];
        value = value.wrapping_add(slope);
        samples[1] = value;
        from = 2;
    }
    for sample in &mut samples[from..] {
        let mut step = *sample;
        if order > 2 {
            bend = bend.wrapping_add(step);
            step = bend;
        }
        if order > 1 {
            slope = slope.wrapping_add(step);
            step = slope;
        }
        value = value.wrapping_add(step);
        *sample = value;
    }
}

fn residuals(bits: &mut Bits, code: i32, out: &mut [i32]) -> Option<()> {
    if code == 0 {
        out.fill(0);
        return Some(());
    }
    let code = *CODES.get(usize::try_from(code - 1).ok()?)?;
    let mask = (1u32 << code.bits) - 1;
    for out in out {
        // (56 bits: more than what is looked at here.)
        bits.load();
        let held = bits.peek();
        let mut x = held as u32 & mask;
        let mut used = code.bits;
        if x >= code.escape {
            used += 1;
            if held >> code.bits & 1 != 0 {
                x |= 1 << code.bits;
                if x < code.long {
                    x -= code.escape;
                } else {
                    let zeros = (held >> used | 1 << 9).trailing_zeros();
                    used += (zeros + 1).min(9);
                    if zeros < 9 {
                        x = x + code.step * zeros - code.escape;
                    } else {
                        bits.drop(used);
                        used = 0;
                        let mut width = bits.get(3);
                        if width == 7 {
                            width += bits.get(5);
                        }
                        if width > 29 {
                            return None;
                        }
                        if width > 0 {
                            x = x.wrapping_add(code.step.wrapping_mul(bits.get(width) + 1));
                        }
                        x = x.wrapping_add(code.bias);
                    }
                }
            }
        }
        bits.drop(used);
        *out = (x >> 1) as i32 ^ -((x & 1) as i32);
    }
    Some(())
}

/// A linear prediction with weights of 16 bits.
pub struct Filter {
    /// For the oldest sample first.
    pub weights: Vec<i16>,
    /// Bits after the point.
    pub point: u32,
    /// Bits of a sample that it does not look at.
    pub shift: u32,
}

impl Filter {
    fn read(bits: &mut Bits, order: usize) -> Option<Filter> {
        let shift = small(bits);
        let width = bits.get(1) + 6;
        let mut point = 10;
        if bits.bit() {
            point -= bits.get(3) + 1;
            if point < 3 {
                return None;
            }
        }
        // How much each sample more adds to the prediction.
        let mut parts = [0i32; 256];
        parts[0] = bits.signed(10);
        parts[1] = bits.signed(10);
        parts[2] = bits.signed(width) << (10 - width);
        parts[3] = bits.signed(width) << (10 - width);
        if order > 4 {
            let most = width - bits.get(1);
            let mut own = 0;
            for (i, part) in parts[..order].iter_mut().enumerate().skip(4) {
                if i % 4 == 0 {
                    own = most - bits.get(2);
                }
                *part = bits.signed(own) << (10 - width);
            }
        }
        Some(Filter { weights: weights(&parts[..order], point), point, shift })
    }

    /// Turns the residuals after the first samples into samples. (And
    /// samples into residuals, given the samples in `seen`: see `encode`.)
    fn run(&self, samples: &mut [i32], seen: &mut Vec<i16>) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has it.
            return unsafe { self.run_avx2(samples, seen) };
        }
        self.run_any(samples, seen);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn run_avx2(&self, samples: &mut [i32], seen: &mut Vec<i16>) {
        self.run_any(samples, seen);
    }

    #[inline(always)]
    fn run_any(&self, samples: &mut [i32], seen: &mut Vec<i16>) {
        let order = self.weights.len();
        let (first, rest) = samples.split_at_mut(order);
        seen.clear();
        seen.extend(first.iter().map(|&s| (s >> self.shift) as i16));
        seen.resize(order + rest.len(), 0);
        for (i, sample) in rest.iter_mut().enumerate() {
            *sample = self.near(&seen[i..i + order]).wrapping_sub(*sample);
            seen[i + order] = (*sample >> self.shift) as i16;
        }
    }

    /// What the next sample should be near of.
    #[inline(always)]
    pub fn near(&self, seen: &[i16]) -> i32 {
        let sum = dot(seen, &self.weights).wrapping_add(1 << (self.point - 1));
        (sum >> self.point).clamp(-8192, 8191) << self.shift
    }
}

/// The weights that a filter's steps make together.
pub fn weights(parts: &[i32], point: u32) -> Vec<i16> {
    let mut sum = [0i32; 256];
    let step = |part: i32, other: i32| part.wrapping_mul(other).wrapping_add(256) >> 9;
    for (i, &part) in parts.iter().enumerate() {
        for j in 0..i.div_ceil(2) {
            let (low, high) = (sum[j], sum[i - 1 - j]);
            sum[i - 1 - j] = high.wrapping_add(step(part, low));
            sum[j] = low.wrapping_add(step(part, high));
        }
        sum[i] = part * 64;
    }
    let shift = 15 - point;
    let whole = |sum: i32| (sum.wrapping_add(1 << (shift - 1)) >> shift).wrapping_neg() as i16;
    sum[..parts.len()].iter().rev().map(|&s| whole(s)).collect()
}

#[inline(always)]
fn dot(a: &[i16], b: &[i16]) -> i32 {
    let sum = |total: i32, (&a, &b): (&i16, &i16)| total.wrapping_add(i32::from(a) * i32::from(b));
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<16>(), b.as_chunks::<16>());
    let mut lanes = [0i32; 8];
    for (a, b) in a.iter().zip(b) {
        for (i, lane) in lanes.iter_mut().enumerate() {
            let pair = i32::from(a[2 * i]) * i32::from(b[2 * i]);
            *lane = lane.wrapping_add(pair).wrapping_add(i32::from(a[2 * i + 1]) * i32::from(b[2 * i + 1]));
        }
    }
    a_rest.iter().zip(b_rest).fold(lanes.iter().fold(0, |t, &l| i32::wrapping_add(t, l)), sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table as it is known, to be sure of the rule.
    #[test]
    fn the_codes_grow_as_they_should() {
        let code = |i: usize| {
            let c = CODES[i - 1];
            (c.bits, c.escape, c.step, c.long, c.bias)
        };
        assert_eq!(code(6), (4, 6, 6, 0x1A, 0x30));
        assert_eq!(code(7), (5, 0x16, 8, 0x38, 0x32));
        assert_eq!(code(8), (5, 0xC, 0xC, 0x34, 0x60));
        assert_eq!(code(25), (0xE, 0x2C00, 0x1000, 0x7000, 0x6400));
        assert_eq!(code(49), (0x1A, 0x2C0_0000, 0x100_0000, 0x700_0000, 0x640_0000));
        assert_eq!(code(50), (0x1A, 0x180_0000, 0x180_0000, 0x680_0000, 0xC00_0000));
    }
}
