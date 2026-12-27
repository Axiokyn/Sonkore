//! WMA Lossless: the frames and their blocks.

mod filters;
#[cfg(test)]
mod written;

use crate::Error;
use crate::asf::Format;
use crate::bits::Bits;
use crate::header::{Header, trims};
use crate::packets::{Count, Packets};
use crate::tiles::{CHANNELS, Coding, Shape, Tile, Tiles};
use filters::{Chain, Fixed, Joint, restore};

const CUT: Error = Error::Invalid("WMA Lossless with a frame longer than its packet");

pub struct Lossless {
    packets: Packets,
    frames: Frames,
}

/// What decodes the frames.
struct Frames {
    shape: Shape,
    bits: u32,
    order: [usize; CHANNELS],
    /// A byte with the gain that evens out the loud and the quiet, for who
    /// wants it.
    gains: bool,
    /// Made by the third version of the encoder or a later one.
    later: bool,
    tiles: Tiles,
    /// The block of each channel, and the frame that is being put together.
    blocks: Vec<Vec<i32>>,
    sound: Vec<Vec<i32>>,
    /// Around how much each channel misses, in parts of `2 << smooth`.
    means: [u32; CHANNELS],
    smooth: u32,
    chains: Chains,
    fixed: Fixed,
    with_fixed: bool,
    joint: Joint,
    with_joint: bool,
    sides: bool,
    step: i32,
    /// A block where decoding can start has been read.
    started: bool,
    /// Nobody listens: only how much sound each frame gives is wanted.
    counting: Option<Vec<usize>>,
}

/// The filters of each channel.
enum Chains {
    Narrow(Vec<Chain<i16>>),
    Wide(Vec<Chain<i32>>),
}

impl Lossless {
    pub fn new(format: &Format) -> Result<Lossless, Error> {
        let header = Header::new(format)?;
        let channels = header.channels;
        if header.bits != 16 && header.bits != 24 {
            return Err(Error::Unsupported("WMA Lossless of a resolution other than 16 and 24 bits"));
        }
        let halves = u32::from(header.flags >> 3 & 7);
        let shortest = header.frame >> halves;
        let chains = if header.bits == 16 {
            Chains::Narrow((0..channels).map(|_| Chain::new()).collect())
        } else {
            Chains::Wide((0..channels).map(|_| Chain::new()).collect())
        };
        Ok(Lossless {
            packets: Packets::new(header.flags & 0x40 != 0, true, format.block_align, channels)?,
            frames: Frames {
                shape: Shape { frame: header.frame, shortest, coding: Coding::Multiple(halves) },
                bits: header.bits,
                order: header.order(),
                gains: header.flags & 0x80 != 0,
                later: header.flags & 0x100 != 0,
                tiles: Tiles::new(channels),
                blocks: vec![vec![0; header.frame]; channels],
                sound: vec![vec![0; header.frame]; channels],
                means: [0; CHANNELS],
                smooth: 0,
                chains,
                fixed: Fixed::new(header.frame),
                with_fixed: false,
                joint: Joint::new(channels),
                with_joint: false,
                sides: false,
                step: 1,
                started: false,
                counting: None,
            },
        })
    }

    /// One that does not decode, and only says how much sound there is.
    pub fn counter(format: &Format) -> Result<Lossless, Error> {
        let mut lossless = Lossless::new(format)?;
        lossless.frames.counting = Some(Vec::new());
        Ok(lossless)
    }

    /// Only for a [`counter`](Lossless::counter): the frames of sound that a
    /// packet completes.
    pub fn count(&mut self, packet: &[u8]) -> Count {
        Count::best(|| {
            let fine = self.decode(packet, &mut Vec::new()).is_ok();
            if !fine {
                self.reset();
            }
            (Count::new(&self.packets, &mut self.frames.counting), fine)
        })
    }

    /// And those that [`finish`](Lossless::finish) gives.
    pub fn count_last(&mut self) -> usize {
        self.finish(&mut Vec::new());
        Count::new(&self.packets, &mut self.frames.counting).all
    }

    pub fn frame(&self) -> usize {
        self.frames.shape.frame
    }

