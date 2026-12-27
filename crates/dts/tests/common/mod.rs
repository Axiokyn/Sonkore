//! What the tests and the examples share.
#![allow(dead_code)]

#[path = "../../src/tables/huffman.rs"]
mod books;
pub mod core;
pub mod express;
pub mod made;
pub mod master;
pub mod write;

use std::ops::Range;
use std::path::Path;
use std::process::Command;

use sonkore_dts::{Decoder, dtshd, packets};

/// A file, apart into its packets.
pub struct Stream {
    pub data: Vec<u8>,
    pub ranges: Vec<Range<usize>>,
    pub file: Option<dtshd::File>,
}

/// What comes out of a stream, interleaved.
pub enum Sound {
    Real(Vec<f64>),
    Exact(Vec<i32>),
}

pub struct Decoded {
    pub decoder: Decoder,
    pub sound: Sound,
    /// Packets that were errors.
    pub failed: usize,
}

impl Stream {
    pub fn open(path: &Path) -> Result<Stream, String> {
        std::fs::read(path).map(Stream::new).map_err(|e| e.to_string())
    }

    pub fn new(data: Vec<u8>) -> Stream {
        let file = dtshd::parse(&data);
        let (start, end) = match &file {
            Some(f) => (f.start as usize, if f.len > 0 { (f.start + f.len) as usize } else { data.len() }),
            None => (0, data.len()),
        };
        let end = end.min(data.len());
        let ranges = packets(&data[start..end]).map(|r| r.start + start..r.end + start).collect();
        Stream { data, ranges, file }
    }

    /// The frames of sound that players take of the ones that come out, by
    /// what the file says, if it says it.
    pub fn trimmed(&self, frames: usize) -> Range<usize> {
        let start = self.file.and_then(|f| f.delay).unwrap_or(0) as usize;
        let end = self.file.and_then(|f| f.frames).map_or(frames, |n| start + n as usize);
        start.min(frames)..end.min(frames)
    }

    pub fn packets(&self) -> Vec<&[u8]> {
        self.ranges.iter().map(|r| &self.data[r.clone()]).collect()
    }

    pub fn decoder(&self) -> Result<Decoder, String> {
        let packets = self.packets();
        Decoder::new(&packets[..packets.len().min(16)]).map_err(|e| e.to_string())
    }

    pub fn decode(&self) -> Result<Decoded, String> {
        let mut decoder = self.decoder()?;
        let mut failed = 0;
        let lossless = decoder.info().lossless;
        let (mut real, mut exact) = (Vec::new(), Vec::new());
        for packet in self.packets() {
            let done =
                if lossless { decoder.decode_exact(packet, &mut exact) } else { decoder.decode(packet, &mut real) };
            failed += usize::from(done.is_err());
        }
        Ok(Decoded { decoder, sound: if lossless { Sound::Exact(exact) } else { Sound::Real(real) }, failed })
    }
}

impl Sound {
    pub fn real(self) -> Vec<f64> {
        match self {
            Sound::Real(sound) => sound,
            Sound::Exact(_) => panic!("lossless"),
        }
    }

    pub fn exact(self) -> Vec<i32> {
        match self {
            Sound::Exact(sound) => sound,
            Sound::Real(_) => panic!("not lossless"),
        }
    }
}

pub fn db(ratio: f64) -> f64 {
    20.0 * ratio.max(1e-20).log10()
}

/// The loudness of a sound, and of its difference from another: the mean and
/// the highest, in dB under full scale.
pub fn difference(a: &[f64], b: &[f64]) -> (f64, f64) {
    let (sum, most) = a.iter().zip(b).fold((0.0, 0f64), |(sum, most), (a, b)| {
        let d = a - b;
        (sum + d * d, most.max(d.abs()))
    });
    (db((sum / a.len().max(1) as f64).sqrt()), db(most))
}

/// What FFmpeg makes of a file, in one of its raw formats. Without the special
/// instructions of the processor: with them (up to 8.0, on x86) it puts the
/// samples of a bass channel at 1/128 of the rate in the wrong order, by
/// fours.
pub fn ffmpeg(path: &Path, format: &str) -> Result<Vec<u8>, String> {
    let done = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-cpuflags", "0"])
        .args(if path.extension().is_some_and(|e| e == "dts") { &["-f", "dts", "-i"][..] } else { &["-i"] })
        .arg(path)
        .args(["-f", format, "-"])
        .output()
        .map_err(|e| e.to_string())?;
    if done.stdout.is_empty() { Err(String::from_utf8_lossy(&done.stderr).into_owned()) } else { Ok(done.stdout) }
}

pub fn floats(data: &[u8]) -> Vec<f64> {
    data.chunks_exact(4).map(|b| f64::from(f32::from_le_bytes(b.try_into().unwrap()))).collect()
}

pub fn doubles(data: &[u8]) -> Vec<f64> {
    data.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect()
}

pub fn integers(data: &[u8]) -> Vec<i32> {
    data.chunks_exact(4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).collect()
}

/// Something to encode: in each channel a tone that goes up, clicks and noise
/// that comes and goes.
pub fn original(rate: u32, channels: usize, frames: usize) -> Vec<f64> {
    let mut dice = Dice(77);
    let mut sound = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let t = i as f64 / f64::from(rate);
        for ch in 0..channels {
            let bass = channels == 6 && ch == 3;
            let (low, up) = if bass { (40.0, 20.0) } else { (40.0 + 60.0 * ch as f64, f64::from(rate) / 8.0) };
            let tone = (std::f64::consts::TAU * (low + up * t) * t).sin();
            let noise = dice.below(20001) as f64 / 10000.0 - 1.0;
            let click = if (i + 300 * ch) % 5000 < 9 { 0.3 } else { 0.0 };
            let more = noise * 0.1 * (0.5 + 0.5 * (9.0 * t + ch as f64).sin()) + click;
            sound.push(0.3 * tone + if bass { 0.0 } else { more });
        }
    }
    sound
}

/// A number for all of some data (FNV-1a).
pub fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Samples of each sound that are kept to compare with.
pub const KEPT: usize = 100;

/// The place of each of them.
pub fn kept(len: usize, channels: usize) -> impl Iterator<Item = usize> {
    (0..KEPT).map(move |k| (k * len / KEPT + k % channels).min(len - 1))
}

/// Numbers with nothing to do with each other, the same each time.
pub struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }
}
