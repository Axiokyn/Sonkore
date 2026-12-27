//! WMA Voice: speech at a few kilobits per second, made of noise, pulses and
//! the sound of one pitch before, through a filter with the shape of the voice.
//!
//! The sound comes in superframes of 480 samples, that are laid one after
//! another without regard for where a packet ends.

mod frame;
mod lines;
mod polish;
mod synthesis;
mod tables;
#[cfg(test)]
mod written;

use crate::asf::Format;
use crate::bits::{Bits, Store};
use crate::noise::Noise;
use crate::packets::Count;
use crate::{Error, LOUDEST};
use frame::{Pitches, Reader, Superframe};
use lines::Coding;
use polish::Polish;
pub use synthesis::LONG;
use synthesis::Synthesis;

const CUT: Error = Error::Invalid("WMA Voice with a frame past the end of the packet");
/// More bits than any superframe has.
const LONGEST: usize = 4096;

pub struct Voice {
    reader: Reader,
    synthesis: Synthesis,
    /// How many bits the size of what is left from the packet before takes.
    size_bits: u32,
    /// The start of a superframe that ends in the next packet, and whether its
    /// lines come together. None: it is not known.
    carried: Option<(Store, bool)>,
    spare: Store,
    /// The number that the next packet should have, from 0 to 15.
    number: Option<u8>,
}

/// What a packet says before its superframes.
struct Head {
    number: u8,
    together: bool,
    /// How many superframes start in it.
    count: usize,
    /// How many of its bits are of the one that started before.
    over: usize,
}

impl Voice {
    pub fn new(format: &Format) -> Result<Voice, Error> {
        let Some(extra) = format.extra.first_chunk::<46>() else {
            return Err(Error::Invalid("WMA Voice without its header"));
        };
        if format.channels != 1 {
            return Err(Error::Unsupported("WMA Voice with more than one channel"));
        }
        if format.block_align == 0 {
            return Err(Error::Invalid("WMA without the size of its packets"));
        }
        let flags = u32::from_le_bytes([extra[18], extra[19], extra[20], extra[21]]);
        let coding = Coding {
            count: if flags & 0x1000 != 0 { 16 } else { 10 },
            mean: (flags >> 14 & 1) as usize,
            ways: (flags >> 13 & 1) as usize,
        };
        let pitches = Pitches::new(format.rate)?;
        let polish = match flags & 1 {
            0 => None,
            _ => Some(Polish::new(flags, coding.count, pitches.least, pitches.most)?),
        };
        let reader = Reader::new(coding, pitches, &extra[22..])?;
        Ok(Voice {
            reader,
            synthesis: Synthesis::new(coding, &pitches, polish),
            size_bits: 3 + u32::from(format.block_align).next_power_of_two().ilog2(),
            carried: None,
            spare: Store::default(),
            number: None,
        })
    }

    pub fn reset(&mut self) {
        self.reader.reset();
        self.synthesis.reset();
        if let Some((store, _)) = self.carried.take() {
            self.spare = store;
        }
        self.number = None;
    }

    /// Makes the noise of the silences the one that FFmpeg makes.
    pub fn count_noise(&mut self) {
        self.synthesis.counted = Some(0);
    }

    fn head(&self, bits: &mut Bits) -> Result<Head, Error> {
        let number = bits.get(4) as u8;
        let (together, mut count) = (bits.bit(), 0);
        loop {
            let more = bits.get(6) as usize;
            count += more;
            if bits.over() {
                return Err(CUT);
            }
            if more < 63 {
                break;
            }
        }
        let over = bits.get(self.size_bits) as usize;
        if bits.over() || over > bits.left() {
            return Err(CUT);
        }
        Ok(Head { number, together, count, over })
    }

    /// Goes through the superframes that can be read once this packet is
    /// there. `heard` takes each one and its number in the packet.
    fn read(&mut self, packet: &[u8], mut heard: impl FnMut(&mut Synthesis, &Superframe, u64)) -> Result<(), Error> {
        let mut bits = Bits::new(packet);
        let head = self.head(&mut bits)?;
        if self.number.is_some_and(|number| number != head.number) {
            self.reset();
        }
        self.number = Some((head.number + 1) & 15);
        if let Some((mut store, together)) = self.carried.take() {
            if store.len() + head.over > LONGEST {
                return Err(CUT);
            }
            store.append(&mut bits, head.over);
            let mut read = store.read();
            let superframe = self.reader.read(&mut read, together);
            // Up to a byte is filled, or all of a packet that has nothing more.
            let left = read.left();
            self.spare = store;
            let superframe = superframe?;
            if head.over > 0 && left >= 8 {
                return Err(CUT);
            }
            heard(&mut self.synthesis, &superframe, 0);
        } else {
            bits.seek(bits.pos() + head.over);
        }
        for n in 1..head.count {
            heard(&mut self.synthesis, &self.reader.read(&mut bits, head.together)?, n as u64);
        }
        if head.count > 0 {
            let mut store = std::mem::take(&mut self.spare);
            store.start(bits.pos());
            let left = bits.left();
            store.append(&mut bits, left);
            self.carried = Some((store, head.together));
        }
        Ok(())
    }

    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<(), Error> {
        let (mark, from) = (Noise::mark(packet), out.len());
        self.read(packet, |synthesis, superframe, n| {
            synthesis.add(superframe, mark.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15)), out);
        })?;
        if out[from..].iter().all(|sample| sample.abs() <= LOUDEST) {
            Ok(())
        } else {
            Err(Error::Invalid("WMA Voice louder than any voice"))
        }
    }

    /// The frames of sound that a packet completes, without making them.
    pub fn count(&mut self, packet: &[u8]) -> Count {
        Count::best(|| {
            let mut count = Count::default();
            let read = self.read(packet, |_, superframe, n| {
                count.all += superframe.samples;
                count.old += if n == 0 { superframe.samples } else { 0 };
            });
            count.starts = self.carried.is_some();
            if read.is_err() {
                self.reset();
            }
            (count, read.is_ok())
        })
    }

    /// The superframe that waited for a packet that does not come.
    pub fn finish(&mut self, out: &mut Vec<f64>) {
        if let Some(superframe) = self.last() {
            self.synthesis.add(&superframe, 0, out);
        }
    }

    /// How many frames of sound [`finish`](Voice::finish) gives.
    pub fn count_last(&mut self) -> usize {
        self.last().map_or(0, |superframe| superframe.samples)
    }

    fn last(&mut self) -> Option<Superframe> {
        let (store, together) = self.carried.take()?;
        let superframe = self.reader.read(&mut store.read(), together);
        self.spare = store;
        superframe.ok()
    }
}
