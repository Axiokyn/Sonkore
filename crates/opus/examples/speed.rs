//! How many times faster than real time the test vectors are decoded, in
//! stereo and with one thread.
//!
//! ```text
//! cargo run --profile fast --example speed -- target/refs/opus/vectors/opus_newvectors
//! ```

use std::path::Path;
use std::time::Instant;

use sonkore_opus::{Decoder, Head};

fn main() {
    let directory = std::env::args().nth(1).expect("speed <directory of the vectors>");
    let head = Head::parse(b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0").unwrap();
    for number in 1..=12 {
        let file = std::fs::read(Path::new(&directory).join(format!("testvector{number:02}.bit"))).unwrap();
        let mut packets = Vec::new();
        let mut rest = &file[..];
        while rest.len() >= 8 {
            let size = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            packets.push(&rest[8..8 + size]);
            rest = &rest[8 + size..];
        }
        let mut decoder = Decoder::new(&head).unwrap();
        let mut out = Vec::new();
        let mut best = f64::MAX;
        let mut frames = 0;
        for _ in 0..5 {
            decoder.reset();
            frames = 0;
            let start = Instant::now();
            for packet in &packets {
                out.clear();
                frames += decoder.decode(packet, &mut out).unwrap();
            }
            best = best.min(start.elapsed().as_secs_f64());
        }
        let bytes: usize = packets.iter().map(|packet| packet.len()).sum();
        let seconds = frames as f64 / 48000.0;
        println!(
            "vector {number:2}: {:6.0} times real time, {:4.0} kbit/s",
            seconds / best,
            bytes as f64 * 0.008 / seconds
        );
    }
}
