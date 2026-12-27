//! Packets with changed bits, cut, repeated, out of order and from other
//! streams: whatever they say, the decoder goes on, and neither makes a noise
//! that no file has nor gives samples with an error.

mod common;

use common::{Stream, dice::Dice, sample};
use sonkore_wma::{Decoder, Index};

/// The decoder refuses what is above +12 dB.
const LOUDEST: f64 = 4.0;

const FILES: [&str; 28] = [
    "standard-0.wma",
    "standard-1.wma",
    "standard-2.wma",
    "standard-3.wma",
    "standard-4.wma",
    "standard-5.wma",
    "standard-6.wma",
    "standard-7.wma",
    "made-1.wma",
    "made-2.wma",
    "pro-1.wma",
    "pro-2.wma",
    "pro-3.wma",
    "pro-5.1.wma",
    "pro-6.1.wma",
    "pro-7.1.wma",
    "pro-long.wma",
    "lossless-16.wma",
    "lossless-24.wma",
    "lossless-old.wma",
    "lossless-5.1.wma",
    "lossless-measured.wma",
    "voice-0.wma",
    "voice-1.wma",
    "voice-2.wma",
    "voice-3.wma",
    "voice-4.wma",
    "voice-5.wma",
];

/// The packet with something wrong, or not.
fn damage(dice: &mut Dice, packet: &mut Vec<u8>) {
    match dice.roll(8) {
        0 => (0..1 + dice.roll(20)).for_each(|_| dice.flip(packet, usize::MAX)),
        // In what says how to read the rest.
        1 => dice.flip(packet, 100),
        2 => packet.truncate(1 + dice.roll(packet.len())),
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

/// Decodes a packet, or the end if there is none, and checks what must always
/// be so.
fn step(decoder: &mut Decoder, packet: Option<&[u8]>, out: &mut Vec<f64>) -> Option<usize> {
    out.clear();
    out.push(0.125);
    let result = match packet {
        Some(packet) => decoder.decode(packet, out),
        None => Ok(decoder.finish(out)),
    };
    assert_eq!(out[0], 0.125);
    assert_eq!(out.len(), 1 + result.as_ref().unwrap_or(&0) * decoder.info().channels);
    assert!(out.iter().all(|x| x.abs() <= LOUDEST));
    result.ok()
}

#[test]
fn damaged_packets() {
    let mut dice = Dice(11);
    let streams: Vec<Stream> = FILES.iter().map(|name| sample(name)).collect();
    let mut out = Vec::new();
    for (name, stream) in FILES.iter().zip(&streams) {
        let mut decoder = stream.decoder().unwrap();
        let mut index = Index::new(&stream.format).unwrap();
        let (mut fine, mut count) = (0, 0);
        for i in 0..400 {
            // In order, most of the time, and with some of another stream.
            let from = if dice.roll(20) == 0 { &streams[dice.roll(streams.len())] } else { stream };
            let at = if dice.roll(6) == 0 { dice.roll(1000) } else { i };
            let mut packet = from.packets[at % from.packets.len()].clone();
            damage(&mut dice, &mut packet);
            let most = index.add(&packet);
            let frames = step(&mut decoder, Some(&packet), &mut out);
            assert!(frames.is_none_or(|frames| frames <= most), "{name}, packet {i}: {frames:?} of {most}");
            fine += usize::from(frames.is_some());
            count += 1;
            if dice.roll(100) == 0 {
                step(&mut decoder, None, &mut out);
            }
        }
        index.finish();
        assert!(fine > count / 5 && fine < count, "{name}: {fine} of {count}");
    }
}

/// Any format and any packets.
#[test]
fn random_bytes() {
    let mut dice = Dice(5);
    let streams: Vec<Stream> = FILES.iter().map(|name| sample(name)).collect();
    let mut out = Vec::new();
    let (mut started, mut fine) = (0, 0);
    for i in 0..3000 {
        let stream = &streams[i % streams.len()];
        let mut format = stream.format.clone();
        match dice.roll(4) {
            0 => format.extra = (0..dice.roll(60)).map(|_| dice.roll(256) as u8).collect(),
            1 => {
                format.tag = [0x160, 0x161, 0x162, 0x163, 0x0A][dice.roll(5)];
                format.channels = dice.roll(10) as u16;
                format.rate = [0, 1, 7999, 8000, 22050, 48000, 96000, u32::MAX][dice.roll(8)];
                format.bytes_per_second = [0, 1, 1000, 20000, u32::MAX][dice.roll(5)];
                format.block_align = [0, 1, 2, 33, 1000, u16::MAX][dice.roll(6)];
                format.bits = dice.roll(40) as u16;
            }
            _ if !format.extra.is_empty() => dice.flip(&mut format.extra, usize::MAX),
            _ => {}
        }
        let (Ok(mut decoder), Ok(mut index)) = (Decoder::new(&format), Index::new(&format)) else {
            assert_eq!(Decoder::new(&format).is_ok(), Index::new(&format).is_ok());
            continue;
        };
        started += 1;
        for k in 0..4 {
            let mut packet = stream.packets[k % stream.packets.len()].clone();
            if dice.roll(2) == 0 {
                packet.iter_mut().skip(1).for_each(|byte| *byte = dice.roll(256) as u8);
            }
            packet.resize(usize::from(format.block_align), dice.roll(256) as u8);
            index.add(&packet);
            fine += usize::from(step(&mut decoder, Some(&packet), &mut out).is_some());
        }
        index.finish();
        step(&mut decoder, None, &mut out);
    }
    assert!(started > 1000 && fine > 1000, "{started}, {fine}");
}

/// After a packet that is lost or cut the sound is soon the same as without
/// it, and in between it isn't louder.
#[test]
fn goes_on_after() {
    let mut dice = Dice(23);
    for name in FILES {
        let stream = sample(name);
        let index = {
            let mut index = Index::new(&stream.format).unwrap();
            stream.packets.iter().for_each(|packet| _ = index.add(packet));
            index
        };
        let channels = stream.channels();
        let mut decoder = stream.decoder().unwrap();
        let mut whole = Vec::new();
        stream.packets.iter().for_each(|packet| _ = decoder.decode(packet, &mut whole).unwrap());
        let loudest = whole.iter().fold(0.0f64, |most, x| most.max(x.abs()));
        let mut out = Vec::new();
        for bad in 0..stream.packets.len() {
            decoder.reset();
            for (number, packet) in stream.packets.iter().enumerate() {
                if number == bad {
                    if dice.roll(2) == 0 {
                        let length = dice.roll(packet.len());
                        assert!(step(&mut decoder, Some(&packet[..length]), &mut out).is_none());
                    }
                    continue;
                }
                let count = step(&mut decoder, Some(packet), &mut out);
                let count = count.unwrap_or_else(|| panic!("{name}, packet {number} after {bad}"));
                let most = out[1..].iter().fold(0.0f64, |most, x| most.max(x.abs()));
                assert!(most <= 2.0 * loudest, "{name}, packet {number} after {bad}: {most} and not {loudest}");
                // Once decoding could have started after the one that is lost,
                // all is as if it had been there.
                let first = index.end(number) - count as u64;
                let same = &whole[first as usize * channels..][..count * channels];
                if number < bad || (!name.starts_with("voice") && index.start(first) > bad) {
                    assert!(out[1..] == *same, "{name}, packet {number} after {bad}");
                }
            }
        }
    }
}
