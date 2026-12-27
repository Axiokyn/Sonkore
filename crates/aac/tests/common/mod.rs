//! What the tests and the examples share: the packets of a file, and
//! measures of how alike two sounds are.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use sonkore_aac::{Decoder, adts};
use sonkore_fft::{Complex, RealFft};

/// Where the files of the tests are.
pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

pub fn sample(name: &str) -> Stream {
    Stream::open(&folder().join(name)).unwrap()
}

/// A stream taken out of its file.
pub struct Stream {
    pub config: Vec<u8>,
    pub packets: Vec<Vec<u8>>,
}

impl Stream {
    pub fn open(path: &Path) -> Result<Stream, String> {
        Stream::read(&std::fs::read(path).map_err(|e| e.to_string())?)
    }

    pub fn read(data: &[u8]) -> Result<Stream, String> {
        if data.get(4..8) == Some(b"ftyp") { mp4(data) } else { bare(data) }
    }

    pub fn decoder(&self) -> Result<Decoder, String> {
        let first: Vec<&[u8]> = self.packets.iter().take(8).map(|p| &p[..]).collect();
        Decoder::new(&self.config, &first).map_err(|e| e.to_string())
    }

    /// All of it, with silence where a packet fails, and how many did.
    pub fn decode(&self) -> Result<(Decoder, Vec<f64>, usize), String> {
        let mut decoder = self.decoder()?;
        let (mut out, mut failed) = (Vec::new(), 0);
        for packet in &self.packets {
            if decoder.decode(packet, &mut out).is_err() {
                failed += 1;
                out.resize(out.len() + decoder.info().frame * decoder.info().channels, 0.0);
            }
        }
        Ok((decoder, out, failed))
    }
}

/// An ADTS file, maybe with a tag before or something else in between.
fn bare(data: &[u8]) -> Result<Stream, String> {
    let mut stream = Stream { config: Vec::new(), packets: Vec::new() };
    let mut at = 0;
    if data.starts_with(b"ID3") && data.len() > 10 {
        at = 10 + data[6..10].iter().fold(0, |size, b| size << 7 | usize::from(b & 127));
    }
    while at + adts::HEADER <= data.len() {
        let next = adts::header(&data[at..]).ok().filter(|h| at + h.frame <= data.len());
        // Two in a row, or it is chance.
        let next = next.filter(|h| {
            let after = &data[at + h.frame..];
            after.len() < adts::HEADER || adts::header(after).is_ok()
        });
        let Some(header) = next else {
            at += 1;
            continue;
        };
        if stream.config.is_empty() {
            stream.config = header.config.to_vec();
        }
        if header.blocks == 1 {
            stream.packets.push(data[at + header.header..at + header.frame].to_vec());
        }
        at += header.frame;
    }
    if stream.packets.is_empty() { Err("no packets".into()) } else { Ok(stream) }
}

/// The boxes inside one: their names and contents.
fn boxes(data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(head) = data.get(at..at + 8) {
        let mut size = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        let mut from = 8;
        if size == 1 && data.len() >= at + 16 {
            size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
            from = 16;
        }
        let end = if size == 0 { data.len() } else { at.saturating_add(size).min(data.len()) };
        if end < at + from {
            break;
        }
        found.push((&head[4..8], &data[at + from..end]));
        at = end;
    }
    found
}

fn inside<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let Some((first, rest)) = path.split_first() else { return Some(data) };
    boxes(data).into_iter().find(|b| b.0 == *first).and_then(|b| inside(b.1, rest))
}

fn mp4(data: &[u8]) -> Result<Stream, String> {
    let number =
        |b: &[u8], at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
    let moov = inside(data, &[b"moov"]).ok_or("no moov")?;
    for (_, track) in boxes(moov).into_iter().filter(|b| b.0 == b"trak") {
        let Some(table) = inside(track, &[b"mdia", b"minf", b"stbl"]) else { continue };
        let Some(about) = inside(table, &[b"stsd"]) else { continue };
        let Some(esds) = about.windows(4).position(|w| w == b"esds") else { continue };
        let Some(config) = specific(&about[esds + 8..]) else { continue };
        let (Some(sizes), Some(runs)) = (inside(table, &[b"stsz"]), inside(table, &[b"stsc"])) else { continue };
        let short = inside(table, &[b"stco"]);
        let chunks: Vec<usize> = match (short, inside(table, &[b"co64"])) {
            (Some(t), _) => (0..number(t, 4)).map(|i| number(t, 8 + 4 * i)).collect(),
            (_, Some(t)) => (0..number(t, 4)).map(|i| number(t, 12 + 8 * i)).collect(),
            _ => continue,
        };
        let count = number(sizes, 8);
        let size = |i: usize| if number(sizes, 4) != 0 { number(sizes, 4) } else { number(sizes, 12 + 4 * i) };
        let mut packets = Vec::new();
        let (mut run, mut sample) = (0, 0);
        for (chunk, &offset) in chunks.iter().enumerate() {
            while run + 1 < number(runs, 4) && number(runs, 8 + 12 * (run + 1)) <= chunk + 1 {
                run += 1;
            }
            let mut at = offset;
            for _ in 0..number(runs, 8 + 12 * run + 4) {
                if sample == count {
                    break;
                }
                let end = at + size(sample);
                packets.push(data.get(at..end).ok_or("cut short")?.to_vec());
                (at, sample) = (end, sample + 1);
            }
        }
        return Ok(Stream { config, packets });
    }
    Err("no AAC track".into())
}

