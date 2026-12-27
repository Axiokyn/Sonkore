//! Compares what this decoder makes with what FFmpeg does of streams of every
//! kind: the ones its encoder gives, at all of its rates and layouts, and the
//! ones that the tests write.
//! `cargo run --profile fast -p sonkore-dts --example matrix -- [seeds]`, or
//! `… -- write crates/dts/tests/data` to make the data of the tests.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::write::pack;
use common::{Stream, difference, ffmpeg, floats, hash, integers, kept, made, original};
use sonkore_dts::Packing;

/// Those of FFmpeg's encoder.
const LAYOUTS: [(&str, usize); 5] = [("mono", 1), ("stereo", 2), ("quad(side)", 4), ("5.0(side)", 5), ("5.1(side)", 6)];
const RATES: [u32; 9] = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000];

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::env::temp_dir().join(format!("sonkore-dts-matrix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    if let [first, to] = &arguments[..]
        && first == "write"
    {
        write(&dir, Path::new(to));
    } else {
        let seeds = arguments.first().and_then(|s| s.parse().ok()).unwrap_or(2);
        let bad = encoded(&dir) + (1..=seeds).map(|seed| lossy(&dir, seed) + exact(&dir, seed)).sum::<usize>();
        println!("{}", if bad == 0 { "all fine".into() } else { format!("{bad} WRONG") });
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Encodes some sound with FFmpeg.
fn encode(
    dir: &Path,
    layout: (&str, usize),
    rate: u32,
    bit_rate: usize,
    adpcm: bool,
    frames: usize,
) -> Option<PathBuf> {
    let (from, to) = (dir.join("in.f32"), dir.join("out.dts"));
    let sound = original(rate, layout.1, frames);
    std::fs::write(&from, sound.iter().flat_map(|&x| (x as f32).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let mut command = Command::new("ffmpeg");
    command.args([
        "-v",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "f32le",
        "-ar",
        &rate.to_string(),
        "-ch_layout",
        layout.0,
        "-i",
    ]);
    command.arg(&from).args(["-c:a", "dca", "-strict", "-2", "-b:a", &bit_rate.to_string()]);
    command.args(["-dca_adpcm", if adpcm { "1" } else { "0" }, "-f", "dts"]).arg(&to);
    command.output().is_ok_and(|o| o.status.success()).then_some(to)
}

/// All that FFmpeg encodes, also in the other packings.
fn encoded(dir: &Path) -> usize {
    let (mut worst, mut count, mut refused, mut bad) = ((-400.0, String::new()), 0, 0, 0);
    for layout in LAYOUTS {
        for rate in RATES {
            for (each, adpcm) in [(3, false), (3, true), (8, false), (8, true)] {
                let bit_rate = layout.1 * rate as usize * each;
                let name =
                    format!("{} {rate} Hz {} kb/s{}", layout.0, bit_rate / 1000, if adpcm { " ADPCM" } else { "" });
                let Some(path) = encode(dir, layout, rate, bit_rate, adpcm, rate as usize / 2) else {
                    refused += 1;
                    continue;
                };
                let stream = Stream::open(&path).unwrap();
                let done = stream.decode().unwrap();
                let failed = done.failed;
                let ours = done.sound.real();
                let theirs = floats(&ffmpeg(&path, "f32le").unwrap_or_default());
                let (mean, _) = difference(&ours, &theirs);
                count += 1;
                if mean > worst.0 {
                    worst = (mean, name.clone());
                }
                let packed = [Packing::Little, Packing::Big14, Packing::Little14].map(|packing| {
                    let data: Vec<u8> = stream.packets().iter().flat_map(|p| pack(p, packing)).collect();
                    std::fs::write(&path, &data).unwrap();
                    let same = Stream::new(data).decode().is_ok_and(|d| d.sound.real() == ours);
                    // FFmpeg finds these only if told how they are.
                    same && (packing != Packing::Big14 || floats(&ffmpeg(&path, "f32le").unwrap_or_default()) == theirs)
                });
                if failed > 0 || ours.len() != theirs.len() || mean > -110.0 || packed.contains(&false) {
                    println!(
                        "WRONG {name}: {failed} errors, {} samples of {}, {mean:.1} dB, {packed:?}",
                        ours.len(),
                        theirs.len()
                    );
                    bad += 1;
                }
            }
        }
    }
    println!(
        "FFmpeg's encoder: {count} streams ({refused} that it refuses), at most {:.1} dB from FFmpeg ({})",
        worst.0, worst.1
    );
    bad
}

/// The core with its extensions, and Express.
fn lossy(dir: &Path, seed: u64) -> usize {
    let mut bad = 0;
    for (kind, made) in [("core", made::cores(seed)), ("Express", made::expresses(seed))] {
        let mut worst = (-400.0, String::new());
        let count = made.len();
        for (name, data) in made {
            let path = dir.join("made.dts");
            std::fs::write(&path, &data).unwrap();
            let done = Stream::new(data).decode().unwrap();
            let (info, failed) = (done.decoder.info().clone(), done.failed);
            let mut ours = done.sound.real();
            let mut theirs = floats(&ffmpeg(&path, "f32le").unwrap_or_default());
            let same = ours.len() == theirs.len();
            // The bass of Express goes through a filter that is too much for
            // the single precision of FFmpeg: some -60 dB of it are wrong.
            if kind == "Express" && info.channels == 6 {
                for sound in [&mut ours, &mut theirs] {
                    sound.iter_mut().skip(3).step_by(6).for_each(|x| *x = 0.0);
                }
            }
            let (mean, _) = difference(&ours, &theirs);
            if failed > 0 || !same || mean > -110.0 {
                println!("WRONG {name}: {failed} errors, {} samples of {}, {mean:.1} dB", ours.len(), theirs.len());
                bad += 1;
            }
            if mean > worst.0 {
                worst = (mean, name);
            }
        }
        println!("{kind}, seed {seed}: {count} streams, at most {:.1} dB from FFmpeg ({})", worst.0, worst.1);
    }
    bad
}

/// Master Audio. FFmpeg takes no more than three sets of channels, and of two
/// pairs around only one.
fn exact(dir: &Path, seed: u64) -> usize {
    let (mut bad, mut same, mut apart) = (0, 0, 0);
    let made = made::masters(seed);
    let count = made.len();
    for master in made {
        let path = dir.join("made.dts");
        std::fs::write(&path, &master.data).unwrap();
        let done = Stream::new(master.data).decode().unwrap();
        let (info, failed) = (done.decoder.info().clone(), done.failed);
        let ours = done.sound.exact();
        let theirs: Vec<i32> =
            integers(&ffmpeg(&path, "s32le").unwrap_or_default()).iter().map(|x| x >> (32 - info.bits)).collect();
        let fine = failed == 0 && ours[master.skipped..] == master.sound[master.skipped..];
        if ours == theirs {
            same += 1;
        } else if fine && (theirs.is_empty() || theirs.len() * 8 == ours.len() * 6) {
            apart += 1;
        } else {
            println!("WRONG {}: {failed} errors, the original {fine}, FFmpeg's other", master.name);
            bad += 1;
        }
    }
    println!(
        "Master Audio, seed {seed}: {count} streams, {same} the same as FFmpeg, {apart} that it does not take whole"
    );
    bad
}

/// The files of the tests: some of FFmpeg's encoder, and `references.bin`,
/// with a few samples of what FFmpeg makes of each stream.
fn write(dir: &Path, to: &Path) {
    let files = [
        ("mono.dts", LAYOUTS[0], 8000, 64000, false, 8000),
        ("stereo.dts", LAYOUTS[1], 44100, 512_000, false, 16000),
        ("surround.dts", LAYOUTS[4], 48000, 1_411_200, true, 9600),
    ];
    let mut references = Vec::new();
    let mut streams = Vec::new();
    for (name, layout, rate, bit_rate, adpcm, frames) in files {
        let data = std::fs::read(encode(dir, layout, rate, bit_rate, adpcm, frames).unwrap()).unwrap();
        std::fs::write(to.join(name), &data).unwrap();
        streams.push((name.to_string(), data));
    }
    streams.extend(made::cores(1));
    streams.extend(made::expresses(1));
    for (name, data) in streams {
        let path = dir.join("made.dts");
        std::fs::write(&path, &data).unwrap();
        references.extend(hash(&data).to_le_bytes());
        let info = Stream::new(data).decoder().unwrap().info().clone();
        let theirs = floats(&ffmpeg(&path, "f32le").unwrap());
        println!("{name}: {} samples", theirs.len());
        references.extend(kept(theirs.len(), info.channels).flat_map(|i| (theirs[i] as f32).to_le_bytes()));
    }
    for master in made::masters(1) {
        references.extend(hash(&master.data).to_le_bytes());
    }
    std::fs::write(to.join("references.bin"), references).unwrap();
}
