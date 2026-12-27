//! Compares the decoder with FFmpeg's in all the shapes that FFmpeg's
//! encoders can write: `cargo run --profile fast -p sonkore-ac3 --example
//! matrix -- [-v]`, where `-v` is for a line for each. `written` does it with
//! the shapes that no encoder here has. FFmpeg has the coefficients in 24
//! bits, which coupling amplifies: that is the difference there is.

#[path = "../tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Mutex;

use common::{Stream, channel, db, ffmpeg, gap};

/// And how many channels they have.
const LAYOUTS: [(&str, usize); 13] = [
    ("mono", 1),
    ("stereo", 2),
    ("3.0", 3),
    ("3.0(back)", 3),
    ("quad(side)", 4),
    ("4.0", 4),
    ("5.0(side)", 5),
    ("FC+LFE", 2),
    ("2.1", 3),
    ("3.1", 4),
    ("FL+FR+LFE+BC", 4),
    ("4.1", 5),
    ("5.1(side)", 6),
];

struct Case {
    encoder: &'static str,
    rate: u32,
    layout: &'static str,
    channels: usize,
    /// Per channel, in kbit/s.
    each: usize,
    options: &'static str,
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for encoder in ["ac3", "ac3_fixed", "eac3"] {
        // The lower rates, that no encoder here has, are in `written`.
        for rate in [48000, 44100, 32000] {
            for (layout, channels) in LAYOUTS {
                for each in [32, 48, 64, 96, 128] {
                    cases.push(Case { encoder, rate, layout, channels, each, options: "" });
                }
            }
        }
        for (layout, channels) in [("stereo", 2), ("5.1(side)", 6), ("4.0", 4)] {
            for options in [
                "-channel_coupling 0",
                "-channel_coupling 1 -cpl_start_band 1",
                "-channel_coupling 1 -cpl_start_band 9",
                "-channel_coupling 1 -cpl_start_band 15",
                "-stereo_rematrixing 0",
                "-cutoff 6000",
                "-dialnorm -12 -dsur_mode on",
            ] {
                cases.push(Case { encoder, rate: 48000, layout, channels, each: 64, options });
            }
        }
    }
    cases
}

/// Sound with a little of all: tones that move, noise that comes and goes,
/// and clicks. The channels have something in common.
fn sound(channels: usize) -> String {
    let one = |c: usize| {
        format!(
            "0.2*sin(2*PI*({}+400*t)*t)+0.1*random({c})*(0.6+0.4*sin({}*t))-0.05+0.1*random(9)+0.3*lt(mod(t,0.{}),0.002)",
            200 + 97 * c,
            2 + c,
            31 + c
        )
    };
    (0..channels).map(one).collect::<Vec<_>>().join("|")
}

struct Found {
    mean: f64,
    loud: usize,
    /// Between the levels of the noise in the two, in dB.
    noise: f64,
    noisy: f64,
}

fn measure(case: &Case, path: &std::path::Path) -> Result<Found, String> {
    let Case { rate, channels, .. } = *case;
    let run = Command::new("/usr/bin/ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("aevalsrc=exprs='{}':s={rate}:d=1.5:c={}", sound(channels), case.layout))
        .args(["-c:a", case.encoder, "-b:a", &format!("{}k", case.each * channels)])
        .args(case.options.split_whitespace())
        .args(["-f", if case.encoder == "eac3" { "eac3" } else { "ac3" }])
        .arg(path)
        .output()
        .map_err(|e| e.to_string())?;
    if !run.status.success() {
        return Err(format!(
            "not encoded: {}",
            String::from_utf8_lossy(&run.stderr).lines().next().unwrap_or_default()
        ));
    }
    let stream = Stream::open(path)?;
    let (decoder, noisy, failed) = stream.decode_with(true, false)?;
    let (_, quiet, _) = stream.decode_with(false, false)?;
    let theirs = ffmpeg(path, &[])?;
    let info = decoder.info();
    if failed > 0 || (info.rate, info.channels) != (rate, channels) || theirs.len() != quiet.len() {
        return Err(format!("{failed} failed, {info:?}, {} and {} samples", quiet.len(), theirs.len()));
    }
    let mut found = Found { mean: 0.0, loud: 0, noise: 0.0, noisy: 0.0 };
    for c in 0..channels {
        let get = |x: &[f64]| channel(x, c, channels);
        let gap = gap(&get(&quiet), &get(&noisy), &get(&theirs));
        found.mean = found.mean.max(gap.mean);
        found.loud += gap.loud;
        found.noisy += gap.noisy / channels as f64;
        if gap.noisy > 0.02 {
            let noise = db(gap.theirs / gap.ours);
            if noise.abs() > found.noise.abs() {
                found.noise = noise;
            }
        }
    }
    Ok(found)
}

fn main() {
    let every = std::env::args().any(|a| a == "-v");
    let cases = cases();
    let folder = std::env::temp_dir().join(format!("sonkore-ac3-matrix-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let next = Mutex::new(cases.iter());
    // Of each encoder and rate: how many, the worst of each measure.
    let all: Mutex<BTreeMap<(&str, u32), (usize, f64, usize, f64, f64)>> = Mutex::new(BTreeMap::new());
    let mut bad = 0;
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..3)
            .map(|i| {
                let (next, all, folder) = (&next, &all, &folder);
                scope.spawn(move || {
                    let mut bad = 0;
                    let path = folder.join(i.to_string());
                    loop {
                        let Some(case) = next.lock().unwrap().next() else { return bad };
                        let Case { encoder, rate, layout, each, options, .. } = case;
                        let name = format!("{encoder} {rate} {layout} {each}k {options}");
                        match measure(case, &path) {
                            Ok(found) => {
                                let Found { mean, loud, noise, noisy } = found;
                                if every || mean > 2.5e-6 || loud > 0 {
                                    println!(
                                        "{name:60} {:.1} dB, {loud} loud blocks, noise {noise:+.2} dB in {:.0} %",
                                        db(mean),
                                        100.0 * noisy
                                    );
                                }
                                let mut all = all.lock().unwrap();
                                let all = all.entry((*encoder, *rate)).or_default();
                                all.0 += 1;
                                all.1 = all.1.max(mean);
                                all.2 += loud;
                                all.3 = all.3.max(noise.abs());
                                all.4 = all.4.max(noisy);
                            }
                            Err(e) => {
                                bad += 1;
                                println!("{name:60} FAILED: {e}");
                            }
                        }
                    }
                })
            })
            .collect();
        bad = threads.into_iter().map(|t| t.join().unwrap()).sum();
    });
    std::fs::remove_dir_all(&folder).unwrap();
    for ((encoder, rate), (count, mean, loud, noise, noisy)) in all.into_inner().unwrap() {
        println!(
            "{encoder:10} {rate:5} Hz, {count:3} files: {:.1} dB or less but for {loud} blocks; noise in up to {:.0} %, levels within {noise:.2} dB",
            db(mean),
            100.0 * noisy
        );
    }
    println!("{bad} failed");
}
