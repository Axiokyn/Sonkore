//! Decodes a directory of DTS files and prints how far each one is from its
//! reference (`NAME.f32` beside it, as in FATE's `dts/dcadec-suite`) and from
//! what the FFmpeg of this computer makes of it:
//! `cargo run -p sonkore-dts --example conformance --
//! target/refs/fate/dts/dcadec-suite [part of a name]`.
//!
//! What is lossless has to be the same to the last bit. The rest passes with
//! a difference under -110 dB of full scale from FFmpeg.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use common::{Sound, Stream, difference, ffmpeg, floats, integers};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let root = PathBuf::from(arguments.next().unwrap_or_else(|| "target/refs/fate/dts/dcadec-suite".into()));
    let wanted = arguments.next().unwrap_or_default();
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let (mut good, mut bad) = (0, 0);
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if !name.contains(&wanted) || !matches!(&*kind, "dts" | "dtshd" | "dtsma" | "cpt" | "wav" | "bin") {
            continue;
        }
        let (line, fine) = measure(&path).unwrap_or_else(|e| (format!("FAILED: {e}"), false));
        println!("{name:32} {line}{}", if fine { "" } else { "  <-- FAIL" });
        *(if fine { &mut good } else { &mut bad }) += 1;
    }
    println!("{good} pass, {bad} fail");
}

/// How many packets it takes, after going to another place of the stream, to
/// sound as if it had been played up to there: to the last bit if it is
/// lossless, and to -120 dB if not. The most of eight places.
fn settles(stream: &Stream) -> Option<usize> {
    const MOST: usize = 40;
    let packets = stream.packets();
    let mut decoder = stream.decoder().ok()?;
    let lossless = decoder.info().lossless;
    let mut play = |packets: &[&[u8]]| -> Vec<Vec<f64>> {
        decoder.reset();
        let sound = packets.iter().map(|packet| {
            let (mut real, mut exact) = (Vec::new(), Vec::new());
            if lossless {
                let _ = decoder.decode_exact(packet, &mut exact);
                real.extend(exact.into_iter().map(f64::from));
            } else {
                let _ = decoder.decode(packet, &mut real);
            }
            real
        });
        sound.collect()
    };
    let whole = play(&packets);
    let mut most = None;
    for place in 1..9 {
        let from = packets.len() * place / 10;
        let again = play(&packets[from..packets.len().min(from + MOST)]);
        let other = |(a, b): (&Vec<f64>, &Vec<f64>)| {
            a.len() != b.len() || difference(a, b).1 > if lossless { -400.0 } else { -120.0 }
        };
        most = most.max(Some(again.iter().zip(&whole[from..]).rposition(other).map_or(0, |i| i + 1)));
    }
    most
}

fn measure(path: &Path) -> Result<(String, bool), String> {
    let stream = Stream::open(path)?;
    let done = stream.decode()?;
    let info = done.decoder.info().clone();
    let mut line = format!("{:11} {} ch {} Hz, {} packets", info.kind, info.channels, info.rate, stream.ranges.len());
    if done.failed > 0 {
        line += &format!(", {} errors", done.failed);
    }
    if let Some(count) = settles(&stream) {
        line += &format!(", the same {count} packets after a jump");
    }
    let mut fine = done.failed == 0;
    match done.sound {
        Sound::Exact(ours) => {
            let theirs = ffmpeg(path, "s32le").map(|d| integers(&d))?;
            let up = 32 - info.bits;
            let trimmed = stream.trimmed(ours.len() / info.channels);
            let ours = &ours[trimmed.start * info.channels..trimmed.end * info.channels];
            let same = ours.iter().zip(&theirs).filter(|(a, b)| **a << up == **b).count();
            fine &= same == ours.len() && same == theirs.len();
            line += &format!(", {} bits, {same} of {} samples the same as FFmpeg's", info.bits, theirs.len());
            if ours.len() != theirs.len() {
                line += &format!(" (ours are {})", ours.len());
            }
            if let Some(i) = ours.iter().zip(&theirs).position(|(a, b)| *a << up != *b) {
                line += &format!(", first other at frame {} channel {}", i / info.channels, i % info.channels);
                // Where there is only the core, FFmpeg does not round it.
                let real = |x: i32, up: u32| f64::from(x) * (1u64 << up) as f64 / 2f64.powi(31);
                let ours: Vec<f64> = ours[i..].iter().map(|&x| real(x, up)).collect();
                let theirs: Vec<f64> = theirs[i..].iter().map(|&x| real(x, 0)).collect();
                line += &format!(
                    ", from there on {:.1} dB (peak {:.1})",
                    difference(&ours, &theirs).0,
                    difference(&ours, &theirs).1
                );
            }
        }
        Sound::Real(ours) => {
            let trimmed = stream.trimmed(ours.len() / info.channels);
            let trimmed = &ours[trimmed.start * info.channels..trimmed.end * info.channels];
            let mut against = |name: &str, ours: &[f64], theirs: &[f64], limit: f64| {
                let (mean, most) = difference(ours, theirs);
                line += &format!(", {name} {mean:.1} dB (peak {most:.1})");
                if ours.len() != theirs.len() {
                    line += &format!(" {} samples and not {}", ours.len(), theirs.len());
                }
                fine &= mean < limit && ours.len() == theirs.len();
            };
            against("FFmpeg", trimmed, &floats(&ffmpeg(path, "f32le")?), -110.0);
            if let Ok(reference) = std::fs::read(path.with_extension("f32")) {
                against("reference", &ours, &floats(&reference), -110.0);
            }
        }
    }
    Ok((line, fine))
}
