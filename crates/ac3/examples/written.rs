//! Compares with FFmpeg streams of all kinds that no encoder makes, written
//! by chance: `cargo run --profile fast -p sonkore-ac3 --example written --
//! DIRECTORY [HOW MANY [FROM WHICH]]`. Those that differ are left in the
//! directory. With the hybrid transform they do: FFmpeg lacks the first of the
//! vectors of its fourth table, and has the ones after it one place off.
//!
//! `written -- keep DIRECTORY SEED...` leaves there, for the tests, one of
//! every 41 samples of what FFmpeg decodes, or of what we do if it cannot.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::Path;

use common::writer::Shape;
use common::{STEP, Stream, channel, db, ffmpeg, gap};

fn main() -> Result<(), String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match &arguments[..] {
        [keep, folder, seeds @ ..] if keep == "keep" => {
            for seed in seeds {
                self::keep(folder.as_ref(), seed.parse().map_err(|_| "a seed that is no number")?)?;
            }
        }
        [folder, rest @ ..] => {
            let number = |i: usize, usual| rest.get(i).map_or(usual, |n| n.parse().unwrap_or(usual));
            compare(folder.as_ref(), number(1, 0), number(0, 100));
        }
        _ => return Err("a directory is needed".into()),
    }
    Ok(())
}

fn compare(folder: &Path, from: u64, count: u64) {
    let mut same = 0;
    for seed in from..from + count {
        let (shape, packets) = Shape::stream(seed, true);
        let path = folder.join(format!("{seed}.{}", if shape.enhanced { "eac3" } else { "ac3" }));
        std::fs::write(&path, packets.concat()).unwrap();
        match against(&path, packets) {
            Ok(None) => {
                same += 1;
                std::fs::remove_file(&path).unwrap();
            }
            Ok(Some(what)) | Err(what) => println!("{seed}: {shape:?}\n    {what}"),
        }
    }
    println!("{same} the same, {} not", count - same);
}

/// How they differ, if they do.
fn against(path: &Path, packets: Vec<Vec<u8>>) -> Result<Option<String>, String> {
    let stream = Stream { packets };
    let (decoder, noisy, failed) = stream.decode_with(true, false)?;
    let (_, quiet, _) = stream.decode_with(false, false)?;
    let theirs = ffmpeg(path, &[])?;
    let channels = decoder.info().channels;
    if failed > 0 || theirs.len() != quiet.len() {
        return Err(format!("{failed} failed, {} and {} samples", quiet.len(), theirs.len()));
    }
    let gaps: Vec<_> = (0..channels)
        .map(|c| gap(&channel(&quiet, c, channels), &channel(&noisy, c, channels), &channel(&theirs, c, channels)))
        .collect();
    let loud: Vec<usize> = gaps.iter().map(|g| g.loud).collect();
    if loud.iter().all(|n| *n == 0) {
        return Ok(None);
    }
    let worst = gaps.iter().map(|g| g.mean).fold(0.0, f64::max);
    Ok(Some(format!("{:.1} dB, but for {loud:?} of {} blocks", db(worst), gaps[0].blocks)))
}

fn keep(folder: &Path, seed: u64) -> Result<(), String> {
    let (shape, packets) = Shape::stream(seed, true);
    let sound = if shape.hybrid || shape.extension {
        Stream { packets }.decode_with(false, false)?.1
    } else {
        let path = std::env::temp_dir().join(format!("sonkore-ac3-{}-{seed}", std::process::id()));
        std::fs::write(&path, packets.concat()).map_err(|e| e.to_string())?;
        let sound = ffmpeg(&path, &["-f", if shape.enhanced { "eac3" } else { "ac3" }]);
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        sound?
    };
    let bytes: Vec<u8> = sound.iter().step_by(STEP).flat_map(|x| (*x as f32).to_le_bytes()).collect();
    println!("{seed}: {shape:?}");
    std::fs::write(folder.join(format!("{seed}.f32")), bytes).map_err(|e| e.to_string())
}
