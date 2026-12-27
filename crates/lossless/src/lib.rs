//! Lossless formats decoded here, in Rust: FLAC, WavPack, Monkey's Audio
//! (APE), TAK and TTA; and the packets of ALAC, FLAC and TrueHD for the files
//! that carry other formats too (`sonkore_media`). What comes out is the
//! original recording, sample for sample: the tests compare it bit by bit with
//! what was compressed.
//!
//! Each format reads its file in blocks of its own ([`Blocks`]); [`Stream`]
//! hands them out as any number of frames and seeks to the exact one. A block
//! whose checksum is wrong plays as silence of the same length: never noise,
//! and what follows stays in its place.

pub mod alac;
mod ape;
mod bits;
mod crc32;
pub mod flac;
pub mod mlp;
mod tak;
mod tta;
mod wavpack;
mod window;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// A file to decode: on disk or in memory.
pub trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

pub type Input = Box<dyn Source>;

#[derive(Debug)]
pub enum Error {
    /// The file is right, but this kind of it is not decoded here (DSD inside
    /// WavPack, an encrypted TTA): another decoder may.
    Unsupported(String),
    /// Not such a file, or its header is damaged.
    Invalid(String),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(why) | Error::Invalid(why) => f.write_str(why),
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn unsupported<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(why.into()))
}

fn invalid<T>(why: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(why.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Flac,
    WavPack,
    Ape,
    Tak,
    Tta,
}

impl Format {
    /// The codec's short name.
    pub fn codec(self) -> &'static str {
        match self {
            Format::Flac => "FLAC",
            Format::WavPack => "WavPack",
            Format::Ape => "APE",
            Format::Tak => "TAK",
            Format::Tta => "TTA",
        }
    }
}

/// The file extensions decoded here.
pub const EXTENSIONS: [&str; 5] = ["ape", "flac", "tak", "tta", "wv"];

pub fn handles_extension(extension: &str) -> bool {
    EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(extension))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub format: Format,
    /// Of DSD, an eighth of its samples: a frame holds eight of each channel.
    pub rate: u32,
    pub channels: usize,
    /// Of the original samples; 32 for floating point.
    pub bits: u32,
    pub float: bool,
    /// Not PCM: only [`Stream::read_dsd`] reads it. (WavPack can hold it.)
    pub dsd: bool,
    /// False for WavPack's lossy files without their correction file.
    pub lossless: bool,
    pub frames: u64,
}

/// A format's own blocks, one after another.
trait Blocks: Send {
    /// Decodes the next block into `out` (emptied first): interleaved, s32
    /// left-justified, or the bits of f32 when the file is floating point.
    /// False at the end.
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool>;
    /// Makes the next block the one that holds `frame` and returns that
    /// block's first frame.
    fn seek(&mut self, frame: u64) -> Result<u64>;
}

/// Eight samples of DSD that make no sound.
pub const DSD_SILENCE: u8 = 0x69;

/// A file being decoded.
pub struct Stream {
    info: Info,
    blocks: Box<dyn Blocks>,
    block: Vec<i32>,
    /// Samples of `block` already handed out.
    read: usize,
    /// Frames handed out, or skipped to.
    position: u64,
    /// Frames still to drop after a seek.
    skip: u64,
}

/// Where a WavPack file's correction would be: beside it, `.wvc`.
pub fn correction_path(path: &Path) -> Option<PathBuf> {
    let extension = path.extension()?.to_str()?;
    let correction = match extension {
        "WV" => "WVC",
        _ if extension.eq_ignore_ascii_case("wv") => "wvc",
        _ => return None,
    };
    Some(path.with_extension(correction))
}

impl Stream {
    /// Opens a file on disk, with its correction if it has one.
    pub fn open_path(path: &Path) -> Result<Stream> {
        let correction = || Some(Box::new(File::open(correction_path(path)?).ok()?) as Input);
        Stream::open(Box::new(File::open(path)?), correction)
    }

