//! `flac FILE...`: decodes each FLAC file whole and compares it with the MD5
//! that its encoder left in it, then seeks to places all over it and
//! compares what follows with the whole. One line per file.

use sonkore_lossless::{Stream, flac::StreamInfo};
use std::path::Path;

fn main() {
    let mut bad = 0;
    for path in std::env::args().skip(1) {
        let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
        match check(Path::new(&path)) {
            Ok(said) => println!("ok    {said}  {name}"),
            Err(said) => {
                bad += 1;
                println!("WRONG {said}  {name}");
            }
        }
    }
    std::process::exit(i32::from(bad > 0));
}

fn check(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    let mut stream = Stream::open_path(path).map_err(|e| e.to_string())?;
    let opened = start.elapsed();
    let info = stream.info().clone();
    let all = read(&mut stream, usize::MAX)?;
    let took = start.elapsed().as_secs_f64();
    let frames = all.len() / info.channels;
    let speed = frames as f64 / f64::from(info.rate) / took;
    let said = format!(
        "{:6} Hz {} ch {:2} bits {frames:9} frames, opened in {:4.1} ms, {speed:5.0}x",
        info.rate,
        info.channels,
        info.bits,
        opened.as_secs_f64() * 1e3
    );
    if frames as u64 != info.frames {
        return Err(format!("{said}: it said {}", info.frames));
    }
    let head = bytes.windows(8).position(|w| w[..4] == *b"fLaC" && w[4] & 0x7F == 0);
    let stated = head.and_then(|at| StreamInfo::parse(&bytes[at + 8..]));
    if let Some(stated) = stated.filter(|s| s.md5 != [0; 16]) {
        let width = info.bits.div_ceil(8) as usize;
        let raw: Vec<u8> =
            all.iter().flat_map(|s| (s >> (32 - info.bits)).to_le_bytes().into_iter().take(width)).collect();
        if md5(&raw) != stated.md5 {
            return Err(format!("{said}: not what was recorded"));
        }
    }
    let mut at = 0x9E37_79B9u64;
    for _ in 0..40 {
        at = at.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let frame = (at >> 33) % info.frames.max(1);
        let landed = stream.seek(frame).map_err(|e| e.to_string())?;
        let part = read(&mut stream, 5000)?;
        let from = frame as usize * info.channels;
        if landed != frame || part != all[from..all.len().min(from + 5000 * info.channels)] {
            return Err(format!("{said}: seeking to {frame}"));
        }
    }
    Ok(said)
}

fn read(stream: &mut Stream, frames: usize) -> Result<Vec<i32>, String> {
    let channels = stream.info().channels;
    let mut all = Vec::new();
    let mut part = vec![0; 4096 * channels];
    while all.len() / channels < frames {
        let wanted = (frames - all.len() / channels).min(4096) * channels;
        match stream.read_i32(&mut part[..wanted]).map_err(|e| e.to_string())? {
            0 => break,
            n => all.extend(&part[..n * channels]),
        }
    }
    Ok(all)
}

fn md5(bytes: &[u8]) -> [u8; 16] {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut state = [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476];
    let mut tail = bytes.chunks_exact(64).remainder().to_vec();
    tail.push(0x80);
    tail.resize((tail.len() + 8).next_multiple_of(64) - 8, 0);
    tail.extend((bytes.len() as u64 * 8).to_le_bytes());
    for block in bytes.chunks_exact(64).chain(tail.chunks_exact(64)) {
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (mix, word) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, 5 * i + 1),
                2 => (b ^ c ^ d, 3 * i + 5),
                _ => (c ^ (b | !d), 7 * i),
            };
            let at = word % 16 * 4;
            let word = u32::from_le_bytes([block[at], block[at + 1], block[at + 2], block[at + 3]]);
            let step = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(mix).wrapping_add(word).wrapping_add(step);
            (a, d, c, b) = (d, c, b, b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4])));
        }
        for (s, new) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(new);
        }
    }
    let mut out = [0; 16];
    for (out, s) in out.chunks_exact_mut(4).zip(state) {
        out.copy_from_slice(&s.to_le_bytes());
    }
    out
}
