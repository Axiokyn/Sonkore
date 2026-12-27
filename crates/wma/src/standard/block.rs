//! A block of WMA 1 and 2, from its bits to its sound.

use super::Standard;
use super::layout::{Layout, Size};
use super::tables::LSP;
use crate::bits::Bits;
use crate::huffman::{END, ESCAPE};
use crate::noise::Noise;
use crate::{Error, LOUDEST};

/// There are never more bands of noise.
const HIGH: usize = 25;

/// A channel, and what it keeps from one block to the next.
#[derive(Clone)]
pub struct Channel {
    coded: bool,
    /// The levels as they are read, and the coefficients they give.
    levels: Vec<f64>,
    spectrum: Vec<f64>,
    /// How loud each coefficient is, for a block `size` powers of two shorter
    /// than the frame. None: it was never said.
    exponents: Vec<f64>,
    size: Option<usize>,
    /// The highest of them.
    top: f64,
    /// For the bands that can be noise: how loud it is, in dB. None when they
    /// have coefficients.
    noise: [Option<i32>; HIGH],
    /// The frame that is being put together, and the start of the next.
    pub sound: Vec<f64>,
}

impl Channel {
    pub fn new(frame: usize) -> Channel {
        Channel {
            coded: false,
            levels: vec![0.0; frame],
            spectrum: vec![0.0; frame],
            exponents: vec![0.0; frame],
            size: None,
            top: 1.0,
            noise: [None; HIGH],
            sound: vec![0.0; 2 * frame],
        }
    }

    pub fn reset(&mut self) {
        self.size = None;
        self.sound.fill(0.0);
    }

    /// Steps from band to band.
    fn read_bands(&mut self, bits: &mut Bits, layout: &Layout, size: &Size) -> Result<(), Error> {
        let mut last = 36 + 60;
        let mut at = 0;
        self.top = 0.0;
        for (i, &width) in size.bands.iter().enumerate() {
            if i == 0 && layout.version == 1 {
                last = bits.get(5) as i32 + 10 + 60;
            } else {
                last += layout.exponents.read(bits) as i32 - 60;
            }
            let power = usize::try_from(last).ok().and_then(|last| layout.powers.get(last));
            let &power = power.ok_or(Error::Invalid("WMA with an impossible exponent"))?;
            self.top = self.top.max(power);
            self.exponents[at..at + width].fill(power);
            at += width;
        }
        Ok(())
    }

    /// Line spectral pairs, like those of the first Vorbis.
    fn read_pairs(&mut self, bits: &mut Bits, layout: &Layout, size: &Size) {
        let pairs: [f64; 10] = std::array::from_fn(|i| {
            let code = bits.get(if (1..8).contains(&i) { 4 } else { 3 });
            LSP[i][code as usize]
        });
        self.top = 0.0;
        for (exponent, w) in self.exponents[..size.length].iter_mut().zip(&layout.cosines) {
            let (mut p, mut q) = (0.5, 0.5);
            for pair in pairs.as_chunks::<2>().0 {
                q *= w - pair[0];
                p *= w - pair[1];
            }
            let power = p * p * (2.0 - w) + q * q * (2.0 + w);
            *exponent = 1.0 / power.sqrt().sqrt();
            self.top = self.top.max(*exponent);
        }
    }

    /// Runs of zeros and levels.
    fn read_levels(
        &mut self,
        bits: &mut Bits,
        layout: &Layout,
        size: &Size,
        difference: bool,
        level_bits: u32,
    ) -> Result<(), Error> {
        let noisy = size.high.iter().zip(&self.noise).filter(|(_, noise)| noise.is_some());
        let count = size.end.saturating_sub(layout.start + noisy.map(|(width, _)| width).sum::<usize>());
        let levels = &mut self.levels[..count];
        levels.fill(0.0);
        let book = &layout.coefficients[usize::from(difference)];
        let run_bits = layout.frame.ilog2();
        let mut at = 0;
        while at < count {
            let code = book.read(bits);
            let level = match code {
                END => break,
                ESCAPE => {
                    let level = bits.get(level_bits);
                    at += bits.get(run_bits) as usize;
                    level
                }
                _ => {
                    at += (code >> 10) as usize;
                    code & 1023
                }
            };
            let level = f64::from(level);
            let level = if bits.bit() { level } else { -level };
            *levels.get_mut(at).ok_or(Error::Invalid("WMA with too many coefficients"))? = level;
            at += 1;
        }
        Ok(())
    }

