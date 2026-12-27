//! WMA Pro: the frames, and what each channel keeps from one to the next.

mod block;
mod layout;
mod tables;
#[cfg(test)]
mod written;

use crate::asf::Format;
use crate::bits::Bits;
use crate::header::{Header, trims};
use crate::packets::{Count, Packets};
use crate::tiles::{CHANNELS, Tiles};
use crate::{Error, LOUDEST};
use block::{Block, Channel};
use layout::Layout;

pub struct Pro {
    packets: Packets,
    frames: Frames,
}

/// What decodes the frames.
struct Frames {
    layout: Layout,
    order: [usize; CHANNELS],
    tiles: Tiles,
    channels: Vec<Channel>,
    block: Block,
    /// The frame before was decoded, so that the next one can be joined.
    joined: bool,
    /// Nobody listens: only how much sound each frame gives is wanted.
    counting: Option<Vec<usize>>,
    /// Some of the sound is in what is not decoded here.
    left_out: bool,
}

impl Pro {
    pub fn new(format: &Format) -> Result<Pro, Error> {
        let header = Header::new(format)?;
        let layout = Layout::new(&header)?;
        let channels = layout.channels;
        Ok(Pro {
            packets: Packets::new(header.flags & 0x40 != 0, false, format.block_align, channels)?,
            frames: Frames {
                order: header.order(),
                tiles: Tiles::new(channels),
                channels: (0..channels).map(|_| Channel::new(layout.shape.frame)).collect(),
                block: Block::new(&layout),
                joined: false,
                counting: None,
                left_out: false,
                layout,
            },
        })
    }

    /// One that does not decode, and only says how much sound there is.
    pub fn counter(format: &Format) -> Result<Pro, Error> {
        let mut pro = Pro::new(format)?;
        pro.frames.counting = Some(Vec::new());
        Ok(pro)
    }

    /// Only for a [`counter`](Pro::counter): the frames of sound that a packet
    /// completes.
    pub fn count(&mut self, packet: &[u8]) -> Count {
        Count::best(|| {
            let fine = self.decode(packet, &mut Vec::new()).is_ok();
            if !fine {
                self.packets.reset();
            }
            (Count::new(&self.packets, &mut self.frames.counting), fine)
        })
    }

    /// And those that [`finish`](Pro::finish) gives.
    pub fn count_last(&mut self) -> usize {
        self.finish(&mut Vec::new());
        Count::new(&self.packets, &mut self.frames.counting).all
    }

    /// Whether some of the sound is in what later versions of the encoder
    /// added, which is not decoded.
    pub fn left_out(&self) -> bool {
        self.frames.left_out
    }

    pub fn frame(&self) -> usize {
        self.frames.layout.shape.frame
    }

    pub fn reset(&mut self) {
        self.packets.reset();
        self.frames.joined = false;
        self.frames.channels.iter_mut().for_each(Channel::reset);
    }

    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<(), Error> {
        if !self.packets.follows(packet) {
            self.packets.reset();
            self.frames.joined &= self.frames.counting.is_some();
        }
        let from = out.len();
        let frames = &mut self.frames;
        self.packets.read(packet, |bits, end| frames.read(bits, end, out, from))
    }

    /// The frames that waited for more. The half of the last one that no other
    /// follows is not music: the encoders put it all before.
    pub fn finish(&mut self, out: &mut Vec<f64>) {
        let from = out.len();
        let frames = &mut self.frames;
        self.packets.finish(|bits, end| frames.read(bits, end, out, from));
    }
}

impl Frames {
    /// Decodes a frame and appends it, unless it is the first one after a
    /// [`reset`](Pro::reset): every sample is the sum of two frames. The
    /// packet's start at `from`.
    fn read(&mut self, bits: &mut Bits, end: Option<usize>, out: &mut Vec<f64>, from: usize) -> Result<bool, Error> {
        let joined = std::mem::replace(&mut self.joined, self.counting.is_some());
        let trims = self.head(bits)?;
        if let (Some(_), Some(end)) = (&self.counting, end) {
            bits.seek(end);
        } else {
            self.channels.iter_mut().for_each(Channel::start);
            let heard = self.counting.is_none();
            while let Some(tile) = self.tiles.next() {
                self.left_out |= self.block.decode(bits, &mut self.layout, &mut self.channels, &tile, heard)?;
            }
        }
        match end {
            Some(end) if bits.pos() != end => return Err(Error::Invalid("WMA Pro with a frame of another length")),
            Some(_) => {}
            // Zeros, and a bit that closes the frame.
            None => while bits.left() > 0 && !bits.bit() {},
        }
        if bits.over() {
            return Err(Error::Invalid("WMA Pro with a frame longer than its packet"));
        }
        if let Some(count) = &mut self.counting {
            count.push(if joined { self.layout.shape.frame.saturating_sub(trims[0] + trims[1]) } else { 0 });
        } else if joined {
            self.append(trims, out)?;
        } else {
            // What is missing is always at the start of what was asked for.
            out.truncate(from);
            self.channels.iter_mut().for_each(Channel::advance);
        }
        self.joined = true;
        Ok(true)
    }

    /// The start of a frame.
    fn head(&mut self, bits: &mut Bits) -> Result<[usize; 2], Error> {
        let channels = self.layout.channels;
        self.tiles.read(bits, self.layout.shape)?;
        // How to mix the channels for who has fewer speakers.
        if channels > 1 && bits.bit() && bits.bit() {
            (0..channels * channels).for_each(|_| bits.skip(4));
        }
        if self.layout.gains {
            bits.skip(8);
        }
        Ok(trims(bits, self.layout.shape.frame))
    }

    /// Appends the frame that has been put together, and goes on to the next.
    fn append(&mut self, [start, end]: [usize; 2], out: &mut Vec<f64>) -> Result<(), Error> {
        let frame = self.layout.shape.frame;
        let count = frame.saturating_sub(start + end);
        let at = out.len();
        out.resize(at + count * self.channels.len(), 0.0);
        let mut top = 0.0f64;
        for (i, &from) in self.order[..self.channels.len()].iter().enumerate() {
            let places = out[at..].iter_mut().skip(i).step_by(self.channels.len());
            for (out, &value) in places.zip(self.channels[from].sound[..frame].iter().skip(start)) {
                *out = value;
                top = top.max(value.abs());
            }
        }
        self.channels.iter_mut().for_each(Channel::advance);
        if top <= LOUDEST { Ok(()) } else { Err(Error::Invalid("WMA Pro louder than any sound")) }
    }
}
