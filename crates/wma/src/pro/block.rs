//! A block of WMA Pro, from its bits to its sound.

use super::layout::{BANDS, Layout, Size};
use super::tables::{CHANGES, MIXES};
use crate::Error;
use crate::bits::Bits;
use crate::huffman::{END, ESCAPE};
use crate::tiles::{CHANNELS, Tile};

/// A channel, and what it keeps from one block to the next.
pub struct Channel {
    /// The levels of the block, and then its coefficients.
    levels: Vec<f64>,
    /// In dB below the gain of the block, but the other way round and in
    /// steps of `step`, by bands.
    factors: [i32; BANDS],
    step: i32,
    /// The factors as they were sent the last time in this frame, and for
    /// which length of block.
    pub sent: Option<(usize, [i32; BANDS])>,
    /// It has had a block in this frame.
    started: bool,
    pub coded: bool,
    /// How many levels are coded in groups of four.
    grouped: usize,
    gain: i32,
    /// The length of the last block.
    last: usize,
    /// The frame that is being put together, and the middle of what goes on
    /// in the next.
    pub sound: Vec<f64>,
}

impl Channel {
    pub fn new(frame: usize) -> Channel {
        Channel {
            levels: vec![0.0; frame],
            factors: [0; BANDS],
            step: 1,
            sent: None,
            started: false,
            coded: false,
            grouped: 0,
            gain: 0,
            last: frame,
            sound: vec![0.0; frame + frame / 2],
        }
    }

    pub fn reset(&mut self) {
        self.sound.fill(0.0);
        self.last = self.levels.len();
    }

    /// Starts a frame.
    pub fn start(&mut self) {
        self.sent = None;
        self.started = false;
    }

    /// Leaves room for the next frame.
    pub fn advance(&mut self) {
        self.sound.copy_within(self.levels.len().., 0);
    }

    /// The factors that the block has if it says nothing of them.
    fn keep_factors(&mut self, size: &Size) {
        self.factors = [0; BANDS];
        if let Some((from, sent)) = &self.sent {
            for (factor, &band) in self.factors.iter_mut().zip(&size.same[*from]) {
                *factor = sent[band];
            }
        }
    }

    fn read_factors(&mut self, bits: &mut Bits, layout: &Layout, bands: usize) -> Result<(), Error> {
        if self.sent.is_none() {
            // Steps from band to band.
            self.step = bits.get(2) as i32 + 1;
            let mut last = 45 / self.step;
            for factor in &mut self.factors[..bands] {
                last += layout.books.factors.read(bits) as i32 - 60;
                *factor = last;
            }
            return Ok(());
        }
        // Changes to some of those there were.
        let mut at = 0;
        while at < bands {
            let (skipped, change, up) = match layout.books.changes.read(bits) as usize {
                0 => {
                    let code = bits.get(14);
                    ((code & 63) >> 1, code >> 6, code & 1 != 0)
                }
                1 => break,
                code => {
                    let (skipped, change) = CHANGES[code];
                    (u32::from(skipped), u32::from(change), bits.bit())
                }
            };
            at += skipped as usize;
            let factor = self.factors[..bands].get_mut(at);
            let factor = factor.ok_or(Error::Invalid("WMA Pro with factors for bands that do not exist"))?;
            *factor += if up { change as i32 } else { -(change as i32) };
            at += 1;
        }
        Ok(())
    }

    /// The levels of the block: the first ones in groups of four, and once
    /// there are many zeros, or from where the block says, as runs of zeros
    /// and levels.
    fn read_levels(&mut self, bits: &mut Bits, layout: &Layout, length: usize, stays: bool) -> Result<(), Error> {
        let books = &layout.books;
        let runs = &books.coefficients[usize::from(bits.bit())];
        let levels = &mut self.levels[..length];
        let (mut at, mut zeros, mut sparse) = (0, 0, false);
        while (stays || !sparse) && at + 3 < self.grouped {
            let mut four = [0u32; 4];
            match books.four.read(bits) {
                0 => {
                    for two in four.as_chunks_mut::<2>().0 {
                        *two = match books.two.read(bits) {
                            0 => [(); 2].map(|()| match books.one.read(bits) {
                                100 => 100 + large(bits),
                                value => value,
                            }),
                            code => [(code - 1) >> 4, (code - 1) & 15],
                        };
                    }
                }
                code => four = [12, 8, 4, 0].map(|place| (code - 1) >> place & 15),
            }
            for (level, value) in levels[at..at + 4].iter_mut().zip(four) {
                if value == 0 {
                    *level = 0.0;
                    zeros += 1;
                    sparse |= zeros > length >> 8;
                } else {
                    *level = signed(bits, value);
                    zeros = 0;
                }
            }
            at += 4;
        }
        levels[at..].fill(0.0);
        while at < length {
            let value = match runs.read(bits) {
                END => break,
                ESCAPE => {
                    let value = large(bits);
                    if bits.bit() {
                        at += match (bits.bit(), bits.peek() >> 31) {
                            (false, _) => bits.get(2) as usize + 1,
                            (true, 0) => {
                                bits.skip(1);
                                bits.get(length.ilog2()) as usize + 4
                            }
                            _ => return Err(Error::Invalid("WMA Pro with an impossible code")),
                        };
                    }
                    value
                }
                code => {
                    at += (code >> 10) as usize;
                    code & 1023
                }
            };
            let level = levels.get_mut(at).ok_or(Error::Invalid("WMA Pro with too many coefficients"))?;
            *level = signed(bits, value);
            at += 1;
        }
        Ok(())
    }

