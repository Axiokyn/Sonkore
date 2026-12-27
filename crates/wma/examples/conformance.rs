//! Decodes files of WMA and prints how far each is from what FFmpeg makes of
//! it and, if there is one with the same name beside it, from its original
//! (`NAME.flac`) or from what Microsoft's decoder gave (`NAME_ref.pcm`, or
//! `NAME.pcm` of WMA Pro):
//! `cargo run --profile fast -p sonkore-wma --example conformance -- PATH…`
//!
//! WMA Lossless has to be exact, and the others better than -100 dB. WMA Voice
//! is compared without the filter of its end, that FFmpeg does in another way
//! and Microsoft in another one.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use common::{Stream, db, difference, effective, ffmpeg, shift};

fn main() {
    let mut paths = Vec::new();
    std::env::args().skip(1).for_each(|path| find(path.into(), &mut paths));
    let (mut good, mut bad, mut other) = (0, 0, 0);
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match measure(&path) {
            Ok((line, fine)) => {
                let mark = match (fine, otherwise(&name)) {
                    (true, _) => {
                        good += 1;
                        ""
                    }
                    (false, Some(why)) => {
                        other += 1;
                        why
                    }
                    (false, None) => {
                        bad += 1;
                        "FAR"
                    }
                };
                println!("{name:32} {line} {mark}");
            }
            Err(e) => {
                other += 1;
                println!("{name:32} {e}");
            }
        }
    }
    println!("{good} good, {bad} far, {other} not decoded or not to be compared");
    std::process::exit(i32::from(bad > 0));
}

/// The files of ASF in a directory and in those inside of it.
fn find(path: PathBuf, all: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let entries = std::fs::read_dir(&path).into_iter().flatten().flatten();
        let mut entries: Vec<PathBuf> = entries.map(|entry| entry.path()).collect();
        entries.sort();
        entries.into_iter().for_each(|entry| find(entry, all));
    } else if path.extension().is_some_and(|e| ["wma", "wmv", "asf", "asx"].iter().any(|one| e == *one)) {
        all.push(path);
    }
}

/// Files of which FFmpeg makes something else.
fn otherwise(name: &str) -> Option<&'static str> {
    // Two of the sample collection of FFmpeg itself.
    ["lfo-everyothertime.asf", "rebeccastjames-reborn.asf"]
        .contains(&name)
        .then_some("(FFmpeg loses the frames after a packet where none ends)")
}

fn measure(path: &Path) -> Result<(String, bool), String> {
    let mut stream = Stream::open(path)?;
    let info = stream.decoder()?.info().clone();
    let start = std::time::Instant::now();
    let (mut ours, failed) = stream.decode()?;
    let speed = ours.len() as f64 / (info.channels as f64 * f64::from(info.rate) * start.elapsed().as_secs_f64());
    let mut line = format!(
        "{} {} Hz, {} ch, {} frames, {failed} failed, {speed:.0} x;",
        info.kind,
        info.rate,
        info.channels,
        ours.len() / info.channels
    );

    let voice = info.kind == "WMA Voice";
    let beside = |end: &str| {
        let name = format!("{}{end}", path.file_stem().unwrap_or_default().to_string_lossy());
        Some(path.with_file_name(name)).filter(|path| path.exists())
    };
    let mut fine = true;
    if let Some(original) = beside(".flac").filter(|_| info.lossless) {
        let theirs = ffmpeg(&original, &[])?;
        fine &= ours == theirs;
        line += &format!(" {} the original;", if ours == theirs { "is" } else { "IS NOT" });
    }
    if let Some(reference) = beside("_ref.pcm").or_else(|| beside(".pcm").filter(|_| !voice && !info.lossless)) {
        let data = std::fs::read(reference).map_err(|e| e.to_string())?;
        let theirs: Vec<f64> =
            data.as_chunks::<2>().0.iter().map(|b| f64::from(i16::from_le_bytes(*b)) / 32768.0).collect();
        let (mean, _, later) = far(&ours, &theirs, info.channels);
        line += &format!(" {:.1} dB from the reference, {later} later;", db(mean) - db(effective(&theirs)));
    }

    let mut theirs = if voice {
        // The same stream, that does not ask for the filter.
        stream.format.extra[18] &= !1;
        let plain = std::env::temp_dir().join(format!("sonkore-wma-{}.wma", std::process::id()));
        std::fs::write(&plain, stream.file()).map_err(|e| e.to_string())?;
        ours = stream.decode()?.0;
        let theirs = ffmpeg(&plain, &[]);
        std::fs::remove_file(&plain).map_err(|e| e.to_string())?;
        theirs?
    } else {
        ffmpeg(path, &[])?
    };
    if info.mask == 0x13F {
        // FFmpeg has the back one after the pair, as the speakers of WAV are
        // counted; the 6.1 of WAV files has it before.
        theirs.as_chunks_mut::<7>().0.iter_mut().for_each(|frame| frame[4..].rotate_right(1));
    }
    if info.kind == "WMA" {
        // FFmpeg does not decode the frame that starts in the last packet, so
        // half of the one before it is missing.
        theirs.truncate(theirs.len().saturating_sub(info.frame * info.channels));
    }
    let (mean, most, later) = far(&ours, &theirs, info.channels);
    fine &= if info.lossless { most == 0.0 } else { mean < 1e-5 };
    line += &format!(
        " {} frames of FFmpeg, {later} later: {:.1} dB, peak {:.1} dB",
        theirs.len() / info.channels,
        db(mean),
        db(most)
    );
    Ok((line, fine))
}

/// How far two sounds are where they are the same, and how many frames later
/// ours comes.
fn far(ours: &[f64], theirs: &[f64], channels: usize) -> (f64, f64, isize) {
    let later = shift(ours, theirs, channels);
    let part = |sound: &[f64], from: isize| (from.max(0) as usize * channels).min(sound.len());
    let (mean, most) = difference(&ours[part(ours, later)..], &theirs[part(theirs, -later)..]);
    (mean, most, later)
}
