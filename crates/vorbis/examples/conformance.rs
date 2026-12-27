//! Decodes the vectors below `target/refs/vorbis` and compares them with what
//! the others say they sound like, a line for each:
//! `cargo run --profile fast -p sonkore-vorbis --example conformance -- target/refs/vorbis`

#[path = "../tests/common/mod.rs"]
mod common;

use common::compare::{Difference, decibels};
use common::ogg;
use std::path::Path;

/// Their references have the sound that the file says to leave out at the end.
const WHOLE: [&str; 1] = ["6"];

/// They have floors of type 0, that single precision, as their references were
/// made with, isn't enough for: more than the rounding is seen.
const CURVES: [&str; 8] = [
    "beta3-test_small",
    "beta4-test_small",
    "lsp-test_small",
    "lsp-test2_small",
    "lsp-test3_small",
    "lsp-test4_small",
    "moog_small",
    "sleepzor_small",
];

fn main() {
    let root = std::env::args().nth(1).expect("the directory of the vectors");
    let mut files: Vec<_> =
        std::fs::read_dir(Path::new(&root).join("fate")).unwrap().map(|f| f.unwrap().path()).collect();
    files.sort();
    let mut failed = 0;
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "ogg")) {
        let name = path.file_stem().unwrap().to_str().unwrap();
        let streams = ogg::read(&std::fs::read(path).unwrap());
        let (mut found, mut errors) = (Vec::<f64>::new(), Vec::new());
        for stream in &streams {
            let (sound, bad) = stream.decode();
            let channels = stream.decoder().unwrap().info().channels;
            let (from, len) = if WHOLE.contains(&name) { (0, sound.len() / channels) } else { stream.cut() };
            found.extend(&sound[from * channels..][..len * channels]);
            errors.extend(bad);
        }
        let Ok(reference) = std::fs::read(path.with_extension("pcm")) else {
            println!("     {name}: {} samples, errors {errors:?}; there is no reference", found.len());
            continue;
        };
        let expected: Vec<f64> =
            reference.as_chunks::<2>().0.iter().map(|&b| f64::from(i16::from_le_bytes(b)) / 32768.0).collect();
        // 16 bits can't go above full scale.
        found.iter_mut().for_each(|x| *x = x.clamp(-1.0, 32767.0 / 32768.0));
        let d = Difference::new(&found, &expected);
        let most = if CURVES.contains(&name) { 2.0 } else { 0.6 };
        let fine = d.db() < -98.0 && d.peak < most / 32768.0 && found.len() == expected.len() && errors.is_empty();
        failed += i32::from(!fine);
        println!(
            "{} {name}: {} samples and {}, rms {:.1} dB, peak {:.1} dB, level {:.1} dB, errors {errors:?}",
            if fine { "PASS" } else { "FAIL" },
            found.len(),
            expected.len(),
            d.db(),
            decibels(d.peak),
            decibels(d.level),
        );
    }
    println!("{failed} failed");
    std::process::exit(failed.min(1));
}
