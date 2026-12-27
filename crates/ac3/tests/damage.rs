//! Packets with changed bits, cut, repeated, out of order and from other
//! streams: whatever they say, the decoder goes on, and neither makes a noise
//! that no file has nor gives samples with an error. A checksum tells of the
//! damage; here half of them are made right again, so that it is not the only
//! guard.

mod common;

use common::writer::{Chance, Shape, seal};
use common::{Stream, difference, sample};
use sonkore_ac3::{Decoder, Header};

/// The decoder refuses what is above +30 dB: what makes sense of wrong bits
/// can be louder than any sound, though not by much, since all is relative to
/// full scale.
const LOUDEST: f64 = 32.0;

const FILES: [&str; 4] = ["pair.ac3", "pair.eac3", "five.ac3", "five.eac3"];

fn flip(chance: &mut Chance, data: &mut [u8]) {
    let at = chance.below(data.len() as u32) as usize;
    data[at] ^= 1 << chance.below(8);
}

/// The packet with something wrong, or not.
fn damage(chance: &mut Chance, packet: &mut Vec<u8>) {
    let len = packet.len() as u32;
    let from = chance.below(len) as usize;
    match chance.below(8) {
        0 => (0..1 + chance.below(20)).for_each(|_| flip(chance, packet)),
        // In what says how to read the rest.
        1 | 2 => flip(chance, &mut packet[2..60.min(len as usize)]),
        3 => packet.truncate(1 + from),
        4 => packet[from..].iter_mut().for_each(|byte| *byte = chance.below(256) as u8),
        5 => packet[from..].fill(if chance.one_in(2) { 0 } else { 255 }),
        // It seems to be of another length.
        6 => packet.extend_from_within(from..),
        _ => {}
    }
    if chance.one_in(2) && packet.len() > 8 {
        let enhanced = Header::parse(packet).is_none_or(|header| header.enhanced);
        seal(packet, enhanced);
    }
}

/// Decodes a packet and checks what must always be so.
fn step(decoder: &mut Decoder, packet: &[u8], out: &mut Vec<f64>) -> bool {
    out.clear();
    out.push(0.125);
    let result = decoder.decode(packet, out);
    assert_eq!(out[0], 0.125);
    match result {
        Ok(count) => {
            assert_eq!(out.len(), 1 + count * decoder.info().channels);
            assert!(count > 0 && count <= 96 * 256);
            assert!(out.iter().all(|x| x.abs() <= LOUDEST));
        }
        Err(_) => assert_eq!(out.len(), 1),
    }
    result.is_ok()
}

fn streams() -> Vec<Stream> {
    let written = (0..60).map(|seed| Stream { packets: Shape::stream(seed, false).1 });
    FILES.map(sample).into_iter().chain(written).collect()
}

#[test]
fn damaged_packets() {
    let mut chance = Chance::new(11);
    let streams = streams();
    let mut out = Vec::new();
    let (mut fine, mut count) = (0, 0);
    for stream in &streams {
        let mut decoder = stream.decoder().unwrap();
        for i in 0..120 {
            // In order, most of the time, and with some of another stream.
            let other = &streams[chance.below(streams.len() as u32) as usize];
            let from = if chance.one_in(20) { other } else { stream };
            let at = if chance.one_in(4) { chance.below(1000) as usize } else { i };
            let mut packet = from.packets[at % from.packets.len()].clone();
            damage(&mut chance, &mut packet);
            fine += usize::from(step(&mut decoder, &packet, &mut out));
            count += 1;
            if chance.one_in(100) {
                decoder.reset();
            }
        }
    }
    assert!(fine > count / 5 && fine < count * 4 / 5, "{fine} of {count}");
}

/// Any first packets and any packet after them.
#[test]
fn random_bytes() {
    let mut chance = Chance::new(5);
    let streams = streams();
    let mut out = Vec::new();
    let (mut started, mut fine) = (0, 0);
    for i in 0..3000 {
        let stream = &streams[i % streams.len()];
        let first: [Vec<u8>; 3] = std::array::from_fn(|k| {
            if i % 3 == 0 {
                // After the start that they must have, so that they are read.
                let enhanced = chance.one_in(2);
                let bytes = 8 + chance.below(600) as usize;
                let mut some: Vec<u8> = (0..bytes).map(|_| chance.below(256) as u8).collect();
                some[..2].copy_from_slice(&[0x0b, 0x77]);
                if enhanced {
                    // As long as it says, and of the first programme.
                    some.truncate(bytes / 2 * 2);
                    some[2..4].copy_from_slice(&(bytes as u16 / 2 - 1).to_be_bytes());
                    some[5] = 16 << 3 | some[5] & 7;
                    seal(&mut some, true);
                }
                return some;
            }
            let mut packet = stream.packets[k].clone();
            damage(&mut chance, &mut packet);
            packet
        });
        let first: Vec<&[u8]> = first.iter().map(|p| &p[..]).collect();
        if let Ok(mut decoder) = Decoder::new(&first) {
            started += 1;
            for packet in &first {
                fine += usize::from(step(&mut decoder, packet, &mut out));
            }
            step(&mut decoder, &stream.packets[i % 7], &mut out);
        }
    }
    assert!(started > 1000 && fine > 1000, "{started}, {fine}");
}

#[test]
fn any_header() {
    let mut chance = Chance::new(7);
    let mut fine = 0;
    for _ in 0..100_000 {
        let len = chance.below(14) as usize;
        let mut data: Vec<u8> = (0..len).map(|_| chance.below(256) as u8).collect();
        if let [a, b, ..] = &mut data[..] {
            (*a, *b) = if chance.one_in(4) { (0x77, 0x0b) } else { (0x0b, 0x77) };
        }
        if let Some(header) = Header::parse(&data) {
            fine += 1;
            assert!(header.len >= 2 && header.len <= 4096);
            assert!([256, 512, 768, 1536].contains(&header.frames));
            assert!((8000..=48000).contains(&header.rate) && header.bit_rate > 0);
        }
    }
    assert!(fine > 1000, "{fine}");
}

/// After a packet that is lost the next one starts from silence, where what
/// the transform folds is heard for half a block, and the ones after it are
/// the same as without the loss.
#[test]
fn goes_on_after() {
    let peak = |x: &[f64]| x.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
    for name in FILES {
        let stream = sample(name);
        let mut decoder = stream.decoder().unwrap();
        let mut out = Vec::new();
        let whole: Vec<Vec<f64>> = stream
            .packets
            .iter()
            .map(|packet| {
                assert!(step(&mut decoder, packet, &mut out));
                out.clone()
            })
            .collect();
        let loudest = whole.iter().map(|x| peak(x)).fold(0.0, f64::max);
        for bad in 1..stream.packets.len() - 2 {
            decoder.reset();
            step(&mut decoder, &stream.packets[bad - 1], &mut out);
            let packet = &stream.packets[bad];
            assert!(!step(&mut decoder, &packet[..packet.len() / 2], &mut out));
            assert!(step(&mut decoder, &stream.packets[bad + 1], &mut out));
            assert!(peak(&out) < 1.5 * loudest, "{name}, after {bad}: {}", peak(&out));
            // The block with the end of what is lost is the only one that is not.
            let block = 256 * decoder.info().channels;
            assert_eq!(difference(&out[1 + block..], &whole[bad + 1][1 + block..]).1, 0.0);
            assert!(step(&mut decoder, &stream.packets[bad + 2], &mut out));
            assert!(out == whole[bad + 2]);
        }
    }
}