/// The `AudioSpecificConfig` in the descriptors of an `esds`.
fn specific(mut data: &[u8]) -> Option<Vec<u8>> {
    loop {
        let (&tag, rest) = data.split_first()?;
        data = rest;
        let mut size = 0;
        loop {
            let (&byte, rest) = data.split_first()?;
            data = rest;
            size = size << 7 | usize::from(byte & 127);
            if byte & 128 == 0 {
                break;
            }
        }
        data = match tag {
            3 => {
                let flags = *data.get(2)?;
                data.get(3 + if flags & 128 != 0 { 2 } else { 0 }..)?
            }
            4 => data.get(13..)?,
            5 => return data.get(..size).map(<[u8]>::to_vec),
            _ => data.get(size..)?,
        };
    }
}

/// The samples and the shape of a WAV or of bare 16-bit samples.
pub struct Wave {
    pub rate: u32,
    pub channels: usize,
    pub bits: u32,
    pub samples: Vec<f64>,
}

impl Wave {
    pub fn open(path: &Path) -> Result<Wave, String> {
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        if !data.starts_with(b"RIFF") {
            let samples = data.as_chunks::<2>().0.iter().map(|b| f64::from(i16::from_le_bytes(*b)) / 32768.0);
            return Ok(Wave { rate: 0, channels: 0, bits: 16, samples: samples.collect() });
        }
        let (mut at, mut format) = (12, &data[..0]);
        while let Some(head) = data.get(at..at + 8) {
            let size = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
            let body = &data[at + 8..(at + 8 + size).min(data.len())];
            match &head[..4] {
                b"fmt " => format = body,
                b"data" => {
                    let bits = u32::from(format[14]);
                    let samples = match bits {
                        16 => body
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| f64::from(i16::from_le_bytes(*b)) / 32768.0)
                            .collect(),
                        24 => {
                            let whole = |b: &[u8; 3]| i32::from_le_bytes([0, b[0], b[1], b[2]]);
                            body.as_chunks::<3>().0.iter().map(|b| f64::from(whole(b)) / 2147483648.0).collect()
                        }
                        _ => return Err(format!("a WAV of {bits} bits")),
                    };
                    let rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
                    return Ok(Wave { rate, channels: usize::from(format[2]), bits, samples });
                }
                _ => {}
            }
            at += 8 + size + size % 2;
        }
        Err("no samples".into())
    }
}

/// How far two sounds are: the effective value of the difference and its
/// largest, both of full scale. `a` is moved by `delay` samples.
pub fn difference(a: &[f64], b: &[f64]) -> (f64, f64) {
    let count = a.len().min(b.len()).max(1);
    let (sum, most) = a.iter().zip(b).fold((0.0, 0.0f64), |(sum, most), (a, b)| {
        let d = (a - b).abs();
        (sum + d * d, most.max(d))
    });
    ((sum / count as f64).sqrt(), most)
}

pub fn db(x: f64) -> f64 {
    20.0 * x.max(1e-20).log10()
}

pub const SIZE: usize = 2048;

/// The mean power of a sound at each frequency, so that a full wave's adds up
/// to a half.
pub fn powers(sound: impl Iterator<Item = f64>) -> Vec<f64> {
    let sound: Vec<f64> = sound.collect();
    let mut fft = RealFft::new(SIZE);
    let (mut powers, mut out) = (vec![0.0; SIZE / 2 + 1], vec![Complex::ZERO; SIZE / 2 + 1]);
    let blocks = sound.windows(SIZE).step_by(SIZE / 2);
    let scale = 4.0 / (SIZE * SIZE * blocks.len().max(1)) as f64;
    for block in blocks {
        let window = |(i, x): (usize, &f64)| x * (std::f64::consts::PI * (i as f64 + 0.5) / SIZE as f64).sin();
        let block: Vec<f64> = block.iter().enumerate().map(window).collect();
        fft.forward(&block, &mut out);
        powers.iter_mut().zip(&out).for_each(|(p, x)| *p += scale * (x.re * x.re + x.im * x.im));
    }
    powers
}

/// The noise that AAC makes up is each time another: what has to be the same
/// is its level. The largest difference in a band of a third of an octave.
pub fn levels(ours: &[f64], theirs: &[f64], channels: usize) -> f64 {
    let mut worst = 0.0f64;
    for channel in 0..channels {
        let [a, b] = [ours, theirs].map(|sound| powers(sound.iter().skip(channel).step_by(channels).copied()));
        let mut from = 16;
        while from < SIZE / 2 {
            let to = (from * 5 / 4).min(SIZE / 2);
            let sum = |p: &[f64]| p[from..to].iter().sum::<f64>() + 1e-9;
            worst = worst.max((10.0 * (sum(&a) / sum(&b)).log10()).abs());
            from = to;
        }
    }
    worst
}

/// What FFmpeg makes of a file, every packet of it, in 64 bits.
pub fn ffmpeg(path: &Path, more: &[&str]) -> Result<Vec<f64>, String> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-flags2", "+skip_manual", "-i"])
        .arg(path)
        .args(more)
        .args(["-map", "0:a:0", "-f", "f64le", "-"])
        .output()
        .map_err(|e| e.to_string())?;
    if out.stdout.is_empty() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(out.stdout.as_chunks::<8>().0.iter().map(|b| f64::from_le_bytes(*b)).collect())
}
