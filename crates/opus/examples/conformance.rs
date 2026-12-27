//! Decodes the official test vectors (RFC 8251, section 11) and says of each:
//! packets whose range decoder ends as the encoder's did, and the quality of
//! the `opus_compare` tool of the RFC against the reference sound, in stereo
//! and in mono. Zero or more passes; 100 is the same sound.
//!
//! ```text
//! cargo run --profile fast --example conformance -- target/refs/opus/vectors/opus_newvectors
//! ```

use std::f64::consts::PI;
use std::path::Path;
use std::process::ExitCode;

use sonkore_opus::{Decoder, Head};

/// Limits of the bands that are compared, in bins of 100 Hz.
const BANDS: [usize; 22] = [0, 2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 68, 80, 96, 120, 156, 200];
const BINS: usize = 240;
const WINDOW: usize = 480;
const STEP: usize = 120;

/// Energy of each bin of each window, over a floor, for interleaved channels.
struct Spectrum {
    bins: Vec<f64>,
    frames: usize,
    channels: usize,
}

impl Spectrum {
    fn new(x: &[f64], channels: usize) -> Spectrum {
        let frames = (x.len() / channels - WINDOW + STEP) / STEP;
        let window: Vec<f64> =
            (0..WINDOW).map(|j| 0.5 - 0.5 * (2.0 * PI * j as f64 / (WINDOW - 1) as f64).cos()).collect();
        let mut fft = sonkore_fft::RealFft::new(WINDOW);
        let mut spectrum = fft.spectrum();
        let mut bins = vec![0.0; frames * BINS * channels];
        let mut block = vec![0.0; WINDOW];
        for frame in 0..frames {
            for c in 0..channels {
                for (j, block) in block.iter_mut().enumerate() {
                    *block = window[j] * x[(frame * STEP + j) * channels + c];
                }
                fft.forward(&block, &mut spectrum);
                for bin in 0..BINS {
                    bins[(frame * BINS + bin) * channels + c] = spectrum[bin].norm_sqr() + 100000.0;
                }
            }
        }
        Spectrum { bins, frames, channels }
    }

    /// Mean energy of each band.
    fn bands(&self) -> Vec<f64> {
        let mut bands = Vec::new();
        for frame in 0..self.frames {
            for band in BANDS.windows(2) {
                for c in 0..self.channels {
                    let sum: f64 = (band[0]..band[1]).map(|bin| self.at(frame, bin, c)).sum();
                    bands.push(sum / (band[1] - band[0]) as f64);
                }
            }
        }
        bands
    }

    fn at(&self, frame: usize, bin: usize, c: usize) -> f64 {
        self.bins[(frame * BINS + bin) * self.channels + c]
    }
}

/// The quality measure of the RFC. The first one is the reference.
fn quality(x: &[f64], y: &[f64], channels: usize) -> f64 {
    let (mut x, mut y) = (Spectrum::new(x, channels), Spectrum::new(y, channels));
    let frames = x.frames;
    // What the ear cannot tell from the reference: loud sounds hide those above
    // them, a little those below, and those that come just after.
    let mut hidden = x.bands();
    let count = BANDS.len() - 1;
    let at = |frame: usize, band: usize, c: usize| (frame * count + band) * channels + c;
    for frame in 0..frames {
        for band in 1..count {
            for c in 0..channels {
                hidden[at(frame, band, c)] += 0.1 * hidden[at(frame, band - 1, c)];
            }
        }
        for band in (0..count - 1).rev() {
            for c in 0..channels {
                hidden[at(frame, band, c)] += 0.03 * hidden[at(frame, band + 1, c)];
            }
        }
        if frame > 0 {
            for band in 0..count {
                for c in 0..channels {
                    hidden[at(frame, band, c)] += 0.5 * hidden[at(frame - 1, band, c)];
                }
            }
        }
        if channels == 2 {
            for band in 0..count {
                let (left, right) = (hidden[at(frame, band, 0)], hidden[at(frame, band, 1)]);
                hidden[at(frame, band, 0)] += 0.01 * right;
                hidden[at(frame, band, 1)] += 0.01 * left;
            }
        }
        for band in 0..count {
            for bin in BANDS[band]..BANDS[band + 1] {
                for c in 0..channels {
                    let more = 0.1 * hidden[at(frame, band, c)];
                    let i = (frame * BINS + bin) * channels + c;
                    x.bins[i] += more;
                    y.bins[i] += more;
                }
            }
        }
    }
    // Each window with the one before.
    for spectrum in [&mut x, &mut y] {
        let line = BINS * channels;
        for i in (line..spectrum.bins.len()).rev() {
            spectrum.bins[i] += spectrum.bins[i - line];
        }
    }
    let mut error = 0.0;
    for frame in 0..frames {
        let mut sum = 0.0;
        for band in BANDS.windows(2) {
            let mut wrong = 0.0;
            for bin in band[0]..band[1] {
                for c in 0..channels {
                    let ratio = y.at(frame, bin, c) / x.at(frame, bin, c);
                    let mut off = ratio - ratio.ln() - 1.0;
                    // Where models meet, at 8 kHz, there may be a hole.
                    if (79..=81).contains(&bin) {
                        off *= 0.1;
                    }
                    if bin == 80 {
                        off *= 0.1;
                    }
                    wrong += off;
                }
            }
            sum += (wrong / ((band[1] - band[0]) * channels) as f64).powi(2);
        }
        error += (sum / count as f64).powi(4);
    }
    let error = (error / frames as f64).powf(1.0 / 16.0);
    100.0 * (1.0 - 0.5 * (1.0 + error).ln() / 1.13f64.ln())
}

