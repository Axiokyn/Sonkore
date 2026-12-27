//! What the tests and the examples share: the packets of a file, and
//! measures of how alike two sounds are.
#![allow(dead_code)]

pub mod container;
pub mod dice;

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;

use sonkore_fft::{Complex, RealFft};
use sonkore_wma::Decoder;
use sonkore_wma::asf::{Format, Reader};

/// Where the files of the tests are.
pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

pub fn sample(name: &str) -> Stream {
    Stream::open(&folder().join(name)).unwrap()
}

/// A stream taken out of its file.
pub struct Stream {
    pub format: Format,
    pub packets: Vec<Vec<u8>>,
    /// In ms, of each packet.
    pub times: Vec<u64>,
    pub duration: Option<u64>,
}

impl Stream {
    pub fn open(path: &Path) -> Result<Stream, String> {
        let file = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
        let mut reader = Reader::open(file).map_err(|e| e.to_string())?;
        let mut stream = Stream {
            format: reader.format().clone(),
            packets: Vec::new(),
            times: Vec::new(),
            duration: reader.duration(),
        };
        let mut data = Vec::new();
        while let Some(time) = reader.next(&mut data).map_err(|e| e.to_string())? {
            stream.packets.push(data.clone());
            stream.times.push(time);
        }
        Ok(stream)
    }

    pub fn channels(&self) -> usize {
        usize::from(self.format.channels)
    }

    pub fn decoder(&self) -> Result<Decoder, String> {
        Decoder::new(&self.format).map_err(|e| e.to_string())
    }

    /// All the sound, with the noise that FFmpeg makes up, and how many
    /// packets failed.
    pub fn decode(&self) -> Result<(Vec<f64>, usize), String> {
        let mut decoder = self.decoder()?;
        decoder.count_noise();
        let mut sound = Vec::new();
        let failed = self.packets.iter().filter(|packet| decoder.decode(packet, &mut sound).is_err()).count();
        decoder.finish(&mut sound);
        Ok((sound, failed))
    }

    /// Writes it as a file of its own.
    pub fn file(&self) -> Vec<u8> {
        let format = &self.format;
        let wave = container::Wave {
            tag: format.tag,
            channels: format.channels,
            rate: format.rate,
            bytes_per_second: format.bytes_per_second,
            block_align: format.block_align,
            bits: format.bits,
            extra: &format.extra,
        };
        let packets: Vec<_> = self.times.iter().copied().zip(self.packets.iter().cloned()).collect();
        let size = self.packets.iter().map(Vec::len).max().unwrap_or(0) + 30;
        let shape = container::Shape { size, ..container::PLAIN };
        container::write(&wave, &packets, &shape, self.duration.unwrap_or(1))
    }
}

/// How far two sounds are: the effective value of the difference and its
/// largest, both of full scale.
pub fn difference(a: &[f64], b: &[f64]) -> (f64, f64) {
    let count = a.len().min(b.len()).max(1);
    let (sum, most) = a.iter().zip(b).fold((0.0, 0.0f64), |(sum, most), (a, b)| {
        let d = (a - b).abs();
        (sum + d * d, most.max(d))
    });
    ((sum / count as f64).sqrt(), most)
}

pub fn effective(a: &[f64]) -> f64 {
    (a.iter().map(|x| x * x).sum::<f64>() / a.len().max(1) as f64).sqrt()
}

pub fn db(x: f64) -> f64 {
    20.0 * x.max(1e-20).log10()
}

/// How many frames later the same sound comes in `a` than in `b`, up to some
/// 60000.
pub fn shift(a: &[f64], b: &[f64], channels: usize) -> isize {
    const SIZE: usize = 1 << 18;
    let mut fft = RealFft::new(SIZE);
    let [a, b] = [a, b].map(|sound| {
        // The channels, each by a different amount, so that none cancels out.
        let one = |frame: &[f64]| frame.iter().enumerate().map(|(i, x)| x * (1.0 + 0.3 * i as f64)).sum();
        let mut sound: Vec<f64> = sound.chunks_exact(channels).take(SIZE / 2).map(one).collect();
        sound.resize(SIZE, 0.0);
        let mut out = vec![Complex::ZERO; SIZE / 2 + 1];
        fft.forward(&sound, &mut out);
        out
    });
    let mut both: Vec<Complex> = a
        .iter()
        .zip(&b)
        .map(|(a, b)| Complex { re: a.re * b.re + a.im * b.im, im: a.im * b.re - a.re * b.im })
        .collect();
    let mut alike = vec![0.0; SIZE];
    fft.inverse(&mut both, &mut alike);
    let best = (0..SIZE).max_by(|&i, &j| alike[i].total_cmp(&alike[j])).unwrap_or(0);
    if best < SIZE / 2 { best as isize } else { best as isize - SIZE as isize }
}

/// What FFmpeg makes of a file, every packet of it, in 64 bits.
pub fn ffmpeg(path: &Path, more: &[&str]) -> Result<Vec<f64>, String> {
    let out = Command::new("ffmpeg")
        .args(["-v", "fatal", "-flags2", "+skip_manual", "-i"])
        .arg(path)
        .args(more)
        .args(["-map", "0:a:0", "-f", "f64le", "-"])
        .output()
        .map_err(|e| e.to_string())?;
    if out.stdout.is_empty() {
        return Err(format!("FFmpeg: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out.stdout.as_chunks::<8>().0.iter().map(|b| f64::from_le_bytes(*b)).collect())
}
