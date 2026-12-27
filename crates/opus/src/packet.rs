//! What a packet says before its audio: mode, bandwidth, channels, and where
//! each of its frames is (RFC 6716, section 3).

use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Speech model up to 8 kHz of bandwidth.
    Silk,
    /// The speech model below 8 kHz and the transform above.
    Hybrid,
    /// The transform alone.
    Celt,
}

/// What the first byte of a packet says of all its frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub mode: Mode,
    /// Sampling rate of the speech model.
    pub silk_rate: usize,
    /// Band where the transform ends.
    pub end_band: usize,
    pub stereo: bool,
    /// Frames at 48 kHz.
    pub frames: usize,
}

impl Kind {
    pub fn of(first: u8) -> Kind {
        let size = (first >> 3 & 3) as usize;
        let stereo = first & 4 != 0;
        let (mode, silk_rate, end_band, frames) = match first >> 3 {
            config @ 0..12 => {
                let (rate, end) = [(8000, 13), (12000, 17), (16000, 17)][config as usize / 4];
                (Mode::Silk, rate, end, [480, 960, 1920, 2880][size])
            }
            config @ 12..16 => (Mode::Hybrid, 16000, if config < 14 { 19 } else { 21 }, 480 << (size & 1)),
            config => (Mode::Celt, 16000, [13, 17, 19, 21][config as usize / 4 - 4], 120 << size),
        };
        Kind { mode, silk_rate, end_band, stereo, frames }
    }
}

/// The most frames of audio in a packet: 120 ms.
pub const LONGEST: usize = 5760;
const MOST: usize = 48;

/// A packet with its frames found.
pub struct Packet<'a> {
    pub kind: Kind,
    bytes: &'a [u8],
    /// Start and length of each frame.
    parts: [(u32, u32); MOST],
    count: usize,
}

/// Reads the lengths in front of the frames.
struct Lengths<'a> {
    bytes: &'a [u8],
    at: usize,
    /// Where the frames end: what follows is padding.
    end: usize,
}

const SHORT: Error = Error::Invalid("an Opus packet that ends too soon");

impl Lengths<'_> {
    fn left(&self) -> usize {
        self.end - self.at
    }

    fn byte(&mut self) -> Result<usize> {
        if self.at >= self.end {
            return Err(SHORT);
        }
        self.at += 1;
        Ok(self.bytes[self.at - 1] as usize)
    }

    fn length(&mut self) -> Result<usize> {
        let first = self.byte()?;
        Ok(if first < 252 { first } else { first + 4 * self.byte()? })
    }
}

impl<'a> Packet<'a> {
    /// Takes one packet from the front of `bytes` and says what it took. Inside
    /// a packet of several streams all but the last say their own length.
    pub fn parse(bytes: &'a [u8], delimited: bool) -> Result<(Packet<'a>, usize)> {
        let &first = bytes.first().ok_or(Error::Invalid("an empty Opus packet"))?;
        let kind = Kind::of(first);
        let mut lengths = Lengths { bytes, at: 1, end: bytes.len() };
        let mut sizes = [0; MOST];
        let mut padding = 0;
        let (count, equal) = match first & 3 {
            0 => (1, true),
            1 => (2, true),
            2 => (2, false),
            _ => {
                let byte = lengths.byte()?;
                let count = byte & 63;
                if count == 0 || count * kind.frames > LONGEST {
                    return Err(Error::Invalid("an Opus packet of no length or too long"));
                }
                if byte & 64 != 0 {
                    loop {
                        let more = lengths.byte()?;
                        padding += more.min(254);
                        if more < 255 {
                            break;
                        }
                    }
                    if padding > lengths.left() {
                        return Err(SHORT);
                    }
                    lengths.end -= padding;
                }
                (count, byte & 128 == 0)
            }
        };
        if !equal {
            for size in &mut sizes[..count - 1] {
                *size = lengths.length()?;
            }
        }
        let known: usize = sizes[..count - 1].iter().sum();
        if delimited {
            let last = lengths.length()?;
            sizes[count - 1] = last;
            if equal {
                sizes[..count].fill(last);
            }
        } else if equal {
            if lengths.left() % count != 0 {
                return Err(Error::Invalid("an Opus packet whose frames are not equal"));
            }
            sizes[..count].fill(lengths.left() / count);
        } else {
            sizes[count - 1] = lengths.left().checked_sub(known).ok_or(SHORT)?;
        }
        if sizes[..count].iter().sum::<usize>() > lengths.left() {
            return Err(SHORT);
        }
        if sizes[..count].iter().any(|&size| size > 1275) {
            return Err(Error::Invalid("an Opus frame longer than there can be"));
        }
        let mut parts = [(0, 0); MOST];
        let mut at = lengths.at;
        for (part, size) in parts.iter_mut().zip(&sizes[..count]) {
            *part = (at as u32, *size as u32);
            at += size;
        }
        Ok((Packet { kind, bytes, parts, count }, at + padding))
    }

    /// Frames at 48 kHz in the whole packet.
    pub fn frames(&self) -> usize {
        self.count * self.kind.frames
    }

    /// The bytes of each frame.
    pub fn parts(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.parts[..self.count].iter().map(|&(at, size)| &self.bytes[at as usize..(at + size) as usize])
    }
}

/// Frames at 48 kHz in a packet, from its first two bytes: `None` if they
/// cannot be right.
pub fn packet_frames(packet: &[u8]) -> Option<usize> {
    let kind = Kind::of(*packet.first()?);
    let count = match packet[0] & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => *packet.get(1)? as usize & 63,
    };
    let frames = count * kind.frames;
    (1..=LONGEST).contains(&frames).then_some(frames)
}
