//! WAV, with its 64-bit kinds: RF64, BW64, and Sony's Wave64 (.w64), whose
//! chunks have GUIDs for names.

use sonkore_lossless::Result;

use crate::adpcm;
use crate::fixed::{self, Kind, Sound};
use crate::frames;
use crate::pcm;
use crate::reader::{Bytes, Reader};
use crate::track::Found;
use crate::{check, invalid, unsupported};

/// The first GUID of a Wave64 file.
const WIDE: [u8; 16] = [0x72, 0x69, 0x66, 0x66, 0x2e, 0x91, 0xcf, 0x11, 0xa5, 0xd6, 0x28, 0xdb, 0x04, 0xc1, 0, 0];
/// Its other GUIDs are four letters and this.
const REST: [u8; 12] = [0xf3, 0xac, 0xd3, 0x11, 0x8c, 0xd1, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x8a];

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let wide = reader.get(start, 16)? == WIDE;
    if !wide && reader.exact(start + 8, 4)? != b"WAVE" {
        return invalid("a RIFF file that is not a WAV");
    }
    let length = reader.length();
    let mut at = start + if wide { 40 } else { 12 };
    let mut format: Option<Vec<u8>> = None;
    let mut data: Option<(u64, u64)> = None;
    let (mut frames, mut long) = (None, None);
    while let (Some(mut id), Some(mut size)) = {
        let head = reader.get(at, 24)?;
        (head.number::<4>(0), if wide { head.le64(16) } else { head.le32(4).map(u64::from) })
    } {
        let mut body = at + 8;
        if wide {
            // (The size counts the chunk's head.)
            (body, size) = (at + 24, size.saturating_sub(24));
            if reader.get(at + 4, 12)? != REST {
                id = [0; 4];
            }
        }
        match &id {
            b"ds64" => long = reader.get(body, 24)?.le64(8),
            b"fmt " => format = Some(reader.get(body, size.min(256) as usize)?.to_vec()),
            b"fact" => frames = reader.get(body, 4)?.le32(0).map(u64::from),
            b"data" => {
                // A size nobody went back to fill in: all there is.
                if size == 0 || !wide && size >= 0xffff_ff00 {
                    size = long.filter(|&n| n > 0).unwrap_or(length);
                }
                data = Some((body, body.saturating_add(size).min(length)));
            }
            _ => {}
        }
        if data.is_some() && format.is_some() {
            break;
        }
        let end = body.saturating_add(size);
        at = end.checked_next_multiple_of(if wide { 8 } else { 2 }).unwrap_or(end);
    }
    let (Some(format), Some((start, end))) = (format, data) else {
        return invalid("a WAV file without sound");
    };
    let word = |at: usize| u32::from(format.as_slice().le16(at).unwrap_or(0));
    let mut tag = word(0);
    let (rate, channels) = check(f64::from(format.as_slice().le32(4).unwrap_or(0)), word(2))?;
    let (block, mut bits) = (word(12) as usize, word(14));
    // Some write 24 bits in blocks of 32: the block tells the bytes.
    let bytes = match block / channels {
        n if block.is_multiple_of(channels) && n * 8 >= bits as usize && (1..=8).contains(&n) => n,
        _ => bits.div_ceil(8) as usize,
    };
    let mut speakers = 0;
    if tag == 0xfffe && format.len() >= 40 {
        tag = word(24);
        speakers = format.as_slice().le32(20).unwrap_or(0);
        bits = Some(word(18)).filter(|&valid| valid > 0).unwrap_or(bits);
    }
    // MPEG audio, AAC, AC-3 or DTS, with frames that say what they are.
    if matches!(tag, 0x50 | 0x55 | 0x1600 | 0x2000 | 0x2001) {
        return frames::open(reader, start, end);
    }
    // (To a CD, or to a cable, DTS and AC-3 are sound like any other.)
    if (tag, bytes, channels) == (1, 2, 2) {
        match frames::open_dressed(reader, start, end)? {
            Ok(found) => return Ok(found),
            Err(plain) => reader = plain,
        }
    }
    let kind = match tag {
        1 if bytes == 1 => Some(Kind::Pcm(pcm::Kind::U8)),
        1 => pcm::Kind::integer(bytes, false).map(Kind::Pcm),
        3 => pcm::Kind::float(bytes, false).map(Kind::Pcm),
        6 => Some(Kind::Pcm(pcm::Kind::ALaw)),
        7 => Some(Kind::Pcm(pcm::Kind::MuLaw)),
        2 if word(14) == 4 && channels <= 2 => {
            let weights = format.get(22..).unwrap_or(&[]).as_chunks::<4>().0.iter().take(word(20) as usize);
            let weights = weights.map(|w| [[w[0], w[1]], [w[2], w[3]]].map(|b| i32::from(i16::from_le_bytes(b))));
            Some(Kind::Adpcm(adpcm::Kind::Microsoft, block, weights.collect()))
        }
        0x11 if word(14) == 4 => Some(Kind::Adpcm(adpcm::Kind::Ima, block, Vec::new())),
        _ => None,
    };
    let Some(kind) = kind else {
        return unsupported(format!("WAV of kind {tag:#x} with {bits} bits"));
    };
    // (PCM files have been seen with a wrong count, and need none.)
    let frames = frames.filter(|_| matches!(kind, Kind::Adpcm(..)));
    fixed::open(reader, Sound { kind, rate, channels, speakers, bits, start, end, frames })
}
