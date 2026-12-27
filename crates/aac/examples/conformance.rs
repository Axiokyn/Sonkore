//! Decodes the official vectors (ISO/IEC 14496-26) and prints how far each
//! is from its reference: `cargo run -p sonkore-aac --example conformance --
//! target/refs/aac/iso [part of a name]`. The directory has the streams in
//! `mp4` and the references, one WAV per file or per channel, in `wav`.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use common::{Stream, Wave, db, levels};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let root = PathBuf::from(arguments.next().unwrap_or_else(|| "target/refs/aac/iso".into()));
    let wanted = arguments.next().unwrap_or_default();
    let list = |part: &str| {
        let found = std::fs::read_dir(root.join(part)).into_iter().flatten().flatten().map(|e| e.path());
        let mut found: Vec<PathBuf> = found.collect();
        found.sort();
        found
    };
    let waves = list("wav");
    let (mut good, mut bad, mut alone, mut other) = (0, 0, 0, 0);
    for path in list("mp4") {
        let name = name(&path);
        if !name.contains(&wanted) {
            continue;
        }
        let references = references(&name, &waves);
        match measure(&path, &references) {
            Ok((line, fine)) => {
                match fine.filter(|_| !otherwise(&name)) {
                    None if otherwise(&name) => other += 1,
                    None => alone += 1,
                    Some(true) => good += 1,
                    Some(false) => bad += 1,
                }
                println!("{name:28} {line}");
            }
            Err(e) => {
                bad += 1;
                println!("{name:28} FAILED: {e}");
            }
        }
    }
    println!("{good} pass, {bad} fail, {alone} have no reference here, {other} sound otherwise on purpose");
}

/// Those that put together windows that do not fit, where the decoder does
/// not do as it is told (`Filterbank::synthesize`).
fn otherwise(name: &str) -> bool {
    name.starts_with("al03")
}

/// The references of a stream: `NAME.wav`, or one per channel, `NAME_f00.wav`
/// and so on.
fn references<'a>(name: &str, waves: &'a [PathBuf]) -> Vec<&'a Path> {
    let name = match name.strip_prefix("al_sbr_ps_") {
        // Those of the decoder that does all there is in the stream, and not
        // the "baseline" one.
        Some(number) => format!("al_sbr_ps_{}_ur", number.trim_end_matches("_new")),
        None => name.replace("al_sbr_", "al_sbr_hq_"),
    };
    let of = |path: &&PathBuf| {
        let wave = self::name(path);
        let Some(rest) = wave.strip_prefix(&name) else { return false };
        rest.is_empty()
            || (rest.len() == 4 && rest.starts_with('_') && rest.as_bytes()[2..].iter().all(u8::is_ascii_digit))
    };
    waves.iter().filter(of).map(|p| p.as_path()).collect()
}

fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn measure(path: &Path, references: &[&Path]) -> Result<(String, Option<bool>), String> {
    let stream = Stream::open(path)?;
    let (decoder, mut sound, failed) = stream.decode()?;
    // The references are cut at full scale; the decoder is not.
    let loudest = sound.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    sound.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0));
    let info = decoder.info();
    let shape = format!(
        "{:5} Hz {} ch {}{}",
        info.rate,
        info.channels,
        if info.sbr { "SBR" } else { "" },
        if info.ps { "+PS" } else { "" }
    );
    if failed > 0 {
        return Err(format!("{shape}: {failed} packets of {}", stream.packets.len()));
    }
    if references.is_empty() {
        return Ok((format!("{shape} decoded, no reference"), None));
    }
    if name(path).starts_with("al18") || name(path).starts_with("al19") {
        // They are noise that each decoder makes up: its level is what counts.
        let wave = Wave::open(references[0])?;
        let far = levels(&sound, &wave.samples, wave.channels);
        let fine = far < 1.0 && sound.len().abs_diff(wave.samples.len()) <= info.frame;
        let verdict = if fine { "pass" } else { "FAIL" };
        return Ok((format!("{shape} noise, levels of the bands within {far:.2} dB  {verdict}"), Some(fine)));
    }
    let mut line = String::new();
    let (mut mean, mut most) = (0.0f64, 0.0f64);
    for reference in references {
        let wave = Wave::open(reference)?;
        if wave.rate != info.rate {
            return Err(format!("{shape}: the reference has {} Hz", wave.rate));
        }
        for channel in 0..wave.channels {
            let theirs: Vec<f64> = wave.samples.iter().skip(channel).step_by(wave.channels).copied().collect();
            // The channel that fits best, with the start that fits best.
            let mut best = (f64::MAX, 0.0, 0, 0);
            for ours in 0..info.channels {
                let sound: Vec<f64> = sound.iter().skip(ours).step_by(info.channels).copied().collect();
                for delay in starts(&sound, &theirs, info.frame) {
                    let (rms, peak) = common::difference(&sound[delay..], &theirs);
                    if rms < best.0 {
                        best = (rms, peak, ours, delay);
                    }
                }
            }
            line += &format!(" {}@{}", best.2, best.3);
            mean = mean.max(best.0);
            most = most.max(best.1);
        }
    }
    // What the standard asks of a decoder of full accuracy: a difference of
    // 2^-15 / sqrt(12) in effective value, and never above 2^-14.
    let fine = mean < 2f64.powi(-15) / 12f64.sqrt() && most <= 2f64.powi(-14);
    let verdict = if fine { "pass" } else { "FAIL" };
    Ok((
        format!(
            "{shape} {:7.1} dB, peak {:7.1} dB  {verdict}  {line}{}",
            db(mean),
            db(most),
            if loudest > 1.0 { format!("  (reaches {loudest:.2})") } else { String::new() }
        ),
        Some(fine),
    ))
}

/// Where the reference may begin: some drop the first frames.
fn starts(ours: &[f64], theirs: &[f64], frame: usize) -> Vec<usize> {
    let longest = ours.len().saturating_sub(theirs.len().min(ours.len()));
    let near = [0, 1, 2, 3].map(|n| n * frame);
    near.into_iter().filter(|d| *d <= longest || *d == 0).collect()
}
