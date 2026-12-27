//! How many times faster than it sounds each file is decoded:
//! `cargo run --profile fast -p sonkore-dts --example speed -- FILE…`
//! and some made streams of DTS Express, of which there are no files.

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::Instant;

use common::{Stream, made};

fn main() {
    let files = std::env::args().skip(1).map(|path| (Stream::open(path.as_ref()).unwrap(), path));
    let made = made::expresses(1).into_iter().step_by(6).map(|(name, data)| (Stream::new(data.repeat(100)), name));
    for (stream, path) in files.chain(made) {
        let mut decoder = stream.decoder().unwrap();
        let packets = stream.packets();
        let (mut real, mut exact) = (Vec::new(), Vec::new());
        let info = decoder.info().clone();
        let mut frames = 0;
        let spent = (0..5).map(|_| {
            decoder.reset();
            frames = 0;
            let start = Instant::now();
            for packet in &packets {
                real.clear();
                exact.clear();
                let done = if info.lossless {
                    decoder.decode_exact(packet, &mut exact)
                } else {
                    decoder.decode(packet, &mut real)
                };
                frames += done.unwrap_or(0);
            }
            start.elapsed().as_secs_f64()
        });
        let spent = spent.fold(f64::INFINITY, f64::min);
        let seconds = frames as f64 / f64::from(info.rate);
        println!(
            "{path}: {}, {seconds:.1} s at {} Hz, {} ch: {:.0} x",
            info.kind,
            info.rate,
            info.channels,
            seconds / spent
        );
    }
}
