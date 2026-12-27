//! Compares the decoder with FFmpeg's, in all the shapes that LAME and
//! FFmpeg can write, or in the files given:
//! `cargo run --profile fast -p sonkore-mp3 --example matrix -- [files]`

#[path = "../tests/common/mod.rs"]
mod common;

use common::compare::{Difference, decibels};
use common::ffmpeg::{ffmpeg, run};
use common::frames::{decode, split};
use common::signal::{signal, wav};
use common::writer::{self, Dice, Kind, Layer3};
use sonkore_mp3::{Error, Header, Tag};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Prints how far a file is from FFmpeg's sound; whether it is near enough.
fn compare(name: &str, path: &Path) -> bool {
    let file = std::fs::read(path).unwrap();
    let mut frames = split(&file);
    let Some(first) = frames.first().and_then(|f| Header::parse(f)) else {
        println!("FAIL {name}: no frames");
        return false;
    };
    if Tag::parse(frames[0]).is_some() {
        frames.remove(0);
    }
    let start = Instant::now();
    let (found, errors) = decode(&frames);
    let spent = start.elapsed().as_secs_f64();
    let expected = ffmpeg(&frames);
    // It leaves out frames at the start that lack something, and we don't.
    let frame = first.frames * first.channels;
    let early = errors.iter().take_while(|(_, e)| *e == Error::NotYet).count();
    let (skip, d) = (0..=early + 1)
        .map(|k| (k, Difference::new(found.get(k * frame..).unwrap_or_default(), &expected)))
        .min_by(|a, b| a.1.rms.total_cmp(&b.1.rms))
        .unwrap();
    let lost = (found.len() - skip * frame) as f64 - expected.len() as f64;
    let fine = d.db() < -120.0 && lost.abs() <= 2.0 * frame as f64;
    let seconds = found.len() as f64 / first.channels as f64 / f64::from(first.rate);
    if let Some(folder) = std::env::var_os("KEEP").filter(|_| !fine) {
        std::fs::copy(path, Path::new(&folder).join(name.replace(' ', "_"))).unwrap();
    }
    println!(
        "{} {name}: {} frames, {:.0} dB, peak {:.0} dB, level {:.0} dB, {:.0} x{}{}",
        if fine { "PASS" } else { "FAIL" },
        frames.len(),
        d.db(),
        decibels(d.peak),
        decibels(d.level),
        seconds / spent,
        if errors.is_empty() { String::new() } else { format!(", errors {:?}", &errors[..errors.len().min(5)]) },
        if skip > 0 || lost != 0.0 { format!(", {skip} frames later, {lost} samples more") } else { String::new() },
    );
    fine
}

fn main() {
    let files: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    if !files.is_empty() {
        let bad = files.iter().filter(|f| !compare(&f.display().to_string(), f)).count();
        std::process::exit(i32::from(bad > 0));
    }
    let folder = std::env::temp_dir().join(format!("sonkore-mp3-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (sound, coded) = (folder.join("sound.wav"), folder.join("coded.mp3"));
    let (sound, out) = (sound.to_str().unwrap(), coded.to_str().unwrap());
    let (mut count, mut bad) = (0, 0);
    let quick = std::env::var_os("QUICK").is_some();
    let mut check = |name: String| {
        count += 1;
        bad += u32::from(!compare(&name, &coded));
    };
    for rate in [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000] {
        if quick {
            break;
        }
        for channels in [1, 2] {
            std::fs::write(sound, wav(rate, channels, &signal(rate, channels, 6 * rate as usize))).unwrap();
            let (low, middle, high) = match rate {
                32000.. => ("48", "128", "320"),
                16000.. => ("16", "64", "160"),
                _ => ("8", "32", "64"),
            };
            let mut ways = vec![
                vec!["-b", low],
                vec!["-b", middle, "-p"],
                vec!["-b", high, "--allshort"],
                vec!["-V", "2"],
                vec!["-V", "7", "--allshort"],
                vec!["-b", high, "--nores", "--noshort"],
                vec!["-b", middle, "--freeformat"],
            ];
            if channels == 2 {
                ways.push(vec!["-b", middle, "-m", "s"]);
                ways.push(vec!["-b", middle, "-m", "f"]);
                ways.push(vec!["-b", middle, "-m", "d", "--allshort"]);
            }
            for way in ways {
                run(
                    "/usr/bin/lame",
                    &[&["-S", "-t", "--resample", &format!("{}", f64::from(rate) / 1000.0)], &way[..], &[sound, out]]
                        .concat(),
                );
                check(format!("lame {rate} Hz {channels} ch {}", way.join(" ")));
            }
            let ffmpeg = ["-v", "error", "-y", "-i", sound];
            for bits in ["32k", "128k"].into_iter().take(if rate < 16000 { 1 } else { 2 }) {
                run(
                    "/usr/bin/ffmpeg",
                    &[&ffmpeg[..], &["-c:a", "libmp3lame", "-b:a", bits, "-f", "mp3", out]].concat(),
                );
                check(format!("libmp3lame {rate} Hz {channels} ch {bits}"));
            }
            if rate >= 16000 {
                for bits in if rate >= 32000 {
                    ["32k", "56k", "96k", "192k", "384k"]
                } else {
                    ["8k", "32k", "64k", "96k", "160k"]
                } {
                    // MPEG 1 has rates only for one channel and others only for two.
                    if rate >= 32000
                        && (channels == 1 && bits == "384k" || channels == 2 && matches!(bits, "32k" | "56k"))
                    {
                        continue;
                    }
                    run("/usr/bin/ffmpeg", &[&ffmpeg[..], &["-c:a", "mp2", "-b:a", bits, "-f", "mp2", out]].concat());
                    check(format!("mp2 {rate} Hz {channels} ch {bits}"));
                }
            }
        }
    }
    let mut dice = Dice(7);
    for kind in [Kind::Mono, Kind::Plain, Kind::Joint] {
        std::fs::write(&coded, (0..300).flat_map(|_| writer::layer1(&mut dice, kind)).collect::<Vec<_>>()).unwrap();
        check(format!("random layer I {kind:?}"));
        for (version, rate) in (0..9).map(|i| (i / 3, i % 3)) {
            let mut writer = Layer3::new(version, rate, kind);
            std::fs::write(&coded, (0..300).flat_map(|_| writer.frame(&mut dice)).collect::<Vec<_>>()).unwrap();
            check(format!("random layer III {version} {rate} {kind:?}"));
        }
    }
    std::fs::remove_dir_all(&folder).unwrap();
    println!("{count} compared, {bad} failed");
    std::process::exit(i32::from(bad > 0));
}
