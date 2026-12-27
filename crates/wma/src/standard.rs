//! WMA 1 and 2: the packets, and the frames that run over from one to the
//! next.
//!
//! A frame is always as long in time, and is made of one block or of several
//! shorter ones. With the "bit reservoir" the frames are laid one after
//! another without regard for where a packet ends. Each packet says how many
//! end in it, and at which bit starts the first that is not left over from
//! the packet before.

mod block;
mod layout;
mod tables;
#[cfg(test)]
mod written;

use crate::Error;
use crate::asf::Format;
use crate::bits::{Bits, Store};
use crate::noise::Noise;
use crate::packets::Count;
use block::Channel;
use layout::Layout;

/// More than any frame takes: beyond it the packets are damaged.
const LONGEST: usize = 8 * 32768;

pub struct Standard {
    layout: Layout,
    channels: Vec<Channel>,
    /// The lengths of the last block, the current one and the next, as how
    /// many times shorter than the frame they are, in powers of two.
    sizes: [usize; 3],
    /// They all have to be read again.
    fresh: bool,
    /// The start of the frame that ends in the next packet. None: it is not
    /// known.
    carried: Option<Store>,
    spare: Store,
    /// The number of the last packet, from 0 to 15.
    number: Option<u8>,
    /// The frame before was decoded, so that the next one can be joined.
    joined: bool,
    pub noise: Noise,
    /// The spectrum in both of its forms, for the transform.
    sound: Vec<f64>,
}

impl Standard {
    pub fn new(format: &Format) -> Result<Standard, Error> {
        let layout = Layout::new(format)?;
        Ok(Standard {
            channels: (0..layout.channels).map(|_| Channel::new(layout.frame)).collect(),
            sizes: [0; 3],
            fresh: true,
            carried: None,
            spare: Store::default(),
            number: None,
            joined: false,
            noise: Noise::NEW,
            sound: vec![0.0; 2 * layout.frame],
            layout,
        })
    }

    /// The frames of a packet can start in the one before.
    pub fn reservoir(&self) -> bool {
        self.layout.reservoir
    }

    pub fn frame(&self) -> usize {
        self.layout.frame
    }

    pub fn reset(&mut self) {
        if let Some(store) = self.carried.take() {
            self.spare = store;
        }
        self.number = None;
        self.fresh = true;
        self.joined = false;
        self.channels.iter_mut().for_each(Channel::reset);
    }

    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<(), Error> {
        let mark = Noise::mark(packet);
        let from = out.len();
        let mut bits = Bits::new(packet);
        if !self.layout.reservoir {
            self.noise.start(mark, 0);
            return self.frame_of(&mut bits, out, from);
        }
        let number = bits.get(4) as u8;
        if !follows(self.number, number) {
            self.reset();
        }
        self.number = Some(number);
        let count = bits.get(4) as usize;
        let over = bits.get(self.layout.offset_bits) as usize;
        if bits.over() || over > bits.left() {
            return Err(Error::Invalid("WMA with frames past the end of the packet"));
        }
        if count == 0 {
            // The frame that started before ends here, but it counts in the
            // next packet. What follows it is padding.
            if let Some(store) = &mut self.carried {
                if store.len() + over > LONGEST {
                    return Err(Error::Invalid("WMA with a frame that never ends"));
                }
                store.append(&mut bits, over);
            }
            return Ok(());
        }
        let start = bits.pos() + over;
        if let Some(mut store) = self.carried.take() {
            store.append(&mut bits, over);
            self.noise.start(mark, 0);
            // Encoders never leave it empty, not even when a frame ends with
            // its packet.
            let done = if store.len() > 0 { self.frame_of(&mut store.read(), out, from) } else { Ok(()) };
            self.joined &= store.len() > 0;
            self.spare = store;
            done?;
        }
        bits.seek(start);
        self.fresh = true;
        for i in 1..count {
            self.noise.start(mark, i);
            self.frame_of(&mut bits, out, from)?;
        }
        let mut store = std::mem::take(&mut self.spare);
        store.start(bits.pos());
        let left = bits.left();
        store.append(&mut bits, left);
        self.carried = Some(store);
        Ok(())
    }

    /// What is left at the end: the last frame, which may be whole already,
    /// and the part of it that no other one follows.
    pub fn finish(&mut self, out: &mut Vec<f64>) {
        let from = out.len();
        if let Some(store) = self.carried.take() {
            if store.len() > 0 && self.frame_of(&mut store.read(), out, from).is_err() {
                out.truncate(from);
                self.joined = false;
            }
            self.spare = store;
        }
        if self.joined {
            self.append(out);
        }
    }