    /// Puts the block in its place and joins it with the one before, with the
    /// window of the shorter of the two.
    fn place(&mut self, size: &Size, layout: &Layout, at: usize, block: &[f64]) {
        let middle = at + self.levels.len() / 2;
        for (out, value) in self.sound[middle..middle + size.length].iter_mut().zip(block.iter().rev()) {
            *out = *value;
        }
        let shorter = size.length.min(self.last);
        self.last = size.length;
        let window = &layout.sizes[(self.levels.len() / shorter).ilog2() as usize].window;
        let (before, after) = self.sound.split_at_mut(middle);
        let before = &mut before[middle - shorter / 2..];
        for ((before, after), [rise, fall]) in before.iter_mut().zip(after[..shorter / 2].iter_mut().rev()).zip(window)
        {
            let (a, b) = (*before, *after);
            *before = a * fall - b * rise;
            *after = a * rise + b * fall;
        }
    }
}

/// Skips what later versions of the encoder add to a block: the high
/// frequencies at low bit rates, or a few bits of padding. Returns whether it
/// can be sound.
fn skip_more(bits: &mut Bits) -> bool {
    if !bits.bit() {
        return false;
    }
    let length = match bits.get(2) {
        0 => {
            let length = bits.get(4);
            bits.get(length) as usize + 1
        }
        length => length as usize,
    };
    bits.seek(bits.pos() + length);
    length > 7
}

/// A number written with 8, 16, 24 or 31 bits.
fn large(bits: &mut Bits) -> u32 {
    let mut length = 8;
    while length < 32 && bits.bit() {
        length += 8;
    }
    bits.get(length.min(31))
}

#[inline(always)]
fn signed(bits: &mut Bits, value: u32) -> f64 {
    let value = f64::from(value);
    if bits.bit() { value } else { -value }
}

/// Channels that are mixed together.
struct Group {
    channels: [usize; CHANNELS],
    count: usize,
    /// A row for each channel that comes out.
    mix: [[f64; CHANNELS]; CHANNELS],
    mixed: bool,
    /// In which bands.
    bands: [bool; BANDS],
}

/// What a block needs only while it is decoded.
pub struct Block {
    groups: Vec<Group>,
    count: usize,
    spectrum: Vec<f64>,
    turned: Vec<f64>,
}

impl Block {
    pub fn new(layout: &Layout) -> Block {
        let none = || Group {
            channels: [0; CHANNELS],
            count: 0,
            mix: [[0.0; CHANNELS]; CHANNELS],
            mixed: false,
            bands: [false; BANDS],
        };
        Block {
            groups: (0..layout.channels).map(|_| none()).collect(),
            count: 0,
            spectrum: vec![0.0; layout.shape.frame],
            turned: vec![0.0; layout.shape.frame],
        }
    }