    pub fn bits(&self) -> u32 {
        self.frames.bits
    }

    pub fn reset(&mut self) {
        self.packets.reset();
        self.frames.started = false;
    }

    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Result<(), Error> {
        if !self.packets.follows(packet) {
            self.reset();
        }
        let from = out.len();
        let frames = &mut self.frames;
        self.packets.read(packet, |bits, end| frames.read(bits, end, out, from))
    }

    /// The frames that waited for more.
    pub fn finish(&mut self, out: &mut Vec<i32>) {
        let from = out.len();
        let frames = &mut self.frames;
        self.packets.finish(|bits, end| frames.read(bits, end, out, from));
    }
}

impl Frames {
    /// Decodes a frame and appends it. Until a point is found where decoding
    /// can start there is nothing to give, and no way to know where the frame
    /// ends. The packet's start at `from`.
    fn read(&mut self, bits: &mut Bits, end: Option<usize>, out: &mut Vec<i32>, from: usize) -> Result<bool, Error> {
        self.tiles.read(bits, self.shape)?;
        if self.gains {
            bits.skip(8);
        }
        let [start, cut] = trims(bits, self.shape.frame);
        while let Some(tile) = self.tiles.next() {
            if !self.block(bits, &tile)? {
                // What is missing is always at the start of what was asked for.
                out.truncate(from);
                return Ok(false);
            }
        }
        if bits.over() || end.is_some_and(|end| end != bits.pos()) {
            return Err(CUT);
        }
        let count = self.shape.frame.saturating_sub(start + cut);
        if let Some(counted) = &mut self.counting {
            counted.push(count);
            return Ok(true);
        }
        let channels = self.sound.len();
        let at = out.len();
        out.resize(at + count * channels, 0);
        for (i, &channel) in self.order[..channels].iter().enumerate() {
            let places = out[at..].iter_mut().skip(i).step_by(channels);
            places.zip(self.sound[channel].iter().skip(start)).for_each(|(out, &value)| *out = value);
        }
        Ok(true)
    }

    /// Decodes a block. Returns whether it could be.
    fn block(&mut self, bits: &mut Bits, tile: &Tile) -> Result<bool, Error> {
        let channels = self.sound.len();
        if tile.channels.count_ones() as usize != channels {
            return Err(Error::Unsupported("WMA Lossless with a different length of block for each channel"));
        }
        let whole = 1 << (self.bits - 1);
        let entry = bits.bit();
        if entry {
            self.start(bits)?;
        }
        let raw = bits.bit();
        if !raw && !self.started {
            return Ok(false);
        }
        let mut coded = 0u8;
        if !raw {
            for i in 0..channels {
                coded |= u8::from(bits.bit()) << i;
            }
            if self.later && bits.bit() {
                return Err(Error::Unsupported("WMA Lossless with linear prediction"));
            }
        }
        let zeros = if bits.bit() { bits.get(5) } else { 0 };
        if zeros > self.bits || (raw && zeros == self.bits) {
            return Err(Error::Invalid("WMA Lossless with an impossible resolution"));
        }
        let blocks = &mut self.blocks;
        if raw {
            let depth = self.bits - zeros;
            for block in blocks.iter_mut() {
                block[..tile.length]
                    .iter_mut()
                    .for_each(|sample| *sample = (bits.get(depth) << (32 - depth)) as i32 >> (32 - depth));
            }
        } else {
            for i in 0..channels {
                let block = &mut blocks[i][..tile.length];
                if coded >> i & 1 == 0 {
                    block.fill(0);
                    continue;
                }
                // Where the sound changes at once; it is of no use.
                if bits.bit() {
                    bits.skip(tile.length.ilog2());
                }
                let mut from = 0;
                if entry {
                    self.means[i] = bits.get(self.bits) << (self.smooth + 1);
                    let depth = self.bits + u32::from(self.sides);
                    block[0] = (bits.get(depth) << (32 - depth)) as i32 >> (32 - depth);
                    from = 1;
                }
                read_missed(bits, &mut block[from..], &mut self.means[i], self.smooth)?;
            }
            if self.counting.is_none() {
                match &mut self.chains {
                    Chains::Narrow(chains) => {
                        let ours = chains.iter_mut().enumerate().filter(|(i, _)| coded >> i & 1 != 0);
                        ours.for_each(|(_, chain)| chain.speed(entry, self.later));
                        restore(chains, blocks, tile.length, coded, self.bits);
                    }
                    Chains::Wide(chains) => {
                        let ours = chains.iter_mut().enumerate().filter(|(i, _)| coded >> i & 1 != 0);
                        ours.for_each(|(_, chain)| chain.speed(entry, self.later));
                        restore(chains, blocks, tile.length, coded, self.bits);
                    }
                }
                if self.with_joint {
                    self.joint.restore(blocks, tile.length, coded, self.bits);
                }
                if let (true, [a, b]) = (self.sides && coded != 0, &mut blocks[..]) {
                    for (a, b) in a[..tile.length].iter_mut().zip(b) {
                        *a = a.wrapping_sub(*b >> 1);
                        *b = b.wrapping_add(*a);
                    }
                }
                for (i, block) in blocks.iter_mut().enumerate() {
                    if self.with_fixed {
                        self.fixed.restore(i, &mut block[..tile.length]);
                    }
                    if self.step != 1 {
                        block[..tile.length].iter_mut().for_each(|sample| *sample = sample.wrapping_mul(self.step));
                    }
                }
            }
        }
        if bits.over() {
            return Err(CUT);
        }
        if self.counting.is_none() {
            for (sound, block) in self.sound.iter_mut().zip(blocks) {
                for (sound, &sample) in sound[tile.at..].iter_mut().zip(&block[..tile.length]) {
                    let sample = i64::from(sample) << zeros;
                    if sample < -whole || sample >= whole {
                        return Err(Error::Invalid("WMA Lossless louder than any sound"));
                    }
                    *sound = sample as i32;
                }
            }
        }
        Ok(true)
    }

