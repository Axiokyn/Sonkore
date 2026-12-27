//! Compares the decoder with FFmpeg's, in all the shapes that FFmpeg's
//! encoder can write and in those that no encoder here can, written by
//! chance: `cargo run --profile fast -p sonkore-aac --example matrix --
//! [plain|noise|main|ltp|sbr|ps|phases] [how many of each]`.
//!
//! `matrix write KIND SEED CORE OUT` writes one of the latter from a plain
//! `.aac` file, for the tests.

#[path = "../../src/bits.rs"]
#[allow(dead_code)]
mod bits;
#[path = "../../tests/common/mod.rs"]
mod common;
#[path = "../../src/tables/bands.rs"]
#[allow(dead_code)]
mod limits;
mod ps;
mod sbr;
mod writer;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use common::{SIZE, Stream, db, difference, ffmpeg, levels, powers};
use writer::{Chance, High, Plan, file, predict};

const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

struct Case {
    kind: &'static str,
    rate: u32,
    channels: usize,
    seed: u64,
    /// For FFmpeg's encoder.
    options: String,
}

impl Case {
    fn name(&self) -> String {
        format!("{} {} Hz {} ch {} {}", self.kind, self.rate, self.channels, self.options, self.seed)
    }
}

fn cases(kind: &str, many: u64) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |kind, rate, channels, seed, options: String| {
        cases.push(Case { kind, rate, channels, seed, options });
    };
    let plain = "-aac_pns 0";
    if ["", "plain"].contains(&kind) {
        for rate in RATES {
            for channels in 1..=8 {
                add("plain", rate, channels, 0, format!("-b:a {}k {plain}", (rate / 1000).max(12) as usize * channels));
            }
        }
        for coder in ["twoloop", "fast"] {
            for rate in [44100, 48000, 32000] {
                for each in [24, 48, 96, 160, 256] {
                    let options = format!("-b:a {}k -aac_coder {coder} {plain}", 2 * each);
                    add("plain", rate, 2, 0, options);
                }
            }
        }
        for more in
            ["-aac_ms 1", "-aac_ms 0 -aac_is 1", "-aac_ms 0 -aac_is 0 -aac_tns 0", "-aac_pce 1", "-q:a 0.2", "-q:a 4"]
        {
            add("plain", 44100, 2, 0, format!("{more} {plain}"));
        }
    }
    if ["", "noise"].contains(&kind) {
        for rate in [48000, 44100, 24000] {
            for channels in [1, 2] {
                for each in [16, 32, 64] {
                    add("noise", rate, channels, 0, format!("-b:a {}k -aac_pns 1", each * channels));
                }
            }
        }
    }
    for seed in 0..many {
        for (name, rates) in [("main", &RATES[..12]), ("ltp", &RATES[..12]), ("sbr", &RATES[3..12])] {
            for (i, &rate) in rates.iter().enumerate().filter(|_| kind.is_empty() || kind == name) {
                if name == "sbr" && !(8000..=24000).contains(&rate) {
                    continue;
                }
                for channels in [1, 2] {
                    let each = (rate as usize / 1000).max(16);
                    let options = format!("-b:a {}k {plain}", each * channels);
                    add(
                        ["main", "ltp", "sbr"].into_iter().find(|n| *n == name).unwrap(),
                        rate,
                        channels,
                        100 * seed + i as u64,
                        options,
                    );
                }
            }
        }
        for name in ["ps", "phases"] {
            for (i, rate) in [24000, 22050, 16000, 12000, 11025, 8000].into_iter().enumerate() {
                if kind.is_empty() || kind == name {
                    add(name, rate, 1, 100 * seed + i as u64, format!("-b:a 32k {plain}"));
                }
            }
        }
    }
    cases
}

/// Sound with a little of all: tones that move, noise that comes and goes,
/// and clicks. Each channel has its own.
fn sound(channels: usize) -> String {
    let one = |c: usize| {
        format!(
            "0.2*sin(2*PI*({}+400*t)*t)+0.15*random({c})*(0.6+0.4*sin({}*t))-0.07+0.4*lt(mod(t,0.{}),0.002)",
            200 + 97 * c,
            2 + c,
            31 + c
        )
    };
    // The same in the first two, in part: there is something to share.
    (0..channels).map(one).collect::<Vec<_>>().join("|")
}

fn encode(case: &Case, out: &Path) -> Result<(), String> {
    let mut rates = case.rate.to_string();
    if case.rate == 7350 {
        rates = "8000".into();
    }
    let layout = ["mono", "stereo", "3.0", "4.0", "5.0", "5.1", "6.1(back)", "7.1"][case.channels - 1];
    let run = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("aevalsrc=exprs='{}':s={rates}:d=3:c={layout}", sound(case.channels)))
        .args(["-c:a", "aac", "-strict", "-2"])
        .args(case.options.split_whitespace())
        .arg("-f")
        .arg("adts")
        .arg(out)
        .output()
        .map_err(|e| e.to_string())?;
    if run.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&run.stderr).trim().into()) }
}

