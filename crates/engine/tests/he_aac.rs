//! HE-AAC: a plain AAC decoder plays it at half its rate, without the upper
//! half of the sound, and says nothing. Here it has to come out whole, and
//! plain AAC as what it is. The files are made here.

use std::path::{Path, PathBuf};

use sonkore_engine::decode;

/// Bits, the first one the highest of the first byte.
#[derive(Default)]
struct Bits(Vec<bool>);

impl Bits {
    fn put(&mut self, value: u32, n: usize) -> &mut Self {
        self.0.extend((0..n).rev().map(|i| value >> i & 1 == 1));
        self
    }
    fn bytes(&self) -> Vec<u8> {
        self.0.chunks(8).map(|c| c.iter().enumerate().fold(0, |b, (i, &on)| b | (on as u8) << (7 - i))).collect()
    }
}

/// A frame of silence in mono, with its ADTS header; `sbr` adds the start of
/// a spectral band replication element, which is what makes it HE-AAC.
fn frame(rate_index: u32, sbr: bool) -> Vec<u8> {
    let mut b = Bits::default();
    // A single channel: its gain, one long window without any band, and no
    // pulses, noise shaping or gain control.
    b.put(0, 3).put(0, 4).put(100, 8).put(0, 1).put(0, 2).put(0, 1).put(0, 6).put(0, 1).put(0, 3);
    if sbr {
        // A fill element of 8 bytes, of the kind "SBR data".
        b.put(6, 3).put(8, 4).put(0xd, 4).put(0, 30).put(0, 30);
    }
    b.put(7, 3);
    let body = b.bytes();
    let mut h = Bits::default();
    h.put(0xfff, 12).put(0, 3).put(1, 1).put(1, 2).put(rate_index, 4).put(0, 1).put(1, 3).put(0, 4);
    h.put(body.len() as u32 + 7, 13).put(0x7ff, 11).put(0, 2);
    let mut all = h.bytes();
    all.extend(body);
    all
}

fn file(dir: &Path, name: &str, rate_index: u32, sbr: bool) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, frame(rate_index, sbr).repeat(60)).unwrap();
    path
}

/// Its rate, decoder and how many frames it gives.
fn open(path: &Path) -> (u32, String, usize) {
    let mut d = decode::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let ch = d.info().channels;
    let (mut buf, mut frames) = (vec![0.0; 1000 * ch], 0);
    loop {
        match d.read_f64(&mut buf).unwrap() {
            0 => return (d.info().rate, d.info().decoder.clone(), frames),
            n => frames += n,
        }
    }
}

#[test]
fn he_aac_comes_out_whole() {
    let dir = std::env::temp_dir().join(format!("sonkore-he-aac-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Plain AAC, at a usual rate and at one HE-AAC could have (24 kHz).
    for (index, rate) in [(3, 48_000), (6, 24_000)] {
        let (r, decoder, frames) = open(&file(&dir, &format!("plain-{rate}.aac"), index, false));
        assert_eq!((r, decoder.as_str(), frames), (rate, "Sonkore", 60 * 1024));
    }
    let (rate, decoder, frames) = open(&file(&dir, "he.aac", 6, true));
    assert_eq!((rate, decoder.as_str(), frames), (48_000, "Sonkore", 60 * 2048));
    let _ = std::fs::remove_dir_all(&dir);
}
