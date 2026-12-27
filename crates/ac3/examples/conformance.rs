//! Decodes the samples of FFmpeg's tests (`fate/ac3` and `fate/eac3`) and
//! more real streams, and prints how far each is from FFmpeg's decoder and,
//! for those that there are, from Nero's: `cargo run --profile fast -p
//! sonkore-ac3 --example conformance -- target/refs [part of a name]`.
//!
//! The references that come with the samples (`.pcm`) are not used: they are
//! 16 bits of FFmpeg with the compression for small rooms applied, and this
//! decoder has none. The FFmpeg of this computer, which its own tests hold to
//! those references, gives the same without it.

#[path = "../tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use common::{Stream, channel, db, difference, ffmpeg, gap, rms};

/// Packets for the hybrid transform. In FFmpeg the vectors of one of the
/// seven tables (`ff_eac3_vq_hebap4`) are one place away from where the
/// standard has them, so that the coefficients with that pointer are others.
const HYBRID: [&str; 9] = [
    "buggy_aht_5.1_384",
    "casablanca_aht_mono_64",
    "coupling_aht",
    "csi_miami_5.1_256_spx",
    "csi_miami_5.1_256_spx_small",
    "csi_miami_stereo_128_spx",
    "csi_miami_stereo_128_spx_small",
    "dependent",
    "rio_bravo_mono_64_spx",
];

/// What is compared of each file, in seconds; all of it is decoded.
const SECONDS: usize = 30;

fn main() {
    let mut arguments = std::env::args().skip(1);
    let root = PathBuf::from(arguments.next().unwrap_or_else(|| "target/refs".into()));
    let wanted = arguments.next().unwrap_or_default();
    let mut files: Vec<PathBuf> = ["fate/ac3", "fate/eac3", "samples/ac3", "my-ac3/samples", "my-ac3/raw"]
        .iter()
        .flat_map(|part| std::fs::read_dir(root.join(part)).into_iter().flatten().flatten().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "ac3" || e == "eac3" || e == "ec3"))
        .filter(|path| name(path).contains(&wanted))
        .collect();
    files.reverse();
    let files = Mutex::new(files);
    let results = Mutex::new([0, 0]);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                loop {
                    let Some(path) = files.lock().unwrap().pop() else { return };
                    let nero = root.join(format!("my-ac3/samples/{}_nero.flac", name(&path)));
                    let nero = nero.exists().then(|| ("Nero", nero));
                    for (whose, reference) in std::iter::once(("FFmpeg", path.clone())).chain(nero) {
                        let (line, good) = measure(&path, whose, &reference).unwrap_or_else(|e| (e, false));
                        results.lock().unwrap()[usize::from(good)] += 1;
                        println!("{:36} {whose:6} {} {line}", name(&path), if good { "pass" } else { "FAIL" });
                    }
                }
            });
        }
    });
    let [bad, good] = results.into_inner().unwrap();
    println!("{good} pass, {bad} fail");
}

fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// How many frames of theirs come before ours: the ones where they are most
/// alike.
fn start(ours: &[f64], theirs: &[f64], channels: usize) -> usize {
    let (ours, theirs) = (channel(ours, 0, channels), channel(theirs, 0, channels));
    let (from, len) = (ours.len() / 3, 4096);
    let far = |delay: &usize| difference(&ours[from..][..len], &theirs[from + delay..][..len]).0;
    (0..4096).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0)
}

fn measure(path: &Path, whose: &str, reference: &Path) -> Result<(String, bool), String> {
    let mut stream = Stream::open(path)?;
    let nero = whose == "Nero";
    // Up to where the file is damaged, if it is: past it each decoder makes
    // up what it wants.
    let mut decoder = stream.decoder()?;
    let mut scratch = Vec::new();
    let count = stream.packets.len();
    let bad = stream.packets.iter().position(|packet| {
        scratch.clear();
        decoder.decode(packet, &mut scratch).is_err()
    });
    let info = decoder.info();
    let channels = info.channels;
    let most = SECONDS * info.rate as usize / info.frame;
    stream.packets.truncate(bad.unwrap_or(count).min(most));
    let (_, mut noisy, _) = stream.decode_with(true, nero)?;
    let (_, mut quiet, _) = stream.decode_with(false, nero)?;
    let mut theirs = ffmpeg(reference, &["-t", &(SECONDS + 1).to_string()])?;
    if nero {
        theirs.drain(..start(&quiet, &theirs, channels) * channels);
        // It applies the compression where that makes the sound louder, and
        // not where fainter: what it changes in FFmpeg there.
        let (with, without) = (ffmpeg(path, &["-drc_scale", "1"])?, ffmpeg(path, &[])?);
        let block = 256 * channels;
        let both = with.chunks_exact(block).zip(without.chunks_exact(block));
        for ((with, without), ours) in both.zip(noisy.chunks_exact_mut(block).zip(quiet.chunks_exact_mut(block))) {
            if rms(with) > rms(without) {
                for (i, (with, without)) in with.iter().zip(without).enumerate() {
                    ours.0[i] += with - without;
                    ours.1[i] += with - without;
                }
            }
        }
    }
    let of = |x: &[f64], c| channel(x, c, channels);
    let gaps: Vec<_> = (0..channels).map(|c| gap(&of(&quiet, c), &of(&noisy, c), &of(&theirs, c))).collect();
    let mean = db(gaps.iter().map(|g| g.mean).fold(0.0, f64::max));
    let worst = gaps.iter().map(|g| g.all).fold(0.0, f64::max);
    // Against how loud it is, as a whole.
    let all = db(gaps.iter().map(|g| g.all * g.all).sum::<f64>().sqrt() / (rms(&theirs) * (channels as f64).sqrt()));
    let loud = gaps.iter().map(|g| g.loud).max().unwrap_or(0);
    // Where there is noise enough to tell.
    let noise = gaps.iter().filter(|g| db(g.ours) > -100.0).map(|g| db(g.theirs / g.ours).abs()).fold(0.0, f64::max);
    let hybrid = HYBRID.contains(&&name(path)[..]);
    let good = if nero {
        db(worst) < -98.0 && noise < 1.0
    } else if hybrid {
        all < -30.0 && noise < 1.0
    } else {
        // At the first block where the channels have different transforms
        // FFmpeg mixes up the end of the block before, once in a file.
        mean < -115.0 && loud <= 1 && noise < 1.0
    };
    let mut line = format!(
        "{} Hz {channels} ch {:4} kbit/s | {mean:6.1} dB but for {loud} of {} blocks, all {:6.1} dB, {all:6.1} of the sound | noise {noise:.1} dB",
        info.rate,
        info.bit_rate / 1000,
        gaps[0].blocks,
        db(worst),
    );
    if let Some(bad) = bad {
        line += &format!(" | damaged from packet {bad} of {count}");
    }
    if hybrid && !nero {
        line += " | hybrid";
    }
    Ok((line, good && theirs.len() + 512 * channels >= quiet.len()))
}
