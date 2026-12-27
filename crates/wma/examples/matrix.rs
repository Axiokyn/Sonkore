//! Encodes a sound with both of FFmpeg's encoders of WMA at every rate, number
//! of channels and bit rate, and prints how far what is decoded here is from
//! what FFmpeg decodes, and from the sound itself:
//! `cargo run --profile fast -p sonkore-wma --example matrix`

#[path = "../tests/common/mod.rs"]
mod common;

use std::process::Command;

use common::{Stream, db, difference, effective, ffmpeg, shift};

/// A sound that never repeats, noise that comes and goes, and clicks.
const LEFT: &str = "0.2*sin(2*PI*(200+300*t)*t)+0.1*(random(0)-0.5)*(1+sin(3*t))+0.3*lt(mod(t,0.31),0.002)";
const RIGHT: &str = "0.2*sin(2*PI*997*t)+0.1*(random(1)-0.5)*(1+cos(4*t))";

fn main() {
    let folder = std::env::temp_dir().join(format!("sonkore-wma-matrix-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let (mut count, mut worst, mut bad) = (0, f64::NEG_INFINITY, 0);
    for encoder in ["wmav1", "wmav2"] {
        for rate in [8000, 11025, 16000, 22050, 32000, 44100, 48000] {
            for channels in [1, 2] {
                for kbps in [24, 32, 48, 64, 96, 128, 192, 256, 320] {
                    let (sound, file) = (folder.join("sound.wav"), folder.join("sound.wma"));
                    let exprs = if channels == 1 { LEFT.to_string() } else { format!("{LEFT}|{RIGHT}") };
                    let run = |arguments: &[&str], out: &std::path::Path| {
                        let done = Command::new("ffmpeg").args(["-v", "fatal", "-y"]).args(arguments).arg(out).status();
                        done.unwrap().success()
                    };
                    let source = format!("aevalsrc=exprs='{exprs}':s={rate}:d=4");
                    assert!(run(&["-f", "lavfi", "-i", &source, "-c:a", "pcm_f32le"], &sound));
                    let bits = format!("{kbps}k");
                    // It does not make them all.
                    if !run(&["-i", sound.to_str().unwrap(), "-c:a", encoder, "-b:a", &bits], &file) {
                        continue;
                    }
                    let stream = Stream::open(&file).unwrap();
                    let info = stream.decoder().unwrap().info().clone();
                    let (ours, failed) = stream.decode().unwrap();
                    let mut theirs = ffmpeg(&file, &[]).unwrap();
                    // FFmpeg starts with half a frame more, and does not give
                    // the last one.
                    let frame = info.frame * channels;
                    theirs.truncate(theirs.len() - frame);
                    let far = db(difference(&ours, &theirs[frame..]).0);
                    let original = ffmpeg(&sound, &[]).unwrap();
                    let late = shift(&ours, &original, channels);
                    let sure = original.len().min(ours.len() - frame);
                    let lost = db(difference(&ours[..sure], &original[..sure]).0) - db(effective(&original));
                    println!(
                        "{encoder} {rate:5} Hz, {channels} ch, {kbps:3} kbit/s: {far:7.1} dB from FFmpeg, {lost:6.1} dB from \
                         the original, {late} late, {} frames of {}, {failed} failed",
                        ours.len() / channels,
                        original.len() / channels
                    );
                    count += 1;
                    worst = worst.max(far);
                    bad += usize::from(far > -110.0 || failed > 0 || late != 0 || ours.len() < original.len());
                }
            }
        }
    }
    std::fs::remove_dir_all(&folder).unwrap();
    println!("{count} files, the farthest at {worst:.1} dB from FFmpeg, {bad} bad");
    std::process::exit(i32::from(bad > 0));
}