    /// `correction` opens the file's companion (WavPack's .wvc, which turns
    /// a lossy file into the original), if there is one.
    pub fn open(mut source: Input, correction: impl FnOnce() -> Option<Input>) -> Result<Stream> {
        let start = audio_start(&mut source)?;
        let mut magic = [0; 16];
        let got = read_up_to(&mut source, &mut magic)?;
        source.seek(SeekFrom::Start(start))?;
        let (info, blocks): (Info, Box<dyn Blocks>) = match &magic[..got] {
            [b'f', b'L', b'a', b'C', ..] => flac::open(source, start)?,
            [b'w', b'v', b'p', b'k', ..] => wavpack::open(source, start, correction())?,
            [b'M', b'A', b'C', b' ' | b'F', ..] => ape::open(source, start)?,
            [b't', b'B', b'a', b'K', ..] => tak::open(source, start)?,
            [b'T', b'T', b'A', b'1', ..] => tta::open(source, start)?,
            _ => return invalid("not a file of a known lossless format"),
        };
        Ok(Stream { info, blocks, block: Vec::new(), read: 0, position: 0, skip: 0 })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The samples decoded and not handed out yet; empty at the end.
    fn ready(&mut self) -> Result<&[i32]> {
        let channels = self.info.channels;
        while self.read >= self.block.len() {
            self.read = 0;
            self.block.clear();
            if self.position >= self.info.frames || !self.blocks.next(&mut self.block)? {
                return Ok(&[]);
            }
            let frames = (self.block.len() / channels) as u64;
            let dropped = self.skip.min(frames);
            self.skip -= dropped;
            self.read = dropped as usize * channels;
        }
        let left = usize::try_from((self.info.frames - self.position).saturating_mul(channels as u64));
        let end = self.block.len().min(self.read.saturating_add(left.unwrap_or(usize::MAX)));
        Ok(&self.block[self.read..end])
    }

    fn read_with<T>(&mut self, out: &mut [T], convert: impl Fn(i32) -> T) -> Result<usize> {
        let channels = self.info.channels;
        let wanted = out.len() / channels * channels;
        let mut done = 0;
        while done < wanted {
            let ready = self.ready()?;
            if ready.is_empty() {
                break;
            }
            let n = ready.len().min(wanted - done);
            for (out, &sample) in out[done..done + n].iter_mut().zip(ready) {
                *out = convert(sample);
            }
            done += n;
            self.read += n;
            self.position += (n / channels) as u64;
        }
        Ok(done / channels)
    }

    /// Up to `out.len() / channels` frames as s32, left-justified; 0 at the
    /// end. Floating point is clipped to it.
    pub fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        if self.info.dsd {
            return unsupported("DSD inside WavPack");
        }
        if self.info.float {
            // (`as` clips, and turns a NaN into silence.)
            self.read_with(out, |s| (f64::from(f32::from_bits(s as u32)) * 2_147_483_648.0) as i32)
        } else {
            self.read_with(out, |s| s)
        }
    }

    /// Up to `out.len() / channels` frames, 1.0 being full scale: exact.
    pub fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        if self.info.dsd {
            return unsupported("DSD inside WavPack");
        }
        if self.info.float {
            self.read_with(out, |s| f64::from(f32::from_bits(s as u32)))
        } else {
            self.read_with(out, |s| f64::from(s) / 2_147_483_648.0)
        }
    }

    /// Up to `out.len() / channels` frames of DSD, the first of a byte's eight
    /// samples in its highest bit.
    pub fn read_dsd(&mut self, out: &mut [u8]) -> Result<usize> {
        if !self.info.dsd {
            return unsupported("it is not DSD");
        }
        self.read_with(out, |s| s as u8)
    }

    /// Goes to `frame` (or the end) and returns where it is.
    pub fn seek(&mut self, frame: u64) -> Result<u64> {
        let frame = frame.min(self.info.frames);
        self.block.clear();
        self.read = 0;
        self.position = frame;
        self.skip = 0;
        if frame < self.info.frames {
            self.skip = frame - self.blocks.seek(frame)?.min(frame);
        }
        Ok(frame)
    }
}

/// Where the audio starts: after an ID3v2 tag, which some programs put in
/// front of any file.
pub fn audio_start(source: &mut Input) -> Result<u64> {
    let mut start = 0;
    // (Two tags in a row have been seen; more is not a music file.)
    for _ in 0..4 {
        source.seek(SeekFrom::Start(start))?;
        let mut head = [0; 10];
        if read_up_to(source, &mut head)? < 10 || &head[..3] != b"ID3" || head[6..].iter().any(|&b| b >= 0x80) {
            break;
        }
        let size = head[6..].iter().fold(0u64, |size, &b| size << 7 | u64::from(b));
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        start += 10 + size + footer;
    }
    source.seek(SeekFrom::Start(start))?;
    Ok(start)
}

/// Reads until `buffer` is full or the file ends; returns how much.
fn read_up_to(source: &mut (impl Read + ?Sized), buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut done = 0;
    while done < buffer.len() {
        match source.read(&mut buffer[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
