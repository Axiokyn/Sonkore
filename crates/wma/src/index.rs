//! Where the sound of each packet is, to start playing anywhere.

use crate::asf::Format;
use crate::lossless::Lossless;
use crate::packets::Count;
use crate::pro::Pro;
use crate::voice::Voice;
use crate::{Error, pieces, standard};

/// Never: decoding cannot start at this packet.
const NEVER: u64 = u64::MAX;
/// How long the voice takes to sound the same whatever was before, in
/// seconds.
const SETTLES: f64 = 1.0;

/// How many packets earlier to start with WMA 1 and 2 of blocks that vary: the
/// short ones may lean on what others said of the spectrum before. None was
/// seen that needed more than six.
const EARLIER: usize = 8;

/// How much sound each packet of a stream has, found without decoding it.
///
/// It takes all the packets once, in order from the first of the stream, and
/// then says from which one to decode for a given frame of sound to come out
/// exactly as when playing from the start:
///
/// ```no_run
/// # fn main() -> Result<(), sonkore_wma::Error> {
/// # let (packets, frame) = (vec![vec![0u8]], 0u64);
/// # let format = sonkore_wma::asf::Format::default();
/// # let mut decoder = sonkore_wma::Decoder::new(&format)?;
/// let mut index = sonkore_wma::Index::new(&format)?;
/// for packet in &packets {
///     index.add(packet);
/// }
/// index.finish();
///
/// decoder.reset();
/// let mut out = Vec::new();
/// for number in index.start(frame)..packets.len() {
///     let count = decoder.decode(&packets[number], &mut out)? as u64;
///     // Where the first of these frames is in the stream.
///     let first = index.end(number) - count;
///     # let _ = first;
/// }
/// # Ok(())
/// # }
/// ```
///
/// The sound of a packet always ends at [`end`](Index::end). When
/// [`Decoder::decode`](crate::Decoder::decode) gives less than the index has
/// for it, which happens after a reset and with damaged packets, what is
/// missing is always at the start.
pub struct Index {
    counter: Counter,
    align: usize,
    rate: u32,
    packets: Vec<Packet>,
    total: u64,
}

struct Packet {
    /// The frame after the last one that it completes.
    end: u64,
    /// The first frame that is right if decoding starts here.
    ready: u64,
}

enum Counter {
    Standard(Box<standard::Counter>),
    Pro(Box<Pro>),
    Lossless(Box<Lossless>),
    Voice(Box<Voice>),
}

impl Index {
    pub fn new(format: &Format) -> Result<Index, Error> {
        let counter = match format.tag {
            0x160 | 0x161 => Counter::Standard(Box::new(standard::Counter::new(format)?)),
            0x162 => Counter::Pro(Box::new(Pro::counter(format)?)),
            0x163 => Counter::Lossless(Box::new(Lossless::counter(format)?)),
            0x0A => Counter::Voice(Box::new(Voice::new(format)?)),
            _ => return Err(crate::OTHER),
        };
        let align = usize::from(format.block_align);
        Ok(Index { counter, align, rate: format.rate, packets: Vec::new(), total: 0 })
    }

    /// Takes the next packet, whole as [`asf::Reader`](crate::asf::Reader)
    /// gives it. Returns how many frames of sound it completes: as many as
    /// decoding it after all those before it gives.
    pub fn add(&mut self, packet: &[u8]) -> usize {
        let before = self.total;
        let mut ready = NEVER;
        for piece in pieces(packet, self.align).into_iter().flatten() {
            let count = match &mut self.counter {
                Counter::Standard(counter) => counter.count(piece),
                Counter::Pro(counter) => counter.count(piece),
                Counter::Lossless(counter) => counter.count(piece),
                Counter::Voice(counter) => counter.count(piece),
            };
            if ready == NEVER && count.starts {
                ready = self.ready(piece, &count);
            }
            self.total += count.all as u64;
        }
        if self.packets.is_empty() {
            ready = 0;
        }
        self.packets.push(Packet { end: self.total, ready });
        (self.total - before) as usize
    }

    /// The first frame that is right when decoding starts at a packet.
    fn ready(&self, packet: &[u8], count: &Count) -> u64 {
        let first = self.total + count.old as u64;
        match &self.counter {
            // Every sample is the sum of two frames, and so the first one that
            // starts here is of no use.
            Counter::Standard(counter) => first + counter.frame() as u64,
            Counter::Pro(counter) => first + counter.frame() as u64,
            // The packet says whether decoding can start at that one.
            Counter::Lossless(_) if packet[0] & 8 != 0 => first,
            Counter::Lossless(_) => NEVER,
            Counter::Voice(_) => first + (SETTLES * f64::from(self.rate)) as u64,
        }
    }

    /// Says that there are no more packets. Returns how many frames of sound
    /// [`Decoder::finish`](crate::Decoder::finish) gives then.
    pub fn finish(&mut self) -> usize {
        let count = match &mut self.counter {
            Counter::Standard(counter) => counter.count_last(),
            Counter::Pro(counter) => counter.count_last(),
            Counter::Lossless(counter) => counter.count_last(),
            Counter::Voice(counter) => counter.count_last(),
        };
        self.total += count as u64;
        count
    }

    /// How many packets there are so far.
    pub fn packets(&self) -> usize {
        self.packets.len()
    }

    /// How many frames of sound there are so far.
    pub fn frames(&self) -> u64 {
        self.total
    }

    /// Where the sound of a packet ends: the number of the frame after its
    /// last one.
    pub fn end(&self, packet: usize) -> u64 {
        self.packets.get(packet).map_or(self.total, |packet| packet.end)
    }

    /// The packet to start decoding from, after a reset, for the sound to be
    /// right from `frame` on: the last one that will do. What comes out before
    /// that frame has to be left out.
    pub fn start(&self, frame: u64) -> usize {
        let holds = self.packets.partition_point(|packet| packet.end <= frame);
        let holds = holds.min(self.packets.len().saturating_sub(1));
        let start = (0..=holds).rev().find(|&i| self.packets.get(i).is_some_and(|packet| packet.ready <= frame));
        let earlier = match &self.counter {
            Counter::Standard(counter) if counter.varies() => EARLIER,
            _ => 0,
        };
        start.unwrap_or(0).saturating_sub(earlier)
    }
}
