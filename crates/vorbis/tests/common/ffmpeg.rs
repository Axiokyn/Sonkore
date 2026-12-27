//! The programs of this computer: only the examples use them, the tests don't.

use std::process::Command;

pub fn run(program: &str, args: &[&str]) -> Vec<u8> {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

/// The last `count` samples of what FFmpeg's own decoder makes of a file,
/// interleaved. It gives more than that: something for the first packet.
pub fn ffmpeg(path: &str, count: usize) -> Vec<f64> {
    let args = ["-v", "error", "-flags2", "+skip_manual", "-c:a", "vorbis", "-i", path, "-f", "f64le", "-"];
    let out = run("/usr/bin/ffmpeg", &args);
    let samples = out.as_chunks::<8>().0;
    samples[samples.len().saturating_sub(count)..].iter().map(|&b| f64::from_le_bytes(b)).collect()
}

/// The same of libvorbis, that FFmpeg rounds to 16 bits, and leaves with the
/// channels in Vorbis' order.
pub fn libvorbis(path: &str, channels: usize) -> Vec<f64> {
    let args = ["-v", "error", "-flags2", "+skip_manual", "-c:a", "libvorbis", "-i", path, "-f", "s16le", "-"];
    let out = run("/usr/bin/ffmpeg", &args);
    let order: &[usize] = match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 5, 3, 4],
        7 => &[0, 2, 1, 6, 5, 3, 4],
        8 => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => &[0, 1, 2, 3][..channels.min(4)],
    };
    let samples = out.as_chunks::<2>().0.iter().map(|&b| f64::from(i16::from_le_bytes(b)) / 32768.0);
    let samples: Vec<f64> = samples.collect();
    samples.chunks_exact(channels).flat_map(|frame| order.iter().map(|&channel| frame[channel])).collect()
}
