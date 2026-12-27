//! How many times faster than it sounds each file is decoded, and is counted
//! by an [`Index`]: `cargo run --profile fast -p sonkore-wma --example speed
//! -- FILE…`

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::Instant;

use common::Stream;
use sonkore_wma::Index;

fn main() {
    for path in std::env::args().skip(1) {
        let stream = Stream::open(path.as_ref()).unwrap();
        let mut decoder = stream.decoder().unwrap();
        let info = decoder.info().clone();
        let (mut out, mut frames) = (Vec::new(), 0);
        let least = |run: &mut dyn FnMut()| {
            let spent = (0..5).map(|_| {
                let start = Instant::now();
                run();
                start.elapsed().as_secs_f64()
            });
            spent.fold(f64::INFINITY, f64::min)
        };
        let decoded = least(&mut || {
            frames = 0;
            for packet in &stream.packets {
                out.clear();
                frames += decoder.decode(packet, &mut out).unwrap_or(0);
            }
            out.clear();
            frames += decoder.finish(&mut out);
        });
        let counted = least(&mut || {
            let mut index = Index::new(&stream.format).unwrap();
            stream.packets.iter().for_each(|packet| _ = index.add(packet));
        });
        let seconds = frames as f64 / f64::from(info.rate);
        println!(
            "{path}: {}, {seconds:.0} s at {} Hz, {} ch: decoded at {:.0} x, counted at {:.0} x",
            info.kind,
            info.rate,
            info.channels,
            seconds / decoded,
            seconds / counted
        );
    }
}
