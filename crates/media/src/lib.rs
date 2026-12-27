//! Opens any music file that Sonkore plays by itself: finds out what it is
//! from what is in it (not from its name), and hands out its sound, exactly
//! what the file says is to be heard, from any frame on.
//!
//! A container (WAV, Wave64, AIFF, CAF, MP4, Ogg, Matroska, ASF, or none at all)
//! gives packets and their places; a decoder turns each into samples;
//! [`track`] joins the two.

mod adpcm;
mod aiff;
mod asf;
mod caf;
mod codec;
mod fixed;
mod frames;
mod matroska;
mod mp4;
mod musepack;
mod ogg;
mod pcm;
mod reader;
mod riff;
mod speakers;
mod table;
mod track;

use std::fs::File;
use std::path::Path;

pub use sonkore_lossless::{Error, Input, Result, Source, correction_path};

use reader::Reader;
use track::Track;

/// The file extensions of what is decoded here.
pub const EXTENSIONS: [&str; 34] = [
    "aac", "ac3", "aif", "aifc", "aiff", "ape", "asf", "caf", "dts", "dtshd", "eac3", "ec3", "flac", "m4a", "m4b",
    "m4r", "mka", "mov", "mp1", "mp2", "mp3", "mp4", "mpc", "oga", "ogg", "opus", "tak", "tta", "w64", "wav", "wave",
    "webm", "wma", "wv",
];

pub fn handles_extension(extension: &str) -> bool {
    EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(extension))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The codec's short name.
    pub codec: &'static str,
    pub rate: u32,
    pub channels: usize,
    /// Of the original samples; 0 for a lossy codec, 32 or 64 for floating
    /// point.
    pub bits: u32,
    /// Decoded to floating point: float PCM and every lossy codec.
    pub float: bool,
    /// The samples are the ones that were put in.
    pub lossless: bool,
    /// None where only reading it all would tell.
    pub frames: Option<u64>,
}

/// A file being decoded.
pub struct Stream {
    info: Info,
    sound: Sound,
}

enum Sound {
    Lossless(sonkore_lossless::Stream),
    Track(Box<Track>),
}

impl Stream {
    pub fn open_path(path: &Path) -> Result<Stream> {
        let correction = || Some(Box::new(File::open(correction_path(path)?).ok()?) as Input);
        Stream::open(Box::new(File::open(path)?), correction)
    }

    /// `correction` opens a WavPack file's companion, if there is one.
    pub fn open(mut source: Input, correction: impl FnOnce() -> Option<Input>) -> Result<Stream> {
        let start = sonkore_lossless::audio_start(&mut source)?;
        let mut reader = Reader::new(source)?;
        let head = reader.get(start, 16)?;
        let found = match head {
            [b'R', b'I', b'F', b'F', ..]
            | [b'R', b'F', b'6', b'4', ..]
            | [b'B', b'W', b'6', b'4', ..]
            | [b'r', b'i', b'f', b'f', ..] => riff::open(reader, start)?,
            [b'M', b'P', b'+', ..] | [b'M', b'P', b'C', b'K', ..] => musepack::open(reader, start)?,
            [b'O', b'g', b'g', b'S', ..] => ogg::open(reader, start)?,
            [0x1a, 0x45, 0xdf, 0xa3, ..] => matroska::open(reader, start)?,
            [0x30, 0x26, 0xb2, 0x75, ..] => asf::open(reader, start)?,
            [b'F', b'O', b'R', b'M', ..] => aiff::open(reader, start)?,
            [b'c', b'a', b'f', b'f', ..] => caf::open(reader, start)?,
            [_, _, _, _, kind @ ..] if is_mp4(kind) => mp4::open(reader, start)?,
            [b'D', b'T', b'S', b'H', b'D', b'H', b'D', b'R', ..] => dtshd(reader, start)?,
            _ if !is_lossless(head) => {
                let end = reader.length();
                frames::open(reader, start, end)?
            }
            _ => {
                let lossless = sonkore_lossless::Stream::open(reader.into_source(), correction)?;
                let i = lossless.info();
                if i.dsd {
                    return unsupported("DSD inside WavPack");
                }
                let info = Info {
                    codec: i.format.codec(),
                    rate: i.rate,
                    channels: i.channels,
                    bits: i.bits,
                    float: i.float,
                    lossless: i.lossless,
                    frames: Some(i.frames),
                };
                return Ok(Stream { info, sound: Sound::Lossless(lossless) });
            }
        };
        let track = Track::new(found);
        Ok(Stream { info: track.info().clone(), sound: Sound::Track(Box::new(track)) })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Up to `out.len() / channels` frames as s32, left-justified; 0 at the
    /// end. Floating point is rounded and clipped to it.
    pub fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        match &mut self.sound {
            Sound::Lossless(stream) => stream.read_i32(out),
            Sound::Track(track) => track.read_i32(out),
        }
    }

    /// Up to `out.len() / channels` frames, 1.0 being full scale: exact.
    pub fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        match &mut self.sound {
            Sound::Lossless(stream) => stream.read_f64(out),
            Sound::Track(track) => track.read_f64(out),
        }
    }

    /// Goes to `frame` (or the end) and returns where it is.
    pub fn seek(&mut self, frame: u64) -> Result<u64> {
        match &mut self.sound {
            Sound::Lossless(stream) => stream.seek(frame),
            Sound::Track(track) => track.seek(frame),
        }
    }
}

/// A DTS-HD file: chunks around the frames.
fn dtshd(mut reader: Reader, start: u64) -> Result<track::Found> {
    let Some(file) = sonkore_dts::dtshd::parse(reader.get(start, 1 << 20)?) else {
        return invalid("a DTS-HD file without sound");
    };
    let end = if file.len == 0 { reader.length() } else { (start + file.start).saturating_add(file.len) };
    // (Its frames are of the rate it says, if it says what is the encoder's.)
    let trim = file.frames.map(|frames| frames::Trim { delay: file.delay.unwrap_or(0).into(), frames });
    frames::open_trimmed(reader, start + file.start, end, trim)
}

/// What `sonkore_lossless` opens.
fn is_lossless(head: &[u8]) -> bool {
    const FIRST: [&[u8]; 5] = [b"fLaC", b"wvpk", b"MAC ", b"TTA1", b"tBaK"];
    FIRST.iter().any(|magic| head.starts_with(magic))
}

/// The atoms that an MP4 or QuickTime file may start with.
fn is_mp4(kind: &[u8]) -> bool {
    const FIRST: [&[u8]; 7] = [b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot"];
    kind.get(..4).is_some_and(|kind| FIRST.contains(&kind))
}

fn unsupported<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(why.into()))
}

fn invalid<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(why.into()))
}

/// Rates and channels that a file may really have.
fn check(rate: f64, channels: u32) -> Result<(u32, usize)> {
    if !(1.0..=6_144_000.0).contains(&rate) || !(1..=64).contains(&channels) {
        return invalid(format!("{rate} Hz with {channels} channels"));
    }
    Ok((rate.round() as u32, channels as usize))
}
