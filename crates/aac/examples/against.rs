//! Decodes files here and with FFmpeg, and prints how far they are.
//! `cargo run -p sonkore-aac --example against -- FILE…`

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Stream, db, difference, ffmpeg};

fn main() {
    for file in std::env::args().skip(1) {
        let path = std::path::Path::new(&file);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match against(path) {
            Ok(line) => println!("{name:32} {line}"),
            Err(e) => println!("{name:32} FAILED: {e}"),
        }
    }
}

fn against(path: &std::path::Path) -> Result<String, String> {
    let stream = Stream::open(path)?;
    let (decoder, ours, failed) = stream.decode()?;
    let info = decoder.info();
    let theirs = ffmpeg(path, &[])?;
    // It drops the start that the file says to drop: look for the place.
    let channels = info.channels;
    let mut best = (f64::MAX, 0.0, 0);
    for delay in (0..5).map(|n| n * info.frame).chain([decoder.delay(), 1024 + decoder.delay(), 2112]) {
        if let Some(ours) = ours.get(delay * channels..) {
            let (mean, most) = difference(ours, &theirs);
            if mean < best.0 {
                best = (mean, most, delay);
            }
        }
    }
    Ok(format!(
        "{} Hz, {} ch, sbr {}, ps {}: {:.1} dB, peak {:.1} dB, from {}; {} and {} frames, {} failed",
        info.rate,
        info.channels,
        info.sbr,
        info.ps,
        db(best.0),
        db(best.1),
        best.2,
        ours.len() / channels,
        theirs.len() / channels,
        failed
    ))
}
