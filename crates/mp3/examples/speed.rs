//! How many times faster than it sounds each file is decoded:
//! `cargo run --profile fast -p sonkore-mp3 --example speed -- <files>`

#[path = "../tests/common/mod.rs"]
mod common;

use common::frames::split;
use sonkore_mp3::{Decoder, Header};
use std::time::Instant;

fn main() {
    for path in std::env::args().skip(1) {
        let file = std::fs::read(&path).unwrap();
        let frames = split(&file);
        let header = Header::parse(frames[0]).unwrap();
        let mut out = Vec::new();
        let spent = (0..5).map(|_| {
            let mut decoder = Decoder::new();
            let start = Instant::now();
            for frame in &frames {
                out.clear();
                let _ = decoder.decode(frame, &mut out);
            }
            start.elapsed().as_secs_f64()
        });
        let spent = spent.fold(f64::INFINITY, f64::min);
        let seconds = frames.len() as f64 * header.frames as f64 / f64::from(header.rate);
        println!(
            "{path}: {seconds:.0} s of layer {} at {} Hz, {} ch: {:.0} x",
            header.layer,
            header.rate,
            header.channels,
            seconds / spent
        );
    }
}
