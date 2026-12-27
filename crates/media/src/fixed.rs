//! Sound in blocks of one size, one after another: PCM and ADPCM.

use sonkore_lossless::Result;

use crate::Info;
use crate::adpcm::{self, Adpcm};
use crate::pcm::{self, Pcm};
use crate::reader::Reader;
use crate::track::{Codec, Found, Packet, Packets, Place};
use crate::unsupported;

pub struct Fixed {
    reader: Reader,
    /// Where the sound is in the file.
    start: u64,
    end: u64,
    /// The bytes and frames of a block.
    size: u64,
    frames: u64,
    /// Blocks handed out together.
    together: u64,
    next: u64,
    length: u64,
}

/// Frames of PCM in a packet.
const TOGETHER: u64 = 4096;

pub enum Kind {
    Pcm(pcm::Kind),
    /// The bytes of a block, and Microsoft's weights.
    Adpcm(adpcm::Kind, usize, Vec<[i32; 2]>),
}

pub struct Sound {
    pub kind: Kind,
    pub rate: u32,
    pub channels: usize,
    /// The speaker of each, as in a WAV's header; 0 if it is not said.
    pub speakers: u32,
    /// What the file says of integers; 0 for all of them.
    pub bits: u32,
    /// Where it is in the file, and its frames, if the file says them.
    pub start: u64,
    pub end: u64,
    pub frames: Option<u64>,
}

/// The sound of a file whose blocks all have the same size.
pub fn open(reader: Reader, sound: Sound) -> Result<Found> {
    let Sound { rate, channels, speakers, start, .. } = sound;
    let end = sound.end.min(reader.length()).max(start);
    let (codec, name, size, frames, bits, float): (Box<dyn Codec>, _, usize, usize, u32, bool) = match sound.kind {
        Kind::Pcm(kind) => {
            let all = kind.bytes() as u32 * 8;
            let (name, bits) = match kind {
                pcm::Kind::ALaw => ("A-law", 0),
                pcm::Kind::MuLaw => ("µ-law", 0),
                _ if kind.is_float() || sound.bits == 0 => ("PCM", all),
                _ => ("PCM", sound.bits.min(all)),
            };
            (
                Box::new(Pcm { kind, channels, speakers }),
                name,
                kind.bytes() * channels,
                1,
                bits,
                kind.is_float() || bits == 0,
            )
        }
        Kind::Adpcm(kind, size, weights) => {
            let Some(adpcm) = Adpcm::new(kind, channels, size, weights) else {
                return unsupported(format!("ADPCM in blocks of {size} bytes"));
            };
            let frames = adpcm.block();
            (Box::new(adpcm), "ADPCM", size, frames, 0, true)
        }
    };
    let mut codec = codec;
    let (size, frames) = (size as u64, frames as u64);
    // (A last block cut short still has what its bytes hold.)
    let rest = ((end - start) % size) as usize;
    let rest = if name == "ADPCM" && rest > 0 { codec.frames(&vec![0; rest]) as u64 } else { 0 };
    let held = (end - start) / size * frames + rest;
    let length = sound.frames.filter(|&n| n > 0).map_or(held, |said| said.min(held));
    let info = Info { codec: name, rate, channels, bits, float, lossless: bits > 0, frames: Some(length) };
    let together = (TOGETHER / frames).max(1);
    let packets = Fixed { reader, start, end, size, frames, together, next: 0, length };
    Ok(Found { info, codec, packets: Box::new(packets) })
}

impl Packets for Fixed {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        let at = self.start + self.next * self.size;
        let mut size = (self.together * self.size).min(self.end.saturating_sub(at));
        if self.frames == 1 {
            size -= size % self.size;
        } else {
            size = size.min(self.size);
        }
        data.extend_from_slice(self.reader.get(at, size as usize)?);
        if data.is_empty() {
            return Ok(None);
        }
        let place = Place::Start((self.next * self.frames) as i64);
        self.next += (size / self.size).max(1);
        Ok(Some(Packet::at(place, 0..self.length as i64)))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        self.next = frame.max(0) as u64 / self.frames;
        Ok(())
    }
}