struct Decoded {
    sound: Vec<f64>,
    packets: usize,
    wrong_ranges: usize,
    errors: usize,
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Decodes a file of packets, each with its length and final range before it.
fn decode(file: &[u8], channels: u8) -> Decoded {
    let mut head = b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0".to_vec();
    head[9] = channels;
    let mut decoder = Decoder::new(&Head::parse(&head).unwrap()).unwrap();
    let mut result = Decoded { sound: Vec::new(), packets: 0, wrong_ranges: 0, errors: 0 };
    let mut rest = file;
    while rest.len() >= 8 {
        let (size, range) = (word(rest) as usize, word(&rest[4..]));
        let packet = &rest[8..8 + size];
        rest = &rest[8 + size..];
        result.packets += 1;
        match decoder.decode(packet, &mut result.sound) {
            Ok(_) => {
                result.wrong_ranges += (range != 0 && range != decoder.final_range()) as usize;
            }
            Err(e) => {
                println!("  packet {}: {e}", result.packets);
                result.errors += 1;
                decoder.conceal(sonkore_opus::packet_frames(packet).unwrap_or(0), &mut result.sound);
            }
        }
    }
    result
}

/// A reference sound of 16 bits, always in stereo.
fn reference(path: &Path) -> Vec<f64> {
    let bytes = std::fs::read(path).unwrap();
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64).collect()
}

/// How far below the reference the difference is, in dB.
fn difference(reference: &[f64], ours: &[f64]) -> f64 {
    let wrong: f64 = reference.iter().zip(ours).map(|(x, y)| (x - y) * (x - y)).sum();
    let all: f64 = reference.iter().map(|x| x * x).sum();
    10.0 * (wrong / all).log10()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(directory) = args.first() else {
        eprintln!("conformance <directory of the vectors> [numbers...]");
        return ExitCode::FAILURE;
    };
    let directory = Path::new(directory);
    let numbers: Vec<usize> = match args[1..].iter().filter_map(|n| n.parse().ok()).collect::<Vec<_>>() {
        numbers if numbers.is_empty() => (1..=12).collect(),
        numbers => numbers,
    };
    let mut failed = false;
    println!("vector  packets  wrong ranges  errors     stereo quality (dB)     mono quality (dB)");
    for number in numbers {
        let file = std::fs::read(directory.join(format!("testvector{number:02}.bit"))).unwrap();
        let mut line = String::new();
        let (mut packets, mut wrong, mut errors) = (0, 0, 0);
        for (channels, suffix) in [(2, ""), (1, "m")] {
            let decoded = decode(&file, channels as u8);
            (packets, wrong, errors) = (decoded.packets, wrong + decoded.wrong_ranges, errors + decoded.errors);
            let mut reference = reference(&directory.join(format!("testvector{number:02}{suffix}.dec")));
            if channels == 1 {
                reference = reference.chunks_exact(2).map(|x| (x[0] + x[1]) / 2.0).collect();
            }
            // As the tool of the RFC would get it: 16 bits.
            let ours: Vec<f64> = decoded.sound.iter().map(|x| (x * 32768.0).round().clamp(-32768.0, 32767.0)).collect();
            if ours.len() != reference.len() {
                line += &format!("  {} samples, not {}", ours.len(), reference.len());
                failed = true;
                continue;
            }
            let quality = quality(&reference, &ours, channels);
            failed |= quality < 0.0;
            line += &format!("  {quality:14.2} ({:6.1})", difference(&reference, &ours));
        }
        failed |= wrong + errors > 0;
        println!("{number:6}  {packets:7}  {wrong:12}  {errors:6}  {line}");
    }
    println!("{}", if failed { "FAILED" } else { "all pass" });
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
