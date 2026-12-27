//! Packets with changed bits, cut, repeated and out of order, and headers in
//! the same state: whatever they say, the decoder goes on, and neither makes a
//! noise that no file has nor gives samples with an error.

mod common;

use common::ogg::{self, Stream};
use common::writer::{self, Dice, For};
use sonkore_vorbis::{Decoder, LOUDEST};

/// The files, and some streams that use more of the format.
fn streams() -> Vec<Stream> {
    let folder = std::fs::read_dir(format!("{}/tests/data", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut paths: Vec<_> = folder.map(|f| f.unwrap().path()).filter(|p| p.extension().unwrap() == "ogg").collect();
    paths.sort();
    let files = paths.iter().map(|p| ogg::read(&std::fs::read(p).unwrap()).pop().unwrap());
    // Of the first seeds, those with small blocks.
    files.chain([13, 15, 16, 17, 19].map(|seed| writer::stream(seed, 30, For::Ffmpeg))).collect()
}

/// Decodes one packet and checks what must always be so; whether it could.
fn step(decoder: &mut Decoder, last: &mut Option<usize>, packet: &[u8], out: &mut Vec<f64>) -> bool {
    out.clear();
    out.push(0.125);
    let block = decoder.block(packet);
    let result = decoder.decode(packet, out);
    assert_eq!(out[0], 0.125);
    match result {
        Ok(count) => {
            assert_eq!(count, last.map_or(0, |last| (last + block.unwrap()) / 4));
            assert_eq!(out.len(), 1 + count * decoder.info().channels);
            // Two blocks can add up where they meet.
            assert!(out.iter().all(|x| x.abs() <= LOUDEST * 2f64.sqrt()));
        }
        Err(_) => assert_eq!(out.len(), 1),
    }
    *last = block.or(*last);
    result.is_ok()
}

fn damage(dice: &mut Dice, packet: &mut Vec<u8>) {
    if packet.is_empty() {
        return;
    }
    match dice.roll(6) {
        0 => {
            for _ in 0..1 + dice.roll(20) {
                let at = dice.roll(8 * packet.len());
                packet[at / 8] ^= 1 << (at % 8);
            }
        }
        // In the envelopes.
        1 => {
            let at = dice.roll(8 * 30.min(packet.len()));
            packet[at / 8] ^= 1 << (at % 8);
        }
        2 => packet.truncate(dice.roll(packet.len() + 1)),
        3 => {
            let from = dice.roll(packet.len());
            packet[from..].iter_mut().for_each(|byte| *byte = dice.roll(256) as u8);
        }
        4 => {
            let from = dice.roll(packet.len());
            packet[from..].fill(if dice.roll(2) == 0 { 0 } else { 255 });
        }
        _ => {}
    }
}

#[test]
fn damaged_packets() {
    let mut dice = Dice(11);
    let (mut fine, mut count) = (0, 0);
    let mut out = Vec::new();
    for stream in streams() {
        let packets = &stream.packets[3..];
        let mut decoder = stream.decoder().unwrap();
        let mut last = None;
        for _ in 0..1500 {
            let mut packet = packets[dice.roll(packets.len())].clone();
            damage(&mut dice, &mut packet);
            fine += u32::from(step(&mut decoder, &mut last, &packet, &mut out));
            count += 1;
        }
    }
    assert!(fine > count / 2 && fine < count, "{fine} of {count}");
}

/// A setup with changes that is still accepted must decode something, or fail.
#[test]
fn damaged_headers() {
    let mut dice = Dice(29);
    let mut out = Vec::new();
    let mut accepted = 0;
    for stream in streams() {
        for _ in 0..120 {
            let (mut first, mut setup) = (stream.packets[0].clone(), stream.packets[2].clone());
            if dice.roll(4) == 0 {
                let at = 8 * 11 + dice.roll(8 * (first.len() - 11));
                first[at / 8] ^= 1 << (at % 8);
            } else {
                // The codebooks come first and are most of it.
                let from = if dice.roll(2) == 0 { 7 } else { setup.len() * 9 / 10 };
                for _ in 0..1 + dice.roll(2) {
                    let at = 8 * from + dice.roll(8 * (setup.len() - from));
                    setup[at / 8] ^= 1 << (at % 8);
                }
            }
            let Ok(mut decoder) = Decoder::new(&first, &setup) else { continue };
            accepted += 1;
            let mut last = None;
            for packet in stream.packets[3..].iter().take(4) {
                step(&mut decoder, &mut last, packet, &mut out);
            }
        }
    }
    assert!(accepted > 100, "{accepted}");
}

/// After the damage the sound is again the same as without it.
#[test]
fn goes_on_after() {
    let mut dice = Dice(23);
    for stream in streams() {
        let packets = &stream.packets[3..];
        let mut out = Vec::new();
        let mut whole = stream.decoder().unwrap();
        let mut last = None;
        let sound: Vec<Vec<f64>> = packets
            .iter()
            .map(|packet| {
                assert!(step(&mut whole, &mut last, packet, &mut out));
                out.clone()
            })
            .collect();
        for bad in (1..packets.len() - 2).step_by(3) {
            let mut decoder = stream.decoder().unwrap();
            let mut last = None;
            for packet in &packets[..bad] {
                step(&mut decoder, &mut last, packet, &mut out);
            }
            let mut broken = packets[bad].clone();
            damage(&mut dice, &mut broken);
            step(&mut decoder, &mut last, &broken, &mut out);
            // The next one laps with the bad one, if not with one before.
            step(&mut decoder, &mut last, &packets[bad + 1], &mut out);
            for (packet, sound) in packets[bad + 2..].iter().zip(&sound[bad + 2..]).take(3) {
                assert!(step(&mut decoder, &mut last, packet, &mut out));
                assert!(out == *sound);
            }
        }
    }
}