    /// Reads a block and, if it has to be heard, adds it to the sound of its
    /// channels. Returns whether something more of its sound is in what is
    /// not decoded.
    pub fn decode(
        &mut self,
        bits: &mut Bits,
        layout: &mut Layout,
        channels: &mut [Channel],
        tile: &Tile,
        heard: bool,
    ) -> Result<bool, Error> {
        let k = (layout.shape.frame / tile.length).ilog2() as usize;
        let left_out = skip_more(bits);
        let coded = self.read(bits, layout, channels, tile, k)?;
        if bits.over() {
            return Err(Error::Invalid("WMA Pro with a frame longer than its packet"));
        }
        if !heard {
            return Ok(left_out);
        }
        if coded {
            self.mix(channels, &layout.sizes[k], layout.channels == 2);
        }
        for (_, channel) in channels.iter_mut().enumerate().filter(|(i, _)| tile.has(*i)) {
            let turned = &mut self.turned[..tile.length];
            if coded {
                scale(channel, &layout.sizes[k], layout.bits, &mut self.spectrum)?;
                layout.sizes[k].dct.transform(&self.spectrum[..tile.length], turned);
            } else {
                turned.fill(0.0);
            }
            channel.place(&layout.sizes[k], layout, tile.at, &self.turned[..tile.length]);
        }
        Ok(left_out)
    }

    /// Reads what the channels have. Returns whether any has something.
    fn read(
        &mut self,
        bits: &mut Bits,
        layout: &Layout,
        channels: &mut [Channel],
        tile: &Tile,
        k: usize,
    ) -> Result<bool, Error> {
        let size = &layout.sizes[k];
        let bands = size.bands.len() - 1;
        let count = tile.channels.count_ones();
        if bits.bit() {
            return Err(Error::Unsupported("WMA Pro of an unknown kind"));
        }
        self.read_groups(bits, layout, tile, bands)?;
        let mut coded = false;
        for (_, channel) in channels.iter_mut().enumerate().filter(|(i, _)| tile.has(*i)) {
            channel.coded = bits.bit();
            coded |= channel.coded;
        }
        let ours = || (0..layout.channels).filter(|&i| tile.has(i));
        if coded {
            let stays = bits.bit();
            for i in ours() {
                channels[i].grouped = tile.length;
                if stays {
                    channels[i].grouped = bits.get(((tile.length + 3) / 4).ilog2() + 1) as usize * 4;
                    if channels[i].grouped > tile.length {
                        return Err(Error::Invalid("WMA Pro with too many coefficients"));
                    }
                }
            }
            let gain = read_gain(bits, layout.bits);
            let more = if count > 1 { bits.get(3) } else { 0 };
            for i in ours() {
                channels[i].gain = gain;
                if count > 1 && bits.bit() {
                    channels[i].gain += bits.get(more) as i32 + 1;
                }
            }
            for i in ours() {
                let channel = &mut channels[i];
                channel.keep_factors(size);
                if !channel.started || bits.bit() {
                    channel.read_factors(bits, layout, bands)?;
                    channel.sent = Some((k, channel.factors));
                }
            }
            for i in ours() {
                let channel = &mut channels[i];
                if channel.coded {
                    channel.read_levels(bits, layout, tile.length, stays)?;
                } else {
                    channel.levels[..tile.length].fill(0.0);
                }
            }
        }
        ours().for_each(|i| channels[i].started = true);
        Ok(coded)
    }

    /// Reads which channels are mixed, and how.
    fn read_groups(&mut self, bits: &mut Bits, layout: &Layout, tile: &Tile, bands: usize) -> Result<(), Error> {
        self.count = 0;
        if layout.channels == 1 {
            return Ok(());
        }
        if bits.bit() {
            return Err(Error::Unsupported("WMA Pro with an unknown mix of channels"));
        }
        let all = tile.channels.count_ones() as usize;
        let mut left = tile.channels;
        while left != 0 && self.count < all {
            let group = &mut self.groups[self.count];
            self.count += 1;
            let choose = left.count_ones() > 2;
            group.count = 0;
            for i in (0..layout.channels).filter(|i| tile.has(*i)) {
                if left >> i & 1 != 0 && (!choose || bits.bit()) {
                    left &= !(1 << i);
                    group.channels[group.count] = i;
                    group.count += 1;
                }
            }
            group.read_mix(bits, layout.channels == 2)?;
            if group.mixed {
                let all = bits.bit();
                group.bands[..bands].iter_mut().for_each(|band| *band = all || bits.bit());
            }
        }
        Ok(())
    }

