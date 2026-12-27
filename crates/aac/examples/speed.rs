//! How many times faster than it sounds each file is decoded:
//! `cargo run --profile fast -p sonkore-aac --example speed -- FILE…`

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::Instant;

use common::Stream;

fn main() {
    for path in std::env::args().skip(1) {
        let stream = Stream::open(path.as_ref()).unwrap();
        let mut decoder = stream.decoder().unwrap();
        let mut out = Vec::new();
        let spent = (0..5).map(|_| {
            decoder.reset();
            let start = Instant::now();
            for packet in &stream.packets {
                out.clear();
                let _ = decoder.decode(packet, &mut out);
            }
            start.elapsed().as_secs_f64()
        });
        let spent = spent.fold(f64::INFINITY, f64::min);
        let info = decoder.info();
        let seconds = (stream.packets.len() * info.frame) as f64 / f64::from(info.rate);
        let kind = ["", " with SBR", " with SBR and PS"][usize::from(info.sbr) + usize::from(info.ps)];
        println!("{path}: {seconds:.0} s at {} Hz, {} ch{kind}: {:.0} x", info.rate, info.channels, seconds / spent);
    }
}
