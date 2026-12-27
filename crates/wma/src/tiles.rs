//! How a frame of WMA Pro or WMA Lossless is divided into tiles: blocks of
//! one length that one or several channels share.

use crate::Error;
use crate::bits::Bits;

/// The channels that the formats have.
pub const CHANNELS: usize = 8;
const MOST: usize = 32;

/// How long the tiles can be, and how that is written.
#[derive(Clone, Copy)]
pub struct Shape {
    pub frame: usize,
    pub shortest: usize,
    pub coding: Coding,
}

#[derive(Clone, Copy)]
pub enum Coding {
    /// How many times it is halved, in so many bits.
    Halves(u32),
    /// A bit says that it is halved, and then so many bits how many times
    /// more.
    WholeOrHalves(u32),
    /// How many of the shortest ones follow the first, in so many bits.
    Multiple(u32),
}

/// The tiles of a frame.
pub struct Tiles {
    channels: usize,
    lengths: [[u16; MOST]; CHANNELS],
    counts: [usize; CHANNELS],
    /// How many of them are read, and how many frames of sound they take.
    read: [usize; CHANNELS],
    done: [usize; CHANNELS],
}

pub struct Tile {
    pub at: usize,
    pub length: usize,
    /// The channels it has, one bit for each.
    pub channels: u8,
}

impl Tile {
    pub fn has(&self, channel: usize) -> bool {
        self.channels >> channel & 1 != 0
    }
}

const BROKEN: Error = Error::Invalid("WMA with impossible blocks");

impl Shape {
    fn length(self, bits: &mut Bits, at: usize) -> Result<usize, Error> {
        if at == self.frame - self.shortest {
            return Ok(self.shortest);
        }
        let length = match self.coding {
            Coding::Halves(n) => self.frame >> bits.get(n),
            Coding::WholeOrHalves(n) => {
                if bits.bit() {
                    self.frame >> (1 + bits.get(n))
                } else {
                    self.frame
                }
            }
            Coding::Multiple(n) => self.shortest * (bits.get(n) as usize + 1),
        };
        if length < self.shortest || length > self.frame - at || bits.over() { Err(BROKEN) } else { Ok(length) }
    }
}

impl Tiles {
    pub fn new(channels: usize) -> Tiles {
        assert!((1..=CHANNELS).contains(&channels));
        Tiles {
            channels,
            lengths: [[0; MOST]; CHANNELS],
            counts: [0; CHANNELS],
            read: [0; CHANNELS],
            done: [0; CHANNELS],
        }
    }

    /// Reads those of a frame. The channels that are least far say in turn
    /// whether the next tile is theirs too.
    pub fn read(&mut self, bits: &mut Bits, shape: Shape) -> Result<(), Error> {
        let all = self.channels;
        self.counts = [0; CHANNELS];
        self.read = [0; CHANNELS];
        self.done = [0; CHANNELS];
        let mut ends = [0; CHANNELS];
        // With a single length WMA Pro does not even ask; WMA Lossless does.
        let single = shape.shortest == shape.frame && !matches!(shape.coding, Coding::Multiple(_));
        let same = single || bits.bit();
        while let Some(at) = ends[..all].iter().copied().min().filter(|&at| at < shape.frame) {
            let behind = ends[..all].iter().filter(|&&end| end == at).count();
            let asked = !(same || behind == 1 || at == shape.frame - shape.shortest);
            let mut has = [false; CHANNELS];
            for channel in (0..all).filter(|&channel| ends[channel] == at) {
                has[channel] = !asked || bits.bit();
            }
            if !has.contains(&true) {
                return Err(BROKEN);
            }
            let length = shape.length(bits, at)?;
            for channel in (0..all).filter(|&channel| has[channel]) {
                let count = &mut self.counts[channel];
                *self.lengths[channel].get_mut(*count).ok_or(BROKEN)? = length as u16;
                *count += 1;
                ends[channel] += length;
            }
        }
        Ok(())
    }

    /// The next one: the first of the channel that is least far, and of those
    /// that have the same.
    pub fn next(&mut self) -> Option<Tile> {
        let all = self.channels;
        let first = (0..all).filter(|&i| self.read[i] < self.counts[i]).min_by_key(|&i| self.done[i])?;
        let (at, length) = (self.done[first], self.lengths[first][self.read[first]]);
        let mut channels = 0;
        for i in first..all {
            if self.read[i] < self.counts[i] && self.done[i] == at && self.lengths[i][self.read[i]] == length {
                channels |= 1 << i;
                self.read[i] += 1;
                self.done[i] += usize::from(length);
            }
        }
        Some(Tile { at, length: usize::from(length), channels })
    }
}
