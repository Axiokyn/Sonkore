//! The programs of this computer: only the examples use them, the tests don't.

use sonkore_mp3::Header;
use std::io::Write;
use std::process::{Command, Stdio};

pub fn run(program: &str, args: &[&str]) -> Vec<u8> {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

/// What FFmpeg's decoder makes of these frames, interleaved. It may leave
/// some out at the start.
pub fn ffmpeg(frames: &[&[u8]]) -> Vec<f64> {
    let first = Header::parse(frames[0]).unwrap();
    let kind = usize::from(first.layer) - 1;
    let args =
        ["-v", "error", "-flags2", "+skip_manual", "-f", "mp3", "-c:a", ["mp1float", "mp2float", "mp3float"][kind]];
    let mut child = Command::new("/usr/bin/ffmpeg")
        .args(args)
        .args(["-i", "-", "-f", "f64le", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // It can't read the free format: that goes with the bit rate it has.
    let file: Vec<u8> =
        frames.iter().flat_map(|f| if first.bitrate.is_none() { said(f) } else { f.to_vec() }).collect();
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || input.write_all(&file));
    let out = child.wait_with_output().unwrap();
    let _ = writer.join().unwrap();
    out.stdout.as_chunks::<8>().0.iter().map(|&b| f64::from_le_bytes(b)).collect()
}

/// A frame of free format whose length is that of a bit rate, saying so.
fn said(frame: &[u8]) -> Vec<u8> {
    let mut ways = (1..15u8).map(|rate| {
        let mut other = frame.to_vec();
        other[2] = other[2] & 15 | rate << 4;
        other
    });
    ways.find(|w| Header::parse(w).unwrap().len == Some(w.len())).unwrap_or_else(|| frame.to_vec())
}
