//! The files of `tests/data`, which `data.py` makes.
#![allow(dead_code)]

use sonkore_opus::{Decoder, Head};

/// One of each so many decoded samples is in the `.ref` files.
pub const STEP: usize = 101;

pub const NAMES: [&str; 19] = [
    "silk-8k-mono",
    "silk-12k-60ms",
    "silk-16k-stereo",
    "silk-fec-40ms",
    "silk-dtx",
    "hybrid-10ms",
    "hybrid-stereo",
    "celt-stereo",
    "celt-10ms-mono",
    "celt-5ms-low",
    "celt-2.5ms",
    "celt-120ms",
    "celt-loud",
    "changes",
    "changes-10ms",
    "splices",
    "surround-5.1",
    "surround-7.1",
    "discrete",
];

pub fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

pub struct Stream {
    pub head: Head,
    /// The range decoder at the end of each packet, and its bytes.
    pub packets: Vec<(u32, Vec<u8>)>,
}

impl Stream {
    pub fn read(name: &str) -> Stream {
        let file = data(&format!("{name}.bit"));
        let size = u16::from_le_bytes([file[0], file[1]]) as usize;
        let (head, mut rest) = file[2..].split_at(size);
        let mut packets = Vec::new();
        while let Some((lead, more)) = rest.split_first_chunk::<8>() {
            let word = |at: usize| u32::from_be_bytes(std::array::from_fn(|i| lead[at + i]));
            let (packet, more) = more.split_at(word(0) as usize);
            packets.push((word(4), packet.to_vec()));
            rest = more;
        }
        Stream { head: Head::parse(head).unwrap(), packets }
    }

    pub fn decoder(&self) -> Decoder {
        Decoder::new(&self.head).unwrap()
    }

    /// The whole sound, interleaved.
    pub fn decode(&self) -> Vec<f64> {
        let mut decoder = self.decoder();
        let mut out = Vec::new();
        for (_, packet) in &self.packets {
            decoder.decode(packet, &mut out).unwrap();
        }
        out
    }
}

/// Root of the mean square.
pub fn level(x: impl IntoIterator<Item = f64>) -> f64 {
    let (sum, count) = x.into_iter().fold((0.0, 0), |(sum, count), x| (sum + x * x, count + 1));
    (sum / (count as f64).max(1.0)).sqrt()
}

pub fn peak(x: &[f64]) -> f64 {
    x.iter().fold(0.0, |peak, x| peak.max(x.abs()))
}

pub fn db(level: f64) -> f64 {
    20.0 * level.log10()
}