    fn mix(&self, channels: &mut [Channel], size: &Size, stereo: bool) {
        for group in self.groups[..self.count].iter().filter(|group| group.mixed) {
            let of = &group.channels[..group.count];
            for (band, &mixed) in size.bands.windows(2).zip(&group.bands) {
                if let (true, &mut [ref mut a, ref mut b]) = (stereo, &mut *channels) {
                    let pairs = a.levels[band[0]..band[1]].iter_mut().zip(&mut b.levels[band[0]..band[1]]);
                    // It is √2, as the encoders have it.
                    let turn = |(a, b): (&mut f64, &mut f64)| (*a, *b) = (*a - *b, *a + *b);
                    let raise = |(a, b): (&mut f64, &mut f64)| (*a, *b) = (*a * (181.0 / 128.0), *b * (181.0 / 128.0));
                    if mixed { pairs.for_each(turn) } else { pairs.for_each(raise) }
                } else if mixed {
                    for at in band[0]..band[1] {
                        let values: [f64; CHANNELS] =
                            std::array::from_fn(|i| of.get(i).map_or(0.0, |&i| channels[i].levels[at]));
                        for (&i, row) in of.iter().zip(&group.mix) {
                            channels[i].levels[at] = values.iter().zip(row).map(|(value, by)| value * by).sum();
                        }
                    }
                }
            }
        }
    }
}

/// From levels to the coefficients of the transform.
fn scale(channel: &Channel, size: &Size, bits: u32, spectrum: &mut [f64]) -> Result<(), Error> {
    let bands = size.bands.len() - 1;
    let top = channel.factors[..bands].iter().copied().max().unwrap_or(0);
    let scale = 2.0 / size.length as f64 / (1u64 << (bits - 1)) as f64;
    for (band, factor) in size.bands.windows(2).zip(channel.factors) {
        let gain = channel.gain - (top - factor) * channel.step;
        if gain > 800 {
            return Err(Error::Invalid("WMA Pro louder than any sound"));
        }
        let gain = 10f64.powf(f64::from(gain) / 20.0) * scale;
        let levels = &channel.levels[band[0]..band[1]];
        for (out, level) in spectrum[band[0]..band[1]].iter_mut().zip(levels) {
            *out = level * gain;
        }
    }
    Ok(())
}

/// The gain of a block, in dB.
fn read_gain(bits: &mut Bits, depth: u32) -> i32 {
    let step = (bits.get(6) as i32) << 26 >> 26;
    let mut gain = (90 * depth as i32 >> 4) + step;
    if step == -32 || step == 31 {
        let mut more = 0;
        loop {
            let next = bits.get(5) as i32;
            more += next;
            if next != 31 {
                break;
            }
        }
        gain += if step == 31 { more } else { -more };
    }
    gain
}

impl Group {
    fn read_mix(&mut self, bits: &mut Bits, stereo: bool) -> Result<(), Error> {
        self.mixed = false;
        match self.count {
            0 | 1 => {}
            2 if bits.bit() => {
                if bits.bit() {
                    return Err(Error::Unsupported("WMA Pro with an unknown mix of channels"));
                }
            }
            2 => {
                self.mixed = true;
                let half = if stereo { 1.0 } else { 181.0 / 256.0 };
                self.mix[0][..2].copy_from_slice(&[half, -half]);
                self.mix[1][..2].copy_from_slice(&[half, half]);
            }
            _ if !bits.bit() => {}
            count => {
                self.mixed = true;
                if bits.bit() {
                    self.read_turns(bits);
                } else {
                    let mix = MIXES.get(count - 2);
                    let mix = mix.ok_or(Error::Unsupported("WMA Pro with an unknown mix of channels"))?;
                    for (row, from) in self.mix.iter_mut().zip(mix.chunks(count)) {
                        row.iter_mut().zip(from).for_each(|(to, &from)| *to = f64::from(from) / 256.0);
                    }
                }
            }
        }
        // What is not of these channels is not looked at.
        self.mix[..self.count].iter_mut().for_each(|row| row[self.count..].fill(0.0));
        Ok(())
    }

    /// A mix made of turns of two channels at a time, by multiples of π/64.
    fn read_turns(&mut self, bits: &mut Bits) {
        let count = self.count;
        let mut turns = [0; CHANNELS * (CHANNELS - 1) / 2];
        turns[..count * (count - 1) / 2].iter_mut().for_each(|turn| *turn = bits.get(6));
        for i in 0..count {
            self.mix[i].fill(0.0);
            self.mix[i][i] = if bits.bit() { 1.0 } else { -1.0 };
        }
        let mut turns = turns.into_iter();
        for i in 1..count {
            for (x, turn) in (0..i).zip(&mut turns) {
                let (sin, cos) = (f64::from(turn) * std::f64::consts::PI / 64.0).sin_cos();
                for y in 0..=i {
                    let (a, b) = (self.mix[x][y], self.mix[i][y]);
                    self.mix[x][y] = a * sin - b * cos;
                    self.mix[i][y] = a * cos + b * sin;
                }
            }
        }
    }
}
