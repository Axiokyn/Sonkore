//! What the tests and the examples share: the packets of a file, and
//! measures of how alike two sounds are.
#![allow(dead_code)]

pub mod writer;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sonkore_ac3::{Decoder, Header};
use sonkore_fft::Dct4;

/// Of the sound that the tests know, there is one of every so many samples.
pub const STEP: usize = 41;

/// Where the files of the tests are.
pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

pub fn sample(name: &str) -> Stream {
    Stream::open(&folder().join(name)).unwrap()
}

/// The packets of a file without a container.
pub struct Stream {
    pub packets: Vec<Vec<u8>>,
}

impl Stream {
    pub fn open(path: &Path) -> Result<Stream, String> {
        Stream::read(&std::fs::read(path).map_err(|e| e.to_string())?)
    }

    pub fn read(data: &[u8]) -> Result<Stream, String> {
        let mut packets: Vec<Vec<u8>> = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let Some(header) = Header::parse(&data[at..]).filter(|h| at + h.len <= data.len()) else {
                at += 1;
                continue;
            };
            let frame = &data[at..at + header.len];
            match packets.last_mut() {
                Some(packet) if !header.starts() => packet.extend_from_slice(frame),
                _ if header.starts() => packets.push(frame.to_vec()),
                _ => {}
            }
            at += header.len;
        }
        if packets.is_empty() { Err("no packets".into()) } else { Ok(Stream { packets }) }
    }

    pub fn decoder(&self) -> Result<Decoder, String> {
        let first: Vec<&[u8]> = self.packets.iter().take(8).map(|p| &p[..]).collect();
        Decoder::new(&first).map_err(|e| e.to_string())
    }

    /// All of it, with silence where a packet fails, and how many did.
    pub fn decode(&self) -> Result<(Decoder, Vec<f64>, usize), String> {
        self.decode_with(true, true)
    }

    /// With or without the noise that we make up, and what hides that before
    /// the transients.
    pub fn decode_with(&self, noise: bool, hides: bool) -> Result<(Decoder, Vec<f64>, usize), String> {
        let mut decoder = self.decoder()?;
        decoder.noise(noise);
        decoder.hides(hides);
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

/// What FFmpeg decodes, without the compression it applies by itself.
pub fn ffmpeg(path: &Path, before: &[&str]) -> Result<Vec<f64>, String> {
    let output = Command::new("/usr/bin/ffmpeg")
        .args(["-v", "error", "-threads", "1", "-drc_scale", "0"])
        .args(before)
        .arg("-i")
        .arg(path)
        .args(["-map", "0:a:0", "-f", "f64le", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.stdout.is_empty() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("FFmpeg: {}", said.lines().next().unwrap_or_default()));
    }
    Ok(output.stdout.as_chunks::<8>().0.iter().map(|b| f64::from_le_bytes(*b)).collect())
}

/// An amplitude in decibels, of which full scale is 0.
pub fn db(x: f64) -> f64 {
    20.0 * x.max(1e-20).log10()
}

pub fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|x| x * x).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// The mean and the greatest difference.
pub fn difference(a: &[f64], b: &[f64]) -> (f64, f64) {
    let gaps: Vec<f64> = a.iter().zip(b).map(|(a, b)| a - b).collect();
    (rms(&gaps), gaps.iter().fold(0.0, |m, x| m.max(x.abs())))
}

/// One channel of several interleaved ones.
pub fn channel(x: &[f64], channel: usize, channels: usize) -> Vec<f64> {
    x[channel..].iter().step_by(channels).copied().collect()
}

/// The transform of the encoder. It keeps the power, so that what a decoder
/// adds to some coefficients is found in them and only in them.
pub struct Analysis {
    long: Dct4,
    short: Dct4,
    window: Vec<f64>,
}

impl Analysis {
    pub fn new() -> Analysis {
        Analysis { long: Dct4::new(256), short: Dct4::new(128), window: window() }
    }

