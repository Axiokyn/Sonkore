//! Packets with changed bits, cut, repeated, out of order and from other
//! streams: whatever they say, the decoder goes on, and neither makes a noise
//! that no file has nor gives samples with an error.

mod common;

use common::Stream;
use sonkore_aac::{Decoder, adts};

/// The decoder refuses what is above +30 dB: predictions that amplify what
/// they repeat reach +12 dB in intact files.
const LOUDEST: f64 = 32.0;

const FILES: [&str; 10] = [
    "noise.aac",
    "pair.aac",
    "one.aac",
    "main.aac",
    "ltp.aac",
    "sbr.aac",
    "ps.aac",
    "phases.aac",
    "surround.aac",
    "wide.aac",
];

/// Chance that is the same each time (xorshift).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % count
    }

    fn flip(&mut self, data: &mut [u8], bits: usize) {
        let at = self.roll(bits.min(8 * data.len()));
        data[at / 8] ^= 128 >> (at % 8);
    }

    /// The packet with something wrong, or not.
    fn damage(&mut self, packet: &mut Vec<u8>) {
        match self.roll(7) {
            0 => (0..1 + self.roll(20)).for_each(|_| self.flip(packet, usize::MAX)),
            // In what says how to read the rest.
            1 => self.flip(packet, 120),
            // At the end is what says of SBR.
            2 => {
                let from = packet.len() - packet.len().min(1 + self.roll(100));
                self.flip(&mut packet[from..], usize::MAX);
            }
            3 => packet.truncate(1 + self.roll(packet.len())),
            4 => {
                let from = self.roll(packet.len());
                packet[from..].iter_mut().for_each(|byte| *byte = self.roll(256) as u8);
            }
            5 => {
                let from = self.roll(packet.len());
                packet[from..].fill(if self.roll(2) == 0 { 0 } else { 255 });
            }
            _ => {}
        }
    }
}

/// Decodes a packet and checks what must always be so.
fn step(decoder: &mut Decoder, packet: &[u8], out: &mut Vec<f64>) -> bool {
    out.clear();
    out.push(0.125);
    let result = decoder.decode(packet, out);
    assert_eq!(out[0], 0.125);
    let info = decoder.info();
    match result {
        Ok(count) => {
            assert_eq!((count, out.len()), (info.frame, 1 + count * info.channels));
            assert!(out.iter().all(|x| x.abs() <= LOUDEST));
        }
        Err(_) => assert_eq!(out.len(), 1),
    }
    assert!(decoder.used() <= packet.len());
    result.is_ok()
}

#[test]
fn damaged_packets() {
    let mut dice = Dice(11);
    let streams: Vec<Stream> = FILES.iter().map(|name| common::sample(name)).collect();
    let mut out = Vec::new();
    for (name, stream) in FILES.iter().zip(&streams) {
        let mut decoder = stream.decoder().unwrap();
        let (mut fine, mut count) = (0, 0);
        for i in 0..700 {
            // In order, most of the time, and with some of another stream.
            let from = if dice.roll(20) == 0 { &streams[dice.roll(streams.len())] } else { stream };
            let at = if dice.roll(4) == 0 { dice.roll(1000) } else { i };
            let mut packet = from.packets[at % from.packets.len()].clone();
            dice.damage(&mut packet);
            fine += usize::from(step(&mut decoder, &packet, &mut out));
            count += 1;
            if dice.roll(100) == 0 {
                decoder.reset();
            }
        }
        assert!(fine > count / 5 && fine < count, "{name}: {fine} of {count}");
    }
}

/// Any configuration, any first packets and any packet after them.
#[test]
fn random_bytes() {
    let mut dice = Dice(5);
    let streams: Vec<Stream> = FILES.iter().map(|name| common::sample(name)).collect();
    let mut out = Vec::new();
    let (mut started, mut fine) = (0, 0);
    for i in 0..4000 {
        let mut some = |most: usize| -> Vec<u8> { (0..dice.roll(most)).map(|_| dice.roll(256) as u8).collect() };
        let (config, mut first) = (some(12), [some(300), some(300), some(300)]);
        let stream = &streams[i % streams.len()];
        let mut config = if i % 3 == 0 { config } else { stream.config.clone() };
        if i % 3 == 1 {
            dice.flip(&mut config, usize::MAX);
        }
        if i % 2 == 0 {
            first = std::array::from_fn(|i| stream.packets[i].clone());
            first.iter_mut().for_each(|packet| dice.damage(packet));
        }
        let first: Vec<&[u8]> = first.iter().map(|p| &p[..]).collect();
        if let Ok(mut decoder) = Decoder::new(&config, &first) {
            started += 1;
            for packet in &first {
                fine += usize::from(step(&mut decoder, packet, &mut out));
            }
            fine += usize::from(step(&mut decoder, &stream.packets[i % 9], &mut out));
        }
        if let Ok(header) = adts::header(&config) {
            assert!(header.frame >= header.header);
        }
    }
    assert!(started > 1000 && fine > 1000, "{started}, {fine}");
}

#[test]
fn any_adts_header() {
    let mut dice = Dice(7);
    let mut fine = 0;
    for _ in 0..100_000 {
        let mut data: Vec<u8> = (0..dice.roll(12)).map(|_| dice.roll(256) as u8).collect();
        if let [a, b, ..] = &mut data[..] {
            (*a, *b) = (0xFF, *b | 0xF0);
        }
        if let Ok(header) = adts::header(&data) {
            fine += 1;
            assert!(header.header >= adts::HEADER && header.frame >= header.header && header.blocks >= 1);
        }
    }
    assert!(fine > 1000);
}

/// After a packet that is lost the sound is soon the same as without it, and
/// in between it isn't louder.
#[test]
fn goes_on_after() {
    let mut dice = Dice(23);
    for name in FILES {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        let mut out = Vec::new();
        let whole: Vec<Vec<f64>> = stream
            .packets
            .iter()
            .map(|packet| {
                step(&mut decoder, packet, &mut out);
                out.clone()
            })
            .collect();
        let peak = |x: &[f64]| x.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
        let loudest = whole.iter().map(|x| peak(x)).fold(0.0, f64::max);
        for bad in 2..stream.packets.len() - 3 {
            decoder.reset();
            for packet in &stream.packets[bad.saturating_sub(9)..bad] {
                step(&mut decoder, packet, &mut out);
            }
            let packet = &stream.packets[bad];
            step(&mut decoder, &packet[..dice.roll(packet.len())], &mut out);
            for (at, packet) in stream.packets.iter().enumerate().skip(bad + 1).take(12) {
                assert!(step(&mut decoder, packet, &mut out), "{name}, packet {at} after {bad}");
                assert!(peak(&out) < 1.5 * loudest, "{name}, packet {at} after {bad}: {}", peak(&out));
                if ["noise.aac", "pair.aac", "one.aac", "surround.aac", "wide.aac"].contains(&name) && at > bad + 1 {
                    let (_, most) = common::difference(&out, &whole[at]);
                    assert!(most < 1e-9, "{name}, packet {at} after {bad}: {most:e}");
                }
            }
        }
    }
}
