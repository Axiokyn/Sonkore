//! The filters that predict each sample of WMA Lossless from those before.
//! They learn from the signs of what they missed, in integers that wrap
//! around, so every step has to be done exactly as the encoder did it.

use crate::Error;
use crate::bits::Bits;
use crate::tiles::CHANNELS;

/// The longest filter.
const LONGEST: usize = 256;
/// The most filters that a channel has, one after another.
pub const FILTERS: usize = 8;

/// Samples and coefficients, for the streams of up to 16 bits and for the
/// others.
pub trait Sample: Copy + Default {
    fn new(value: i32) -> Self;
    fn times(self, by: i16) -> i32;
    #[inline(always)]
    fn dot(weights: &[i16], before: &[Self]) -> i32 {
        let mut sum = 0i32;
        for (weight, before) in weights.iter().zip(before) {
            sum = sum.wrapping_add(before.times(*weight));
        }
        sum
    }
}

impl Sample for i16 {
    #[inline(always)]
    fn new(value: i32) -> i16 {
        value as i16
    }
    #[inline(always)]
    fn times(self, by: i16) -> i32 {
        i32::from(self) * i32::from(by)
    }
}

impl Sample for i32 {
    #[inline(always)]
    fn new(value: i32) -> i32 {
        value
    }
    #[inline(always)]
    fn times(self, by: i16) -> i32 {
        self.wrapping_mul(i32::from(by))
    }
}

/// How much a filter keeps: enough not to move it often.
const KEPT: usize = 4 * LONGEST;

/// A filter over the samples before, which are kept from the last one back.
pub struct Filter<T> {
    order: usize,
    shift: u32,
    weights: [i16; LONGEST],
    before: [T; KEPT],
    /// The sign of each, for how much a weight has to change.
    steps: [i16; KEPT],
    newest: usize,
    /// Where the last one would be if there were only room for twice the
    /// order, as in the encoder: see [`Filter::speed`].
    place: usize,
}

impl<T: Sample> Filter<T> {
    pub fn new() -> Filter<T> {
        Filter {
            order: 8,
            shift: 0,
            weights: [0; LONGEST],
            before: [T::default(); KEPT],
            steps: [0; KEPT],
            newest: 0,
            place: 0,
        }
    }

    /// Restores a sample from what the filter missed.
    #[inline(always)]
    fn restore(&mut self, missed: i32, speed: i16, range: i32) -> i32 {
        let order = self.order;
        let weights = &mut self.weights[..order];
        let sum = T::dot(weights, &self.before[self.newest..self.newest + order]);
        let sum = sum.wrapping_add((1 << self.shift) >> 1);
        let sign = missed.signum() as i16;
        for (weight, &step) in weights.iter_mut().zip(&self.steps[self.newest..self.newest + order]) {
            *weight = weight.wrapping_add(step.wrapping_mul(sign));
        }
        let sample = missed.wrapping_add(sum >> self.shift);
        if self.newest == 0 {
            self.newest = KEPT - order;
            self.before.copy_within(..order, self.newest);
            self.steps.copy_within(..order, self.newest);
        }
        self.newest -= 1;
        self.place = if self.place == 0 { order } else { self.place } - 1;
        self.before[self.newest] = T::new(sample.clamp(-range, range - 1));
        self.steps[self.newest] = sample.signum() as i16 * speed;
        // The older they are, the less they count.
        self.steps[self.newest + (order >> 4)] >>= 2;
        self.steps[self.newest + (order >> 3)] >>= 1;
        sample
    }

    /// Changes how fast it learns. The encoders before the third version
    /// forgot that what is in use does not start at the first place, so only
    /// what had been written since the last time it was moved changed.
    fn speed(&mut self, faster: bool, right: bool) {
        let count = if right { self.order } else { self.order - self.place };
        for step in &mut self.steps[self.newest..][..count] {
            *step = if faster { step.wrapping_mul(2) } else { *step / 2 };
        }
    }

    fn clear(&mut self) {
        self.weights.fill(0);
        self.before.fill(T::default());
        self.steps.fill(0);
        self.newest = KEPT - self.order;
        self.place = self.order;
    }
}

/// The filters of a channel.
pub struct Chain<T> {
    filters: Vec<Filter<T>>,
    count: usize,
    fast: bool,
}

impl<T: Sample> Chain<T> {
    pub fn new() -> Chain<T> {
        Chain { filters: (0..FILTERS).map(|_| Filter::new()).collect(), count: 0, fast: false }
    }