    /// From levels to coefficients. `k`: how much shorter than the frame the
    /// block is; `gain`: that of the whole block, over its scale.
    fn scale(&mut self, layout: &Layout, k: usize, gain: f64, noise: &mut Noise) {
        let size = &layout.sizes[k];
        // Without exponents there is nothing to hear.
        let Some(from) = self.size else {
            self.spectrum[..size.length].fill(0.0);
            return;
        };
        let gain = 10f64.powf(gain * 0.05) / self.top * size.scale;
        let (exponents, levels) = (&self.exponents, &self.levels);
        let spectrum = &mut self.spectrum[..size.length];
        let start = layout.start;
        let Some(loud) = layout.noise else {
            let coefficients = spectrum[start..].iter_mut().zip(&levels[..size.end - start]);
            if from == k {
                coefficients.zip(exponents).for_each(|((out, level), power)| *out = level * power * gain);
            } else {
                coefficients.enumerate().for_each(|(i, (out, level))| *out = level * exponents[i << k >> from] * gain);
            }
            spectrum[..start].fill(0.0);
            spectrum[size.end..].fill(0.0);
            return;
        };

        let wave = 3f64.sqrt() * loud;
        for (i, out) in spectrum[..start].iter_mut().enumerate() {
            *out = noise.next() * wave * exponents[i << k >> from] * gain;
        }
        // The noise of a band is as loud as it says when it is the last one
        // that has it. The others are as much louder as their exponents.
        let mut at = size.high_start << k >> from;
        let mut powers = [0.0; HIGH];
        let mut last = 0.0;
        for ((&width, band), power) in size.high.iter().zip(&self.noise).zip(&mut powers) {
            if band.is_some() {
                *power = (0..width).map(|i| exponents[at + (i << k >> from)].powi(2)).sum::<f64>() / width as f64;
                last = *power;
            }
            at += width << k >> from;
        }
        let bands = std::iter::once((size.high_start.saturating_sub(start), None)).chain(
            size.high
                .iter()
                .zip(self.noise.iter().zip(&powers))
                .map(|(&width, (band, &power))| (width, band.map(|level| (f64::from(level), power)))),
        );
        let mut levels = levels.iter();
        let mut at = start << k >> from;
        let mut place = start;
        for (width, noisy) in bands {
            let out = &mut spectrum[place..place + width];
            match noisy {
                Some((level, power)) => {
                    let gain = (power / last).sqrt() * 10f64.powf(level * 0.05) / (self.top * loud) * size.scale;
                    for (i, out) in out.iter_mut().enumerate() {
                        *out = noise.next() * wave * exponents[at + (i << k >> from)] * gain;
                    }
                }
                None => {
                    for (i, (out, level)) in out.iter_mut().zip(&mut levels).enumerate() {
                        *out = (level + noise.next() * wave) * exponents[at + (i << k >> from)] * gain;
                    }
                }
            }
            place += width;
            at += width << k >> from;
        }
        // Above it all, as much as at the end.
        let before = if k >= from { 1 << (k - from) } else { 1 };
        let gain = gain * exponents[at.saturating_sub(before)];
        spectrum[place..].iter_mut().for_each(|out| *out = noise.next() * wave * gain);
    }
}

/// How many bits a level takes when it has no code: fewer with a high gain.
fn level_bits(gain: u32) -> u32 {
    match gain {
        ..15 => 13,
        ..32 => 12,
        ..40 => 11,
        ..45 => 10,
        _ => 9,
    }
}

impl Standard {
    /// Reads the blocks of a frame and adds them up. False if some of it was
    /// never said since the last [`reset`](Standard::reset): it sounds like
    /// nothing then.
    pub(super) fn blocks(&mut self, bits: &mut Bits) -> Result<bool, Error> {
        let mut at = 0;
        let mut whole = true;
        while at < self.layout.frame {
            whole &= self.block(bits, &mut at)?;
        }
        let loud = |channel: &Channel| channel.sound[..at].iter().any(|value| !(value.abs() <= LOUDEST));
        if self.channels.iter().any(loud) {
            return Err(Error::Invalid("damaged WMA"));
        }
        Ok(whole)
    }

