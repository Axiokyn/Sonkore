//! Samples as they are, and the two telephone codes (A-law, µ-law).

use crate::track::{Codec, Samples};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Unsigned: only in WAV and old QuickTime.
    U8,
    /// Signed integers of this many bytes, high byte last or first.
    Little(u8),
    Big(u8),
    FloatLittle(u8),
    FloatBig(u8),
    ALaw,
    MuLaw,
}

impl Kind {
    pub fn bytes(self) -> usize {
        match self {
            Kind::U8 | Kind::ALaw | Kind::MuLaw => 1,
            Kind::Little(n) | Kind::Big(n) | Kind::FloatLittle(n) | Kind::FloatBig(n) => usize::from(n),
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Kind::FloatLittle(_) | Kind::FloatBig(_))
    }

    /// Integers of `bits` in as many whole bytes as they need (or `bytes`).
    pub fn integer(bytes: usize, big: bool) -> Option<Kind> {
        let n = u8::try_from(bytes).ok().filter(|n| (1..=4).contains(n))?;
        Some(if big { Kind::Big(n) } else { Kind::Little(n) })
    }

    pub fn float(bytes: usize, big: bool) -> Option<Kind> {
        let n = u8::try_from(bytes).ok().filter(|n| matches!(n, 4 | 8))?;
        Some(if big { Kind::FloatBig(n) } else { Kind::FloatLittle(n) })
    }
}

pub struct Pcm {
    pub kind: Kind,
    pub channels: usize,
    /// As in a WAV's header.
    pub speakers: u32,
}

impl Codec for Pcm {
    fn speakers(&self) -> u32 {
        self.speakers
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let frames = packet.len() / (self.kind.bytes() * self.channels);
        let packet = &packet[..frames * self.kind.bytes() * self.channels];
        match self.kind {
            Kind::U8 => out.integers(packet.iter().map(|&b| i32::from(b ^ 0x80) << 24)),
            Kind::Little(1) | Kind::Big(1) => out.integers(packet.iter().map(|&b| i32::from(b) << 24)),
            Kind::Little(2) => out.integers(split(packet).map(|&[a, b]| i32::from_le_bytes([0, 0, a, b]))),
            Kind::Big(2) => out.integers(split(packet).map(|&[b, a]| i32::from_le_bytes([0, 0, a, b]))),
            Kind::Little(3) => out.integers(split(packet).map(|&[a, b, c]| i32::from_le_bytes([0, a, b, c]))),
            Kind::Big(3) => out.integers(split(packet).map(|&[c, b, a]| i32::from_le_bytes([0, a, b, c]))),
            Kind::Little(_) => out.integers(split(packet).map(|&b| i32::from_le_bytes(b))),
            Kind::Big(_) => out.integers(split(packet).map(|&b| i32::from_be_bytes(b))),
            Kind::FloatLittle(4) => out.floats(split(packet).map(|&b| sane(f32::from_le_bytes(b).into()))),
            Kind::FloatBig(4) => out.floats(split(packet).map(|&b| sane(f32::from_be_bytes(b).into()))),
            Kind::FloatLittle(_) => out.floats(split(packet).map(|&b| sane(f64::from_le_bytes(b)))),
            Kind::FloatBig(_) => out.floats(split(packet).map(|&b| sane(f64::from_be_bytes(b)))),
            Kind::ALaw => out.integers(packet.iter().map(|&b| a_law(b) << 16)),
            Kind::MuLaw => out.integers(packet.iter().map(|&b| mu_law(b) << 16)),
        }
        frames
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        packet.len() / (self.kind.bytes() * self.channels)
    }
}

fn split<const N: usize>(packet: &[u8]) -> impl ExactSizeIterator<Item = &[u8; N]> {
    packet.as_chunks::<N>().0.iter()
}

/// What is not a number would stay in every filter after it: it is silence.
fn sane(sample: f64) -> f64 {
    if sample.is_finite() { sample } else { 0.0 }
}

/// ITU-T G.711, to 16 bits.
fn a_law(code: u8) -> i32 {
    let code = code ^ 0x55;
    let (segment, step) = (i32::from(code >> 4 & 7), i32::from(code & 15));
    let size = if segment == 0 { step << 4 | 8 } else { (step << 4 | 0x108) << (segment - 1) };
    if code & 0x80 != 0 { size } else { -size }
}

fn mu_law(code: u8) -> i32 {
    let code = !code;
    let size = ((i32::from(code & 15) << 3) + 0x84) << (code >> 4 & 7);
    if code & 0x80 != 0 { 0x84 - size } else { size - 0x84 }
}