    pub fn read(&mut self, bits: &mut Bits, weights: bool) -> Result<(), Error> {
        self.count = bits.get(3) as usize + 1;
        let filters = &mut self.filters[..self.count];
        for filter in &mut *filters {
            filter.order = (bits.get(7) as usize + 1) * 8;
            if filter.order > LONGEST {
                self.count = 0;
                return Err(Error::Invalid("WMA Lossless with a filter too long"));
            }
            filter.clear();
        }
        for filter in &mut *filters {
            filter.shift = bits.get(4);
        }
        if weights {
            for filter in filters {
                let count = bits.get(filter.order.next_power_of_two().ilog2()) as usize + 1;
                let length = bits.get((filter.shift + 1).next_power_of_two().ilog2()) + 2;
                if count > filter.order {
                    return Err(Error::Invalid("WMA Lossless with a filter too long"));
                }
                for weight in &mut filter.weights[..count] {
                    let value = (bits.get(length) << (32 - length)) as i32;
                    *weight = (value >> (30 - filter.shift)) as i16;
                }
            }
        }
        Ok(())
    }

    /// How fast the filters learn in the next block: more where decoding can
    /// start than anywhere else.
    pub fn speed(&mut self, fast: bool, right: bool) {
        if fast != self.fast {
            self.filters[..self.count].iter_mut().for_each(|filter| filter.speed(fast, right));
            self.fast = fast;
        }
    }
}

/// Restores a block of several channels, each with its filters. The channels
/// and the filters do not wait for each other, so taking them all sample by
/// sample lets the processor do several at once.
pub fn restore<T: Sample>(chains: &mut [Chain<T>], blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has it.
        unsafe { restore_avx2(chains, blocks, length, coded, bits) }
        return;
    }
    restore_any(chains, blocks, length, coded, bits);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn restore_avx2<T: Sample>(chains: &mut [Chain<T>], blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
    restore_any(chains, blocks, length, coded, bits);
}

#[inline(always)]
fn restore_any<T: Sample>(chains: &mut [Chain<T>], blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
    let range = 1 << (bits - 1);
    for at in 0..length {
        for (i, (chain, block)) in chains.iter_mut().zip(&mut *blocks).enumerate() {
            if coded >> i & 1 != 0 {
                let speed = if chain.fast { 16 } else { 8 };
                // A loop, for a closure would not be built for AVX2.
                for filter in chain.filters[..chain.count].iter_mut().rev() {
                    block[at] = filter.restore(block[at], speed, range);
                }
            }
        }
    }
}

/// The filter that predicts all the channels at once, from the samples before
/// of all of them and from those of the same moment of the channels before.
pub struct Joint {
    channels: usize,
    order: usize,
    shift: u32,
    /// For each channel, one for each of the samples kept.
    weights: Vec<i32>,
    /// For each channel, those of the others at the same moment.
    beside: [[i32; CHANNELS]; CHANNELS],
    /// From the last channel's last sample back, and their signs.
    before: Vec<i32>,
    steps: Vec<i32>,
    newest: usize,
}

impl Joint {
    pub fn new(channels: usize) -> Joint {
        let kept = 32 * channels;
        Joint {
            channels,
            order: 2,
            shift: 0,
            weights: vec![0; kept * channels],
            beside: [[0; CHANNELS]; CHANNELS],
            before: vec![0; 16 * kept],
            steps: vec![0; 16 * kept],
            newest: 0,
        }
    }

    pub fn read(&mut self, bits: &mut Bits) {
        self.order = (bits.get(4) as usize + 1) * 2;
        self.shift = bits.get(4);
        self.newest = self.before.len() - self.order * self.channels;
        self.weights.fill(0);
        self.beside = [[0; CHANNELS]; CHANNELS];
        self.before.fill(0);
        self.steps.fill(0);
        if bits.bit() {
            let length = bits.get((self.shift + 1).next_power_of_two().ilog2()) + 2;
            let count = self.order * self.channels * self.channels;
            self.weights[..count].iter_mut().for_each(|weight| *weight = i32::from(bits.get(length) as i16));
            for (i, row) in self.beside[..self.channels].iter_mut().enumerate() {
                row[..i].iter_mut().for_each(|weight| *weight = i32::from(bits.get(length) as i16));
            }
        }
    }

    /// Restores a block of all the channels; `coded`: which ones have
    /// something.
    pub fn restore(&mut self, blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has it.
            unsafe { self.restore_avx2(blocks, length, coded, bits) }
            return;
        }
        self.restore_any(blocks, length, coded, bits);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn restore_avx2(&mut self, blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
        self.restore_any(blocks, length, coded, bits);
    }

