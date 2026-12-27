//! Decodes files whole, checks that every seek lands on the exact frame, and
//! compares them with a reference made by something else:
//!
//!     check FILE[=REFERENCE.f64] ...
//!
//! The reference is raw f64le, interleaved. Prints, for each file, what it
//! is, its frames, the difference with the reference (dB below full scale,
//! and the frames it is off by), the seeks that failed and the speed.

use std::path::Path;
use std::time::Instant;

use sonkore_media::Stream;

fn main() {
    let mut wrong = 0;
    for argument in std::env::args().skip(1) {
        let (file, reference) = argument.split_once('=').unwrap_or((&argument, ""));
        let name = Path::new(file).file_name().unwrap_or_default().to_string_lossy();
        match check(file, reference) {
            Ok((line, good)) => {
                wrong += usize::from(!good);
                println!("{} {name}: {line}", if good { "ok  " } else { "BAD " });
            }
            Err(e) => {
                wrong += 1;
                println!("FAIL {name}: {e}");
            }
        }
    }
    println!("{wrong} wrong");
    std::process::exit(i32::from(wrong > 0));
}

fn check(file: &str, reference: &str) -> Result<(String, bool), Box<dyn std::error::Error>> {
    let mut stream = Stream::open_path(Path::new(file))?;
    let info = stream.info().clone();
    let n = info.channels;
    let started = Instant::now();
    let mut all = Vec::new();
    let mut part = vec![0.0; 4096 * n];
    loop {
        match stream.read_f64(&mut part)? {
            0 => break,
            got => all.extend_from_slice(&part[..got * n]),
        }
    }
    let speed = all.len() as f64 / n as f64 / f64::from(info.rate) / started.elapsed().as_secs_f64();
    let frames = (all.len() / n) as u64;
    let mut line = format!(
        "{} {} Hz {n} ch {} bits{}, {frames} frames",
        info.codec,
        info.rate,
        info.bits,
        if info.float { " float" } else { "" }
    );
    let mut good = info.frames.is_none_or(|said| said == frames);
    if !good {
        line += &format!(" (said {:?})", info.frames);
    }
    if !reference.is_empty() {
        let bytes = std::fs::read(reference)?;
        let wanted: Vec<f64> = bytes.as_chunks().0.iter().map(|&b| f64::from_le_bytes(b)).collect();
        let (shift, db) = difference(&all, &wanted, n);
        let floor = if info.lossless { f64::NEG_INFINITY } else { -80.0 };
        // (The last packet of a lossy file often says that it is shorter, which
        // what made the reference may not mind.)
        let more = wanted.len().wrapping_sub(all.len()) / n;
        let same_length = more == 0 || !info.lossless && more < 2048;
        line += &format!(", differs {db:.1} dB, {shift} frames off, reference {} frames", wanted.len() / n);
        good &= db <= floor && shift == 0 && same_length;
        if db > floor && shift.abs() < 3000 {
            line += &where_apart(&all, &wanted, n, shift);
        }
    }
    let (mut seeks, mut bad) = (0, Vec::new());
    let mut random = 12345u64;
    let mut picks = vec![0, 1, frames / 2, frames.saturating_sub(1), frames];
    picks.extend([2, 10, 100, 1000, 2049, 5000, 20_000].map(|back| frames.saturating_sub(back)));
    for _ in 0..40 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        picks.push((random >> 20) % (frames + 1));
    }
    let (mut worst, mut apart) = (0.0f64, 0.0f64);
    for frame in picks {
        seeks += 1;
        let started = Instant::now();
        let at = stream.seek(frame)?;
        let length = 1 + (frame % 3000) as usize;
        let mut part = vec![0.0; length * n];
        let mut got = 0;
        while got < length {
            match stream.read_f64(&mut part[got * n..])? {
                0 => break,
                more => got += more,
            }
        }
        worst = worst.max(started.elapsed().as_secs_f64());
        let from = frame as usize * n;
        let wanted = &all[from..(from + length * n).min(all.len())];
        // (Lossy decoders sum in another order after a seek: rounding.)
        let near = |(a, b): (&f64, &f64)| if info.lossless { a == b } else { (a - b).abs() < 1e-9 };
        apart = part.iter().zip(wanted).fold(apart, |apart, (a, b)| apart.max((a - b).abs()));
        if at != frame || got * n != wanted.len() || !part.iter().zip(wanted).all(near) {
            let first = part.iter().zip(wanted).position(|pair| !near(pair)).unwrap_or(0) / n;
            let last = part.iter().zip(wanted).rposition(|pair| !near(pair)).unwrap_or(0) / n;
            bad.push((frame, first..last + 1));
        }
    }
    good &= bad.is_empty();
    line += &format!(", {} of {seeks} seeks wrong, slowest {:.1} ms, {speed:.0}x", bad.len(), worst * 1000.0);
    if !bad.is_empty() {
        line += &format!(" {:?}, up to {:.0} dB", &bad[..bad.len().min(6)], 20.0 * apart.log10());
    }
    Ok((line, good))
}

/// Which pieces of 1000 frames are not alike.
fn where_apart(ours: &[f64], theirs: &[f64], n: usize, shift: i64) -> String {
    let skip = |samples: &[f64], frames: i64| samples[(frames.max(0) as usize * n).min(samples.len())..].to_vec();
    let (ours, theirs) = (skip(ours, shift), skip(theirs, -shift));
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let pieces = ours.chunks(1000 * n).zip(theirs.chunks(1000 * n));
    let total = pieces.len();
    for (at, (a, b)) in pieces.enumerate() {
        if a.iter().zip(b).any(|(a, b)| (a - b).abs() > 1e-4) {
            match runs.last_mut() {
                Some(run) if run.1 == at => run.1 += 1,
                _ => runs.push((at, at + 1)),
            }
        }
    }
    let count: usize = runs.iter().map(|run| run.1 - run.0).sum();
    format!(" ({count} of {total} thousands apart: {:?})", &runs[..runs.len().min(4)])
}

/// The shift that makes them most alike, and what is left there.
fn difference(ours: &[f64], theirs: &[f64], n: usize) -> (i64, f64) {
    let rms = |shift: i64, most: usize| {
        let (a, b) = if shift >= 0 { (shift as usize * n, 0) } else { (0, shift.unsigned_abs() as usize * n) };
        let pairs = ours.iter().skip(a).zip(theirs.iter().skip(b)).take(most);
        let (sum, count) = pairs.fold((0.0, 0usize), |(sum, count), (x, y)| (sum + (x - y) * (x - y), count + 1));
        if count == 0 { f64::INFINITY } else { 10.0 * (sum / count as f64).log10() }
    };
    let here = rms(0, usize::MAX);
    if here < -60.0 {
        return (0, here);
    }
    let best = (-3000..=3000).min_by(|&a, &b| rms(a, 20_000 * n).total_cmp(&rms(b, 20_000 * n))).unwrap_or(0);
    (best, rms(best, usize::MAX))
}
