//! AIFF and AIFF-C.

use sonkore_lossless::Result;

use crate::adpcm;
use crate::fixed::{self, Kind, Sound};
use crate::pcm;
use crate::reader::{Bytes, Reader};
use crate::track::Found;
use crate::{check, invalid, unsupported};

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    if !matches!(reader.exact(start + 8, 4)?, b"AIFF" | b"AIFC") {
        return invalid("an IFF file that is not an AIFF");
    }
    let mut at = start + 12;
    let (mut common, mut sound): (Option<Vec<u8>>, Option<(u64, u64)>) = (None, None);
    while let (Some(id), Some(size)) = {
        let head = reader.get(at, 8)?;
        (head.number::<4>(0), head.be32(4))
    } {
        let (body, size) = (at + 8, u64::from(size));
        match &id {
            b"COMM" => common = Some(reader.get(body, size.min(64) as usize)?.to_vec()),
            b"SSND" => {
                let offset = u64::from(reader.get(body, 4)?.be32(0).unwrap_or(0));
                let end = if size <= 8 { reader.length() } else { body + size };
                sound = Some((body + 8 + offset, end));
            }
            _ => {}
        }
        if common.is_some() && sound.is_some() {
            break;
        }
        at = body + size + (size & 1);
    }
    let (Some(common), Some((start, end))) = (common, sound) else {
        return invalid("an AIFF file without sound");
    };
    let common = common.as_slice();
    let word = |at: usize| u32::from(common.be16(at).unwrap_or(0));
    let mut frames = u64::from(common.be32(2).unwrap_or(0));
    let mut bits = word(6);
    let (rate, channels) = check(common.number(8).map_or(0.0, extended), word(0))?;
    let bytes = bits.div_ceil(8) as usize;
    let kind = match common.number::<4>(18).as_ref() {
        None | Some(b"NONE" | b"twos") => pcm::Kind::integer(bytes, true),
        Some(b"sowt") => pcm::Kind::integer(bytes, false),
        Some(b"in24") => pcm::Kind::integer(3, true),
        Some(b"in32") => pcm::Kind::integer(4, true),
        Some(b"42ni") => pcm::Kind::integer(3, false),
        Some(b"23ni") => pcm::Kind::integer(4, false),
        Some(b"raw ") => Some(pcm::Kind::U8),
        Some(b"fl32" | b"FL32") => pcm::Kind::float(4, true),
        Some(b"fl64" | b"FL64") => pcm::Kind::float(8, true),
        Some(b"alaw" | b"ALAW") => Some(pcm::Kind::ALaw),
        Some(b"ulaw" | b"ULAW") => Some(pcm::Kind::MuLaw),
        Some(b"ima4") => {
            // It counts blocks.
            frames *= 64;
            let kind = Kind::Adpcm(adpcm::Kind::QuickTime, 34 * channels, Vec::new());
            return fixed::open(
                reader,
                Sound { kind, rate, channels, speakers: 0, bits, start, end, frames: Some(frames) },
            );
        }
        Some(other) => return unsupported(format!("AIFF-C of kind {}", other.escape_ascii())),
    };
    let Some(kind) = kind else {
        return unsupported(format!("AIFF with {bits} bits"));
    };
    if kind.bytes() != bytes {
        bits = 0;
    }
    fixed::open(
        reader,
        Sound { kind: Kind::Pcm(kind), rate, channels, speakers: 0, bits, start, end, frames: Some(frames) },
    )
}

/// An 80-bit floating point number.
fn extended(bytes: [u8; 10]) -> f64 {
    let exponent = i32::from(u16::from_be_bytes([bytes[0], bytes[1]]) & 0x7fff);
    let fraction = bytes[2..].iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
    fraction as f64 * 2f64.powi(exponent - 16383 - 63)
}
