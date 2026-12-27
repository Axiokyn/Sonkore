//! The packets of WMA Pro and WMA Lossless, and the frames that run over from
//! one to the next.
//!
//! The frames are laid one after another without regard for where a packet
//! ends. Each packet says how many of its bits belong to the frame that was
//! left unfinished, and after each frame a bit says whether another one
//! starts in the same packet. In most streams a frame starts with its length.
//! In the others nothing says where the last one of a packet ends, so all
//! that start in a packet wait for the next one.

use crate::Error;
use crate::bits::{Bits, Store};

const CUT: Error = Error::Invalid("WMA with frames past the end of the packet");

pub struct Packets {
    /// The frames start with their length.
    measured: bool,
    /// How many bits it takes.
    size_bits: u32,
    /// The last frame of a packet and the first of the next one are never apart.
    tight: bool,
    /// More bits than any frame has.
    longest: usize,
    /// What the packets read left for the next one. None: it is not known.
    carried: Option<Store>,
    spare: Store,
    /// The number of the last packet, from 0 to 15.
    number: Option<u8>,
    /// Of the last packet: how many of the frames that were read once it came
    /// had started in others, and whether any starts in it.
    pub old: usize,
    pub starts: bool,
}

impl Packets {
    pub fn new(measured: bool, tight: bool, block_align: u16, channels: usize) -> Result<Packets, Error> {
        let Some(size_bits) = block_align.checked_ilog2() else {
            return Err(Error::Invalid("WMA without the size of its packets"));
        };
        let longest = 8 * (32768 * channels + usize::from(block_align));
        let (carried, spare) = (None, Store::default());
        Ok(Packets {
            measured,
            tight,
            size_bits: size_bits + 4,
            longest,
            carried,
            spare,
            number: None,
            old: 0,
            starts: false,
        })
    }

    pub fn reset(&mut self) {
        if let Some(store) = self.carried.take() {
            self.spare = store;
        }
        self.number = None;
    }

    /// Whether a packet can be the one after the last, by its number.
    pub fn follows(&self, packet: &[u8]) -> bool {
        self.number.is_none_or(|last| packet.first().is_some_and(|first| first >> 4 == (last + 1) & 15))
    }

    /// Goes through the frames that can be read once this packet is there.
    /// `frame` takes the bits of one, from after its length, and where it
    /// ends, if it is known. It has to read up to there, or say that it cannot
    /// find the end.
    pub fn read(
        &mut self,
        packet: &[u8],
        mut frame: impl FnMut(&mut Bits, Option<usize>) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        (self.old, self.starts) = (0, false);
        let mut old = 0;
        let mut bits = Bits::new(packet);
        self.number = Some(bits.get(4) as u8);
        // Whether decoding can start here, and whether two streams were joined.
        bits.skip(2);
        let over = bits.get(self.size_bits) as usize;
        if bits.over() {
            return Err(CUT);
        }
        let left = bits.left();
        if let Some(mut store) = self.carried.take() {
            if store.len() + over > self.longest {
                return Err(Error::Invalid("WMA with a frame that never ends"));
            }
            store.append(&mut bits, over.min(left));
            if self.waits(&store, over, left) {
                self.carried = Some(store);
                return Ok(());
            }
            let mut frame = |bits: &mut Bits, end| {
                old += 1;
                frame(bits, end)
            };
            let done = if self.measured {
                // Without bits of it here, what was left was padding.
                if over > 0 { self.one(&mut store.read(), &mut frame).map(|_| ()) } else { Ok(()) }
            } else {
                match self.all(&mut store.read(), &mut frame) {
                    // Up to a byte is filled.
                    Ok(left) if self.tight && over > 0 && left >= 8 => Err(CUT),
                    done => done.map(|_| ()),
                }
            };
            self.spare = store;
            self.old = old;
            done?;
        } else if over >= left {
            return Ok(());
        } else {
            bits.seek(bits.pos() + over);
        }
        self.starts = true;
        if self.measured {
            while self.length(&bits).is_some_and(|length| length <= bits.left()) && self.one(&mut bits, &mut frame)? {}
        }
        let mut store = std::mem::take(&mut self.spare);
        store.start(bits.pos());
        let left = bits.left();
        store.append(&mut bits, left);
        self.carried = Some(store);
        Ok(())
    }

    /// Goes through the frames that waited for a packet that does not come.
    pub fn finish(&mut self, mut frame: impl FnMut(&mut Bits, Option<usize>) -> Result<bool, Error>) {
        if let Some(store) = self.carried.take() {
            if !self.measured {
                // The last one may be cut short: the others are good.
                let _ = self.all(&mut store.read(), &mut frame);
            }
            self.spare = store;
        }
        self.number = None;
    }

    /// Whether what is kept goes on past a packet of which it took `over` of
    /// its `left` bits.
    fn waits(&self, store: &Store, over: usize, left: usize) -> bool {
        over >= left && !(self.measured && self.length(&store.read()).is_some_and(|length| length <= store.len()))
    }

    /// The length of the next frame, that includes itself. None when there is
    /// no frame.
    fn length(&self, bits: &Bits) -> Option<usize> {
        let mut bits = bits.clone();
        let length = bits.get(self.size_bits) as usize;
        (length > 0 && !bits.over()).then_some(length)
    }

    /// Reads a frame that starts with its length. Returns whether there is
    /// another one after it.
    fn one(
        &self,
        bits: &mut Bits,
        frame: &mut impl FnMut(&mut Bits, Option<usize>) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let (start, length) = (bits.pos(), bits.get(self.size_bits) as usize);
        // A bit that closes the frame, and the one that says if more come.
        if length < self.size_bits as usize + 2 || start + length > bits.len() {
            return Err(CUT);
        }
        frame(bits, Some(start + length - 2))?;
        bits.seek(start + length - 1);
        Ok(bits.bit())
    }

    /// Reads frames without a length until one says that it is the last.
    /// Returns how many bits it leaves, if it gets there.
    fn all(
        &self,
        bits: &mut Bits,
        frame: &mut impl FnMut(&mut Bits, Option<usize>) -> Result<bool, Error>,
    ) -> Result<usize, Error> {
        // What fills a packet in which no frame starts is not one.
        if bits.zeros() {
            return Ok(0);
        }
        while bits.left() > 0 {
            if !frame(bits, None)? {
                return Ok(0);
            }
            let more = bits.bit();
            if bits.over() {
                return Err(CUT);
            }
            if !more {
                break;
            }
        }
        Ok(bits.left())
    }
}

/// How much sound comes out of a packet.
#[derive(Default)]
pub struct Count {
    pub all: usize,
    /// How much of it is of the frames that started before the packet.
    pub old: usize,
    /// Whether any frame starts in it.
    pub starts: bool,
}

impl Count {
    /// From how much each of the frames read last gives, which are forgotten.
    pub fn new(packets: &Packets, frames: &mut Option<Vec<usize>>) -> Count {
        let frames = frames.get_or_insert_default();
        let all = frames.iter().sum();
        let old = frames.iter().take(packets.old).sum();
        frames.clear();
        Count { all, old, starts: packets.starts }
    }

    /// Of a packet that `count` goes through, forgetting all that was before it
    /// if it says that it went wrong. The decoder may have found something
    /// wrong earlier, forgotten it, and take this packet well.
    pub fn best(mut count: impl FnMut() -> (Count, bool)) -> Count {
        let (first, fine) = count();
        if fine {
            return first;
        }
        let (again, _) = count();
        if again.all > first.all { again } else { first }
    }
}
