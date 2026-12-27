//! Decodes the vectors below `target/refs/mp3` and compares them with what
//! the others say they sound like, a line for each:
//! `cargo run --profile fast -p sonkore-mp3 --example conformance -- target/refs/mp3`

#[path = "../tests/common/mod.rs"]
mod common;

use common::compare::{Difference, decibels};
use common::frames::{decode, split};
use sonkore_mp3::{Header, Tag};
use std::path::Path;

/// What isn't expected to be the same in full, and why: how many frames may
/// be missing from the reference or differ.
const EXCEPTIONS: [(&str, usize, &str); 9] = [
    ("fate/he_mode", 30, "where the channels change it is some samples short; minimp3's isn't"),
    ("he_44_48khz", 151, "it ends where the rate changes"),
    ("fl1_fl2_ff", 4, "it has only the second rate, and not the cut frame"),
    ("test32-size", 1, "a damaged frame"),
    ("compl-sideinfo", 7, "a damaged frame: it goes on when the reservoir is full again"),
    ("si_huff", 1, "it lacks the last frame"),
    ("sin1k0db", 4, "it starts where nothing is missing"),
    ("extra_overread", 2, "it lacks a frame without its reservoir"),
    ("vbrtag", 1, "only a tag"),
];

/// How each of our frames is in the reference.
struct Walk {
    /// All of those that are there.
    difference: Difference,
    left_out: Vec<usize>,
    differ: Vec<usize>,
}

fn walk(frames: &[&[u8]], found: &[f64], expected: &[f64], limit: f64) -> Walk {
    let lens: Vec<usize> = frames.iter().map(|f| Header::parse(f).map_or(0, |h| h.frames * h.channels)).collect();
    let starts: Vec<usize> = lens.iter().scan(0, |at, len| Some(std::mem::replace(at, *at + len))).collect();
    let same = |i: usize, to: usize| {
        i < lens.len() && to + lens[i] <= expected.len() && {
            let ours = &found[starts[i]..][..lens[i]];
            ours.iter().zip(&expected[to..]).all(|(a, b)| (a - b).abs() <= limit)
        }
    };
    let (mut to, mut a, mut b) = (0, Vec::new(), Vec::new());
    let (mut left_out, mut differ) = (Vec::new(), Vec::new());
    for i in 0..lens.len() {
        if to == expected.len() && i + 1 == lens.len() {
            // Many decoders want to see another header after each frame.
            break;
        }
        if !same(i, to) {
            // Is it that this one isn't there, or that it isn't the same?
            let missing = (1..=5).any(|k| same(i + k, to));
            if missing || to + lens[i] > expected.len() {
                left_out.push(i);
                continue;
            }
            differ.push(i);
        } else {
            a.extend_from_slice(&found[starts[i]..][..lens[i]]);
            b.extend_from_slice(&expected[to..][..lens[i]]);
        }
        to += lens[i];
    }
    Walk { difference: Difference::new(&a, &b), left_out, differ }
}

fn main() {
    let root = std::env::args().nth(1).expect("the directory of the vectors");
    let mut failed = 0;
    for folder in ["fate", "minimp3", "fate-mpegaudio"] {
        let files = std::fs::read_dir(Path::new(&root).join(folder)).unwrap();
        let mut files: Vec<_> = files.map(|f| f.unwrap().path()).collect();
        files.sort();
        for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "bit" || e == "mp3")) {
            let file = std::fs::read(path).unwrap();
            let frames = split(&file);
            let (found, errors) = decode(&frames);
            for (extension, wide) in [("f32", true), ("pcm", false)] {
                let Ok(reference) = std::fs::read(path.with_extension(extension)) else { continue };
                let expected: Vec<f64> = if wide {
                    reference.as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b).into()).collect()
                } else {
                    reference.as_chunks::<2>().0.iter().map(|&b| f64::from(i16::from_le_bytes(b)) / 32768.0).collect()
                };
                // 16 bits are rounded, by some to the nearest and by others
                // not, and can't go above full scale.
                let (rms, peak, found) = if wide {
                    (-120.0, -100.0, found.clone())
                } else {
                    (-98.0, -84.2, found.iter().map(|x| x.clamp(-1.0, 32767.0 / 32768.0)).collect())
                };
                let found = match Tag::parse(frames.first().copied().unwrap_or_default()) {
                    // This one's was cut to the exact length.
                    Some(Tag { delay: Some(delay), .. }) => {
                        found.get(2 * (1152 + delay as usize + 529)..).unwrap_or_default().to_vec()
                    }
                    _ => found,
                };
                let name = format!("{folder}/{}", path.file_stem().unwrap().display());
                let Walk { difference: d, left_out, differ } =
                    walk(&frames, &found, &expected, 10f64.powf(peak / 20.0));
                let exception = EXCEPTIONS.iter().find(|e| name.contains(e.0));
                let (apart, why) = exception.map_or((0, ""), |e| (e.1, e.2));
                let fine = d.db() <= rms && left_out.len() + differ.len() <= apart;
                failed += i32::from(!fine);
                print!(
                    "{} {name}.{extension}: {} frames, rms {:.1} dB, peak {:.1} dB",
                    if fine { "PASS" } else { "FAIL" },
                    frames.len(),
                    d.db(),
                    decibels(d.peak)
                );
                if !left_out.is_empty() || !differ.is_empty() || !errors.is_empty() {
                    print!("; not in the reference {left_out:?}, different {differ:?}, errors {errors:?}; {why}");
                }
                println!();
            }
        }
    }
    println!("{failed} failed");
    std::process::exit(failed.min(1));
}
