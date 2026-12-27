//! Goes to random places of files, and checks that the sound from there on is
//! the one of playing from the start.
//! `cargo run -p sonkore-wma --example seek -- FILE…`

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Stream, db};
use sonkore_wma::Index;

/// Seeks in each file.
const TIMES: usize = 400;

fn main() {
    let mut fine = true;
    for file in std::env::args().skip(1) {
        let name = file.rsplit('/').next().unwrap_or_default().to_string();
        match seek(std::path::Path::new(&file)) {
            Ok(line) => println!("{name:32} {line}"),
            Err(e) => {
                fine = false;
                println!("{name:32} FAILED: {e}");
            }
        }
    }
    std::process::exit(i32::from(!fine));
}

fn seek(path: &std::path::Path) -> Result<String, String> {
    let stream = Stream::open(path)?;
    let channels = stream.channels();
    let mut decoder = stream.decoder()?;
    let mut index = Index::new(&stream.format).map_err(|e| e.to_string())?;
    // Playing through, with silence where there is nothing.
    let mut through = Vec::new();
    let mut failed = Vec::new();
    for (i, packet) in stream.packets.iter().enumerate() {
        let from = through.len();
        let wanted = index.add(packet) * channels;
        if decoder.decode(packet, &mut through).is_err() {
            failed.push(i);
        }
        let missing = (from + wanted).checked_sub(through.len()).ok_or(format!("too much sound in packet {i}"))?;
        if missing > 0 && failed.is_empty() {
            return Err(format!(
                "packet {i} gives {} frames of {}",
                (through.len() - from) / channels,
                wanted / channels
            ));
        }
        through.splice(from..from, std::iter::repeat_n(0.0, missing));
    }
    let left = decoder.finish(&mut through);
    let counted = index.finish();
    if left != counted || index.frames() as usize * channels != through.len() {
        return Err(format!("{left} frames at the end, and not {counted}"));
    }

    let mut dice = 1u64;
    let (mut most, mut back, mut late, mut worst) = (0, 0, 0, 0.0f64);
    for _ in 0..TIMES {
        dice = dice.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
        let frame = (dice >> 33) % index.frames().max(1);
        let start = index.start(frame);
        decoder.reset();
        let mut out = Vec::new();
        let mut from = None;
        // Up to three packets that have the frame or come after it.
        let mut after = 0;
        for number in start..stream.packets.len() {
            let begin = out.len();
            if decoder.decode(&stream.packets[number], &mut out).is_err() && !failed.contains(&number) {
                return Err(format!("packet {number} fails after starting from {start}"));
            }
            let first = index.end(number) as usize * channels - (out.len() - begin);
            // What was missing at the start, or in a damaged packet.
            match &mut from {
                None if out.len() > begin => from = Some(first),
                None => (),
                Some(from) => {
                    let missing = first - (*from + begin);
                    out.splice(begin..begin, std::iter::repeat_n(0.0, missing));
                }
            }
            if index.end(number) > frame {
                if after == 0 {
                    most = most.max(number - start);
                    back += number - start;
                }
                after += 1;
                if after == 3 {
                    break;
                }
            }
        }
        if after < 3 {
            let begin = out.len();
            decoder.finish(&mut out);
            from = from.or(Some(through.len() - (out.len() - begin)));
        }
        let Some(from) = from else { continue };
        let wanted = frame as usize * channels;
        if from > wanted {
            late += 1;
            continue;
        }
        for (a, b) in out[wanted - from..].iter().zip(&through[wanted..]) {
            worst = worst.max((a - b).abs());
        }
    }
    let line = format!(
        "{} packets, {TIMES} seeks, from {:.1} packets before, {most} at most; difference {:.0} dB; {} failed",
        stream.packets.len(),
        back as f64 / TIMES as f64,
        db(worst),
        failed.len(),
    );
    if late > 0 || (worst > 0.0 && !(decoder.info().kind == "WMA Voice" && worst < 1e-4)) {
        return Err(format!("{line}; {late} late"));
    }
    Ok(line)
}