/// What the case asks for, out of a plain stream.
fn change(kind: &str, seed: u64, plain: &Stream) -> Vec<u8> {
    let config = u32::from(plain.config[0]) << 8 | u32::from(plain.config[1]);
    let index = (config >> 7 & 15) as usize;
    let channels = (config >> 3 & 15) as usize;
    let plan = Plan { stereo: matches!(kind, "ps" | "phases"), phases: kind == "phases", group: 12 };
    match kind {
        "main" | "ltp" => {
            let profile = if kind == "main" { 0 } else { 3 };
            let mut chance = Chance::new(seed);
            let bands = usize::from(limits::PREDICTED[index]);
            let packets: Vec<_> = plain.packets.iter().map(|p| predict(p, profile, bands, &mut chance)).collect();
            file(&packets, &plain.config, profile)
        }
        "sbr" | "ps" | "phases" => {
            let mut high = High::new(seed, RATES[index], channels, 1024, plan);
            let packets: Vec<_> = plain.packets.iter().map(|p| high.add(p)).collect();
            file(&packets, &plain.config, 1)
        }
        _ => file(&plain.packets, &plain.config, 1),
    }
}

/// How far from FFmpeg's sound, and whether that is near enough.
fn run(case: &Case, folder: &Path) -> Result<(String, bool), String> {
    let path = folder.join(format!("{}.aac", case.name().replace([' ', ':'], "_")));
    encode(case, &path)?;
    if !["plain", "noise"].contains(&case.kind) {
        let made = change(case.kind, case.seed, &Stream::open(&path)?);
        std::fs::write(&path, made).map_err(|e| e.to_string())?;
    }
    let stream = Stream::open(&path)?;
    let (decoder, ours, failed) = stream.decode()?;
    let info = decoder.info();
    let mut theirs = ffmpeg(&path, &[])?;
    if info.sbr && info.channels == 1 {
        // It makes HE-AAC of one channel stereo, in case parametric stereo
        // comes later.
        theirs = theirs.into_iter().step_by(2).collect();
    }
    // The first frame of SBR is not smoothed here, since it starts from
    // nothing; its end is in the second one.
    let skip = if info.sbr { 2 * info.frame * info.channels } else { 0 }.min(theirs.len());
    let (mean, most) = difference(&ours[skip..], &theirs[skip..]);
    let level = db((theirs.iter().map(|x| x * x).sum::<f64>() / theirs.len() as f64).sqrt());
    let shape = format!("{} Hz {} ch{}", info.rate, info.channels, if info.ps { " PS" } else { "" });
    let mut fine = failed == 0 && ours.len() == theirs.len();
    let line = if case.kind == "noise" {
        let far = levels(&ours, &theirs, info.channels);
        fine &= far < 1.0;
        format!("levels of the bands within {far:.2} dB")
    } else if case.kind == "phases" {
        // In the few bands below the lowest frequency, FFmpeg goes from one
        // phase to the next the wrong way round. The official streams
        // (al_sbr_ps_04_new) show it: 30 dB nearer to the reference here.
        let far = above(&ours[skip..], &theirs[skip..], info.channels);
        fine &= far < 1e-5;
        format!("{:.1} dB, and {:.1} dB without the lowest bands", db(mean), db(far))
    } else {
        // SBR can make a subband with nothing in it 60 dB louder, with
        // FFmpeg's rounding in it.
        // And its predictors for Main drift by a little, against the official
        // streams.
        fine &= match case.kind {
            "main" => mean < 3e-5,
            "plain" | "ltp" => mean < 1e-6 && most < 1e-5,
            _ => mean < 1e-5 && most < 1e-3,
        };
        format!("{:.1} dB, peak {:.1} dB, level {level:.1} dB", db(mean), db(most))
    };
    if fine {
        let _ = std::fs::remove_file(&path);
    }
    let lost = if failed > 0 || ours.len() != theirs.len() {
        format!(", {failed} of {} failed, {} samples against {}", stream.packets.len(), ours.len(), theirs.len())
    } else {
        String::new()
    };
    Ok((format!("{} -> {shape}: {line}{lost}", case.name()), fine))
}

/// The effective value of the difference, without the lowest frequencies.
fn above(ours: &[f64], theirs: &[f64], channels: usize) -> f64 {
    let of = |channel: usize| {
        let step = |sound: &'_ [f64]| sound.iter().skip(channel).step_by(channels).copied().collect::<Vec<_>>();
        let (a, b) = (step(ours), step(theirs));
        powers(a.iter().zip(&b).map(|(a, b)| a - b))[SIZE / 32..].iter().sum::<f64>().sqrt()
    };
    (0..channels).map(of).fold(0.0, f64::max)
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [write, kind, seed, core, out] = &arguments[..]
        && write == "write"
    {
        let plain = Stream::open(Path::new(core)).unwrap();
        std::fs::write(out, change(kind, seed.parse().unwrap(), &plain)).unwrap();
        return;
    }
    let kind = arguments.first().map_or("", |k| k);
    let many = arguments.get(1).map_or(3, |n| n.parse().unwrap());
    let folder: PathBuf = std::env::temp_dir().join(format!("sonkore-aac-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let cases = cases(kind, many);
    let next = Mutex::new((0, 0));
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                loop {
                    let at = {
                        let mut next = next.lock().unwrap();
                        next.0 += 1;
                        next.0 - 1
                    };
                    let Some(case) = cases.get(at) else { return };
                    let (line, fine) = run(case, &folder).unwrap_or_else(|e| (format!("{}: {e}", case.name()), false));
                    println!("{} {line}", if fine { "ok  " } else { "FAIL" });
                    next.lock().unwrap().1 += usize::from(!fine);
                }
            });
        }
    });
    let bad = next.lock().unwrap().1;
    println!("{} of {} are near enough", cases.len() - bad, cases.len());
    if bad == 0 {
        let _ = std::fs::remove_dir_all(&folder);
    } else {
        println!("the others are in {}", folder.display());
        std::process::exit(1);
    }
}
