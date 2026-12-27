//! How many times faster than it sounds each file is decoded:
//! `cargo run --profile fast -p sonkore-vorbis --example speed -- <files>`

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::Instant;

fn main() {
    for path in std::env::args().skip(1) {
        let stream = &common::ogg::read(&std::fs::read(&path).unwrap())[0];
        let mut decoder = stream.decoder().unwrap();
        let info = decoder.info().clone();
        let mut out = Vec::new();
        let mut frames = 0;
        let spent = (0..5).map(|_| {
            decoder.reset();
            frames = 0;
            let start = Instant::now();
            for packet in &stream.packets[3..] {
                out.clear();
                frames += decoder.decode(packet, &mut out).unwrap_or(0);
            }
            start.elapsed().as_secs_f64()
        });
        let spent = spent.fold(f64::INFINITY, f64::min);
        let seconds = frames as f64 / f64::from(info.rate);
        println!("{path}: {seconds:.0} s at {} Hz, {} ch: {:.0} x", info.rate, info.channels, seconds / spent);
    }
}