    /// Appends the frame that has been put together.
    fn append(&self, out: &mut Vec<f64>) {
        let frame = self.layout.frame;
        let at = out.len();
        out.resize(at + frame * self.channels.len(), 0.0);
        let out = &mut out[at..];
        for (i, channel) in self.channels.iter().enumerate() {
            let places = out[i..].iter_mut().step_by(self.channels.len());
            places.zip(&channel.sound[..frame]).for_each(|(out, &value)| *out = value);
        }
    }

    /// Decodes a frame and appends it, unless it is the first one after a
    /// [`reset`](Standard::reset): every sample is the sum of two frames. The
    /// packet's start at `from`.
    fn frame_of(&mut self, bits: &mut Bits, out: &mut Vec<f64>, from: usize) -> Result<(), Error> {
        let frame = self.layout.frame;
        let whole = self.blocks(bits)?;
        if bits.over() {
            return Err(Error::Invalid("WMA with a frame longer than its packet"));
        }
        if whole && self.joined {
            self.append(out);
        } else {
            // What is missing is always at the start of what was asked for.
            out.truncate(from);
        }
        self.joined = whole;
        for channel in &mut self.channels {
            channel.sound.copy_within(frame.., 0);
        }
        Ok(())
    }
}

/// Whether a packet can be the one after `last`, by their numbers.
fn follows(last: Option<u8>, number: u8) -> bool {
    last.is_none_or(|last| number == (last + 1) & 15)
}

/// Says how much sound the packets have, without decoding them.
pub struct Counter {
    standard: Standard,
    align: usize,
    number: Option<u8>,
    carried: bool,
    joined: bool,
    /// The last packet in which a frame starts and those after it, for what is
    /// left at the end.
    last: Vec<u8>,
}

impl Counter {
    pub fn new(format: &Format) -> Result<Counter, Error> {
        Ok(Counter {
            standard: Standard::new(format)?,
            align: usize::from(format.block_align),
            number: None,
            carried: false,
            joined: false,
            last: Vec::new(),
        })
    }

    /// The frames of sound that a packet completes.
    pub fn count(&mut self, packet: &[u8]) -> Count {
        let frame = self.standard.layout.frame;
        let mut frames = 1;
        if self.standard.layout.reservoir {
            let first = packet.first().copied().unwrap_or(0);
            if !follows(self.number, first >> 4) {
                (self.carried, self.joined) = (false, false);
            }
            self.number = Some(first >> 4);
            frames = usize::from(first & 15);
            if frames > 0 {
                self.last.clear();
            }
            // Past that, no frame could be that long.
            if self.last.len() < LONGEST / 8 {
                self.last.extend_from_slice(packet);
            }
            if frames == 0 {
                return Count::default();
            }
        }
        let mut heard = || if std::mem::replace(&mut self.joined, true) { frame } else { 0 };
        let old = if self.carried { heard() } else { 0 };
        let all = old + (1..frames).map(|_| heard()).sum::<usize>();
        if self.standard.layout.reservoir {
            self.carried = true;
            Count { all, old, starts: true }
        } else {
            Count { all: heard(), old: 0, starts: true }
        }
    }

    pub fn frame(&self) -> usize {
        self.standard.layout.frame
    }

    /// Whether there are blocks shorter than the frame.
    pub fn varies(&self) -> bool {
        self.standard.layout.size_bits.is_some()
    }

    /// How many [`finish`](Standard::finish) gives.
    pub fn count_last(&mut self) -> usize {
        let frame = self.standard.layout.frame;
        if !std::mem::take(&mut self.carried) {
            return if self.joined { frame } else { 0 };
        }
        // The frame that starts in the last packet may not be whole.
        self.standard.reset();
        let joined = usize::from(self.joined);
        let mut packets = self.last.chunks_exact(self.align);
        let done = packets.try_for_each(|packet| self.standard.decode(packet, &mut Vec::new()));
        match done.map(|()| self.standard.carried.take()) {
            Ok(Some(store)) if store.len() > 0 => {
                let whole = self.standard.frame_of(&mut store.read(), &mut Vec::new(), 0).is_ok();
                if whole { (joined + 1) * frame } else { 0 }
            }
            Ok(_) => joined * frame,
            Err(_) => 0,
        }
    }
}