    /// Reads the filters where decoding can start.
    fn start(&mut self, bits: &mut Bits) -> Result<(), Error> {
        self.started = false;
        if bits.bit() {
            return Err(Error::Unsupported("WMA Lossless with arithmetic coding"));
        }
        let (fixed, sides, joint) = (bits.bit(), bits.bit(), bits.bit());
        (self.with_fixed, self.sides, self.with_joint) = (fixed, sides, joint);
        if fixed {
            self.fixed.read(bits);
        }
        if joint {
            self.joint.read(bits);
        }
        let weights = bits.bit();
        match &mut self.chains {
            Chains::Narrow(chains) => chains.iter_mut().try_for_each(|chain| chain.read(bits, weights))?,
            Chains::Wide(chains) => chains.iter_mut().try_for_each(|chain| chain.read(bits, weights))?,
        }
        self.smooth = bits.get(3);
        self.step = bits.get(8) as i32 + 1;
        self.means = [0; CHANNELS];
        self.started = true;
        Ok(())
    }
}

/// What the filters missed: the high part as so many ones, and as many low
/// bits as the mean of those before asks for.
fn read_missed(bits: &mut Bits, block: &mut [i32], mean: &mut u32, smooth: u32) -> Result<(), Error> {
    for sample in block {
        let mut high = 0;
        loop {
            let ones = bits.peek().leading_ones();
            bits.skip(ones);
            high += ones;
            if ones < 32 {
                break;
            }
            if bits.over() {
                return Err(CUT);
            }
        }
        bits.skip(1);
        if high >= 32 {
            let length = bits.get(5) + 1;
            high = high.wrapping_add(bits.get(length));
        }
        let around = mean.wrapping_add(1 << smooth) >> (smooth + 1);
        let value = if around <= 1 {
            high
        } else {
            let low = 32 - (around - 1).leading_zeros();
            (high.checked_shl(low).unwrap_or(0)).wrapping_add(bits.get(low))
        };
        *mean = value.wrapping_add(*mean).wrapping_sub(*mean >> smooth);
        *sample = (value >> 1) as i32 ^ -((value & 1) as i32);
    }
    Ok(())
}