    #[inline(always)]
    fn restore_any(&mut self, blocks: &mut [Vec<i32>], length: usize, coded: u8, bits: u32) {
        let (channels, kept, range) = (self.channels, self.order * self.channels, 1 << (bits - 1));
        for at in 0..length {
            if self.newest < channels {
                self.newest = self.before.len() - kept;
                self.before.copy_within(..kept, self.newest);
                self.steps.copy_within(..kept, self.newest);
            }
            let mut now = [0i32; CHANNELS];
            for (now, block) in now.iter_mut().zip(&*blocks) {
                *now = block[at];
            }
            let before = &self.before[self.newest..self.newest + kept];
            let steps = &self.steps[self.newest..self.newest + kept];
            for i in 0..channels {
                if coded >> i & 1 == 0 {
                    continue;
                }
                let weights = &mut self.weights[i * kept..][..kept];
                let mut sum = (1i32 << self.shift) >> 1;
                for (weight, before) in weights.iter().zip(before) {
                    sum = sum.wrapping_add(weight.wrapping_mul(*before));
                }
                for (weight, now) in self.beside[i][..i].iter().zip(&now) {
                    sum = sum.wrapping_add(weight.wrapping_mul(*now));
                }
                let missed = now[i].signum();
                now[i] = now[i].wrapping_add(sum >> self.shift);
                for (weight, step) in weights.iter_mut().zip(steps) {
                    *weight = weight.wrapping_add(step.wrapping_mul(missed));
                }
                for (weight, now) in self.beside[i][..i].iter_mut().zip(&now) {
                    *weight = weight.wrapping_add(now.signum() * missed);
                }
            }
            for i in (0..channels).rev() {
                self.newest -= 1;
                self.before[self.newest] = now[i].clamp(-range, range - 1);
                self.steps[self.newest] = now[i].signum();
                blocks[i][at] = now[i];
            }
        }
    }
}

/// Samples that [`Fixed`] restores at once.
const AT_ONCE: usize = 8;

/// A short filter that does not learn, over what the others give.
pub struct Fixed {
    shift: u32,
    weights: [i32; 16],
    /// The last samples of each channel, from the oldest.
    before: [[i32; 16]; CHANNELS],
    /// Those and the block, with zeros where it is not restored yet.
    line: Vec<i32>,
}

impl Fixed {
    pub fn new(frame: usize) -> Fixed {
        Fixed { shift: 0, weights: [0; 16], before: [[0; 16]; CHANNELS], line: vec![0; 16 + frame + AT_ONCE] }
    }

    pub fn read(&mut self, bits: &mut Bits) {
        let order = bits.get(4) as usize + 1;
        self.shift = bits.get(4);
        self.weights = [0; 16];
        self.before = [[0; 16]; CHANNELS];
        self.weights[..order].iter_mut().for_each(|weight| *weight = i32::from((bits.get(self.shift) + 1) as i16));
    }

    pub fn restore(&mut self, channel: usize, block: &mut [i32]) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has it.
            unsafe { self.restore_avx2(channel, block) }
            return;
        }
        self.restore_any(channel, block);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn restore_avx2(&mut self, channel: usize, block: &mut [i32]) {
        self.restore_any(channel, block);
    }

    /// Each sample waits for the one before it, so of each few what comes from
    /// the earlier ones is added up first.
    #[inline(always)]
    fn restore_any(&mut self, channel: usize, block: &mut [i32]) {
        let weights = &self.weights;
        let line = &mut self.line[..16 + block.len().next_multiple_of(AT_ONCE)];
        line[..16].copy_from_slice(&self.before[channel]);
        line[16..].fill(0);
        for (at, samples) in (16..).step_by(AT_ONCE).zip(block.chunks_mut(AT_ONCE)) {
            let mut sums = [0i32; AT_ONCE];
            for (lag, &weight) in (1..).zip(weights) {
                for (sum, &before) in sums.iter_mut().zip(&line[at - lag..at - lag + AT_ONCE]) {
                    *sum = sum.wrapping_add(before.wrapping_mul(weight));
                }
            }
            for (i, sample) in samples.iter_mut().enumerate() {
                let mut sum = sums[i];
                for lag in 1..=i {
                    sum = sum.wrapping_add(line[at + i - lag].wrapping_mul(weights[lag - 1]));
                }
                *sample = sample.wrapping_add(sum >> self.shift);
                line[at + i] = *sample;
            }
        }
        self.before[channel].copy_from_slice(&line[block.len()..block.len() + 16]);
    }
}