    pub(super) fn block(&mut self, bits: &mut Bits, at: &mut usize) -> Result<bool, Error> {
        let Standard { layout, channels, sizes, noise, sound, .. } = self;
        if let Some(size_bits) = layout.size_bits {
            let mut size = || {
                let size = bits.get(size_bits) as usize;
                if size < layout.sizes.len() { Ok(size) } else { Err(Error::Invalid("WMA with an impossible block")) }
            };
            if std::mem::take(&mut self.fresh) {
                *sizes = [0, size()?, size()?];
            }
            *sizes = [sizes[1], sizes[2], size()?];
        }
        let k = sizes[1];
        let length = layout.sizes[k].length;
        if *at + length > layout.frame {
            return Err(Error::Invalid("WMA with blocks longer than the frame"));
        }

        let difference = channels.len() == 2 && bits.bit();
        channels.iter_mut().for_each(|channel| channel.coded = bits.bit());
        let mut whole = true;
        if channels.iter().any(|channel| channel.coded) {
            whole = read(layout, k, channels, difference, bits, noise)?;
        }
        if difference && channels[1].coded {
            let (left, right) = channels.split_at_mut(1);
            let (left, right) = (&mut left[0], &mut right[0]);
            if !left.coded {
                left.spectrum[..length].fill(0.0);
                left.coded = true;
            }
            for (left, right) in left.spectrum[..length].iter_mut().zip(&mut right.spectrum) {
                (*left, *right) = (*left + *right, *left - *right);
            }
        }

        let place = layout.frame / 2 + *at - length / 2;
        let sound = &mut sound[..2 * length];
        for (i, channel) in channels.iter_mut().enumerate() {
            if channel.coded {
                layout.sizes[k].imdct.transform(&channel.spectrum[..length], sound);
            } else if !(difference && i == 1) {
                sound.fill(0.0);
            }
            let windows = |size: usize| &layout.sizes[size].window[..];
            add(
                &mut channel.sound[place..place + 2 * length],
                sound,
                windows(k.max(sizes[0])),
                windows(k.max(sizes[2])),
            );
        }
        *at += length;
        Ok(whole)
    }
}

/// Reads what the channels have, once their lengths are known.
fn read(
    layout: &Layout,
    k: usize,
    channels: &mut [Channel],
    difference: bool,
    bits: &mut Bits,
    noise: &mut Noise,
) -> Result<bool, Error> {
    let size = &layout.sizes[k];
    let mut gain = 1;
    loop {
        let more = bits.get(7);
        gain += more;
        if bits.over() {
            return Err(Error::Invalid("WMA with a packet cut short"));
        }
        if more != 127 {
            break;
        }
    }
    if layout.noise.is_some() {
        for channel in channels.iter_mut().filter(|channel| channel.coded) {
            for band in &mut channel.noise[..size.high.len()] {
                *band = bits.bit().then_some(0);
            }
        }
        for channel in channels.iter_mut().filter(|channel| channel.coded) {
            let mut last = None;
            for level in channel.noise[..size.high.len()].iter_mut().flatten() {
                *level = match last {
                    None => bits.get(7) as i32 - 19,
                    Some(last) => last + layout.noises.read(bits) as i32 - 18,
                };
                last = Some(*level);
            }
        }
    }
    // The short blocks may keep the exponents they had.
    if k == 0 || bits.bit() {
        for channel in channels.iter_mut().filter(|channel| channel.coded) {
            if layout.by_bands {
                channel.read_bands(bits, layout, size)?;
            } else {
                channel.read_pairs(bits, layout, size);
            }
            channel.size = Some(k);
        }
    }
    for (i, channel) in channels.iter_mut().enumerate() {
        if channel.coded {
            channel.read_levels(bits, layout, size, i == 1 && difference, level_bits(gain))?;
        }
        if layout.version == 1 && layout.channels == 2 {
            bits.align();
        }
    }
    let mut whole = true;
    for channel in channels.iter_mut().filter(|channel| channel.coded) {
        channel.scale(layout, k, f64::from(gain), noise);
        whole &= channel.size.is_some();
    }
    Ok(whole)
}

/// Adds a block to what there is, rising with one window and falling with the
/// other: with those of the shorter of the two blocks that meet.
fn add(sound: &mut [f64], block: &[f64], rise: &[f64], fall: &[f64]) {
    let length = block.len() / 2;
    let (first, second) = sound.split_at_mut(length);
    let (block, after) = block.split_at(length);

    let flat = (length - rise.len()) / 2;
    let joint = flat..flat + rise.len();
    for ((out, value), window) in first[joint.clone()].iter_mut().zip(&block[joint.clone()]).zip(rise) {
        *out += value * window;
    }
    first[joint.end..].copy_from_slice(&block[joint.end..]);

    let flat = (length - fall.len()) / 2;
    let joint = flat..flat + fall.len();
    second[..flat].copy_from_slice(&after[..flat]);
    for ((out, value), window) in second[joint.clone()].iter_mut().zip(&after[joint.clone()]).zip(fall.iter().rev()) {
        *out = value * window;
    }
    second[joint.end..].fill(0.0);
}