    /// The coefficients of the block that starts at `x`, of 512 samples; with
    /// `short`, those of its two halves one after the other.
    pub fn block(&mut self, x: &[f64], short: bool) -> [f64; 256] {
        let mut flat = [0.0; 256];
        for n in 0..128 {
            let w = |i: usize| x[i] * if i < 256 { self.window[i] } else { self.window[511 - i] };
            flat[128 + n] = w(n) - w(255 - n);
            flat[n] = -w(383 - n) - w(384 + n);
        }
        let mut out = [0.0; 256];
        if short {
            self.short.transform(&flat[128..], &mut out[..128]);
            self.short.transform(&flat[..128], &mut out[128..]);
            out.iter_mut().for_each(|x| *x /= 8.0);
        } else {
            self.long.transform(&flat, &mut out);
            out.iter_mut().for_each(|x| *x /= 128f64.sqrt());
        }
        out
    }
}

/// Table 6.33 of the standard by its formula.
pub fn window() -> Vec<f64> {
    let bessel = |x: f64| {
        (1..80)
            .fold((1.0, 1.0), |(sum, t), k| {
                let t = t * x * x / 4.0 / f64::from(k * k);
                (sum + t, t)
            })
            .0
    };
    let at = |i: usize| bessel(5.0 * std::f64::consts::PI * (1.0 - (i as f64 / 128.0 - 1.0).powi(2)).sqrt());
    let all: f64 = (0..=256).map(at).sum();
    (0..256)
        .scan(0.0, |sum, i| {
            *sum += at(i);
            Some((*sum / all).sqrt())
        })
        .collect()
}

/// How two decoders differ in one channel, coefficient by coefficient.
#[derive(Default)]
pub struct Gap {
    /// The mean difference, as an amplitude, where there is no made up noise.
    pub mean: f64,
    /// The blocks with one above -90 dB there, of all.
    pub loud: usize,
    pub blocks: usize,
    /// The mean difference with those blocks too.
    pub all: f64,
    /// Of the coefficients, those that have noise.
    pub noisy: f64,
    /// How loud the others are in each of the two.
    pub ours: f64,
    pub theirs: f64,
}

/// `noisy` is `quiet` plus the noise that we make up, which is random.
pub fn gap(quiet: &[f64], noisy: &[f64], theirs: &[f64]) -> Gap {
    let mut analysis = Analysis::new();
    let n = quiet.len().min(noisy.len()).min(theirs.len());
    let noise: Vec<f64> = noisy[..n].iter().zip(quiet).map(|(a, b)| a - b).collect();
    let rest: Vec<f64> = theirs[..n].iter().zip(quiet).map(|(a, b)| a - b).collect();
    let mut gap = Gap::default();
    let (mut sum, mut count) = (0.0, 0);
    // The last block leans on what is not there.
    for start in (0..n.saturating_sub(512)).step_by(256) {
        let kinds = [false, true].map(|short| {
            let noise = analysis.block(&noise[start..], short);
            let rest = analysis.block(&rest[start..], short);
            let ours = analysis.block(&noisy[start..], short);
            let theirs = analysis.block(&theirs[start..], short);
            let (mut count, mut sums) = (0, [0.0; 3]);
            for (((noise, rest), ours), theirs) in noise.iter().zip(rest).zip(ours).zip(theirs) {
                if noise.abs() > 1e-12 {
                    count += 1;
                    sums[1] += ours * ours;
                    sums[2] += theirs * theirs;
                } else {
                    sums[0] += rest * rest;
                }
            }
            (count, sums)
        });
        // Of the two transforms, the one that was used has less noise.
        let (noisy, sums) = if kinds[1].0 < kinds[0].0 { kinds[1] } else { kinds[0] };
        gap.blocks += 1;
        gap.all += sums[0];
        if sums[0] / 256.0 > 1e-9 {
            gap.loud += 1;
        } else {
            sum += sums[0];
        }
        count += noisy;
        gap.ours += sums[1];
        gap.theirs += sums[2];
    }
    let all = (gap.blocks * 256).max(1) as f64;
    gap.mean = (sum / all).sqrt();
    gap.all = (gap.all / all).sqrt();
    gap.noisy = count as f64 / all;
    gap.ours = (gap.ours / all).sqrt();
    gap.theirs = (gap.theirs / all).sqrt();
    gap
}
