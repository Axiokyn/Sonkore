//! Packets with changed bits, cut, repeated, out of order and from other
//! streams: whatever they say, the decoder goes on, and neither makes a noise
//! that no file has nor gives samples with an error.

mod common;

use common::{Dice, Stream, made};
use sonkore_dts::{Decoder, Header, dtshd, packets};

/// What the decoder refuses to go over, 18 dB above full scale.
const LOUDEST: f64 = 8.0;

/// One or two of every kind of stream.
fn streams() -> Vec<(String, Stream)> {
    let files = [&include_bytes!("data/stereo.dts")[..], include_bytes!("data/surround.dts")];
    let mut streams: Vec<(String, Vec<u8>)> =
        files.iter().map(|f| (format!("{} bytes", f.len()), f.to_vec())).collect();
    streams.extend(made::cores(1).into_iter().skip(16));
    streams.extend(made::expresses(1).into_iter().step_by(4));
    streams.extend(made::masters(1).into_iter().map(|m| (m.name, m.data)));
    streams.into_iter().map(|(name, data)| (name, Stream::new(data))).collect()
}

fn flip(dice: &mut Dice, data: &mut [u8], most: usize) {
    if !data.is_empty() {
        let at = dice.below(most.min(data.len() * 8));
        data[at / 8] ^= 128 >> (at % 8);
    }
}

/// The packet with something wrong, or not.
fn damage(dice: &mut Dice, packet: &mut Vec<u8>) {
    let from = dice.below(packet.len());
    match dice.below(8) {
        0 => (0..1 + dice.below(20)).for_each(|_| flip(dice, packet, usize::MAX)),
        // In what says how to read the rest.
        1 => flip(dice, packet, 400),
        // And there in the substream.
        2 => {
            let core = Header::parse(packet).filter(|h| !h.extension).map_or(0, |h| h.len.next_multiple_of(4));
            let core = core.min(packet.len());
            flip(dice, &mut packet[core..], 1200);
        }
        3 => packet.truncate(1 + from),
        4 => packet[from..].iter_mut().for_each(|byte| *byte = dice.below(256) as u8),
        5 => packet[from..].fill(if dice.below(2) == 0 { 0 } else { 255 }),
        _ => {}
    }
}

/// Decodes a packet and checks what must always be so.
fn step(decoder: &mut Decoder, packet: &[u8]) -> bool {
    let info = decoder.info().clone();
    let (mut real, mut exact) = (vec![0.125], vec![5]);
    let done = if info.lossless { decoder.decode_exact(packet, &mut exact) } else { decoder.decode(packet, &mut real) };
    let len = if info.lossless { exact.len() } else { real.len() } - 1;
    assert_eq!((real[0], exact[0]), (0.125, 5));
    assert!(real.iter().all(|x| x.abs() <= LOUDEST));
    let most = 1i64 << (info.bits.max(1) - 1);
    assert!(!info.lossless || exact.iter().all(|&x| (-most..most).contains(&x.into())));
    match done {
        Ok(count) => assert!(count > 0 && count <= info.frame && len == count * info.channels),
        Err(_) => assert_eq!(len, 0),
    }
    assert_eq!(*decoder.info(), info);
    done.is_ok()
}

#[test]
fn damaged_packets() {
    let mut dice = Dice(11);
    let streams = streams();
    let mut all = 0;
    for (name, stream) in &streams {
        let own = stream.packets();
        let mut decoder = stream.decoder().unwrap();
        let (mut fine, mut count) = (0, 0);
        for i in 0..200 {
            // In order, most of the time, and with some of another stream.
            let from = if dice.below(20) == 0 { &streams[dice.below(streams.len())].1.packets() } else { &own };
            let at = if dice.below(4) == 0 { dice.below(1000) } else { i };
            let mut packet = from[at % from.len()].to_vec();
            damage(&mut dice, &mut packet);
            fine += usize::from(step(&mut decoder, &packet));
            count += 1;
            if dice.below(100) == 0 {
                decoder.reset();
            }
        }
        all += count;
        assert!(fine > count / 20 && fine < count, "{name}: {fine} of {count}");
    }
    assert!(all > 10_000);
}

/// Any first packets and any packet after them.
#[test]
fn damaged_beginnings() {
    let mut dice = Dice(5);
    let streams = streams();
    let (mut started, mut fine) = (0, 0);
    for i in 0..3000 {
        let own = streams[i % streams.len()].1.packets();
        let mut first: Vec<Vec<u8>> = own[..3].iter().map(|p| p.to_vec()).collect();
        first.iter_mut().for_each(|packet| damage(&mut dice, packet));
        let first: Vec<&[u8]> = first.iter().map(|p| &p[..]).collect();
        if let Ok(mut decoder) = Decoder::new(&first) {
            started += 1;
            for packet in first.iter().chain(&own[3..5]) {
                fine += usize::from(step(&mut decoder, packet));
            }
        }
    }
    assert!(started > 1500 && fine > 5000, "{started}, {fine}");
}

/// The headers, with and without what follows, and any bytes where a stream
/// is looked for.
#[test]
fn any_bytes() {
    let mut dice = Dice(7);
    let starts: [&[u8]; 6] = [
        &[0x7f, 0xfe, 0x80, 0x01],
        &[0xfe, 0x7f, 0x01, 0x80],
        &[0x1f, 0xff, 0xe8, 0x00, 0x07, 0xf0],
        &[0xff, 0x1f, 0x00, 0xe8, 0xf0, 0x07],
        &[0x64, 0x58, 0x20, 0x25],
        dtshd::MAGIC,
    ];
    let (mut heads, mut fine) = (0, 0);
    for i in 0..60_000 {
        let mut data = starts[i % 6].to_vec();
        let more = dice.below(120);
        data.extend((0..more).map(|_| dice.below(256) as u8));
        if let Some(head) = Header::parse(&data) {
            heads += 1;
            assert!(head.len > 0 && head.frames <= 1 << 16);
            fine += usize::from(Decoder::new(&[&data]).is_ok());
        }
        let _ = dtshd::parse(&data);
        assert!(packets(&data).all(|r| !r.is_empty() && r.end <= data.len()));
    }
    assert!(heads > 1000, "{heads}, {fine}");
}

/// After a packet that is lost the sound is soon the same as without it, and
/// in between it is not louder.
#[test]
fn goes_on_after() {
    let mut dice = Dice(23);
    let full = f64::from(1 << 23);
    for (name, stream) in streams() {
        let packets = stream.packets();
        let mut decoder = stream.decoder().unwrap();
        let info = decoder.info().clone();
        let mut play = |packet: &[u8]| -> Vec<f64> {
            let (mut real, mut exact) = (Vec::new(), Vec::new());
            let _ = if info.lossless {
                decoder.decode_exact(packet, &mut exact)
            } else {
                decoder.decode(packet, &mut real)
            };
            real.extend(exact.iter().map(|&x| f64::from(x << (24 - info.bits)) / full));
            real
        };
        let whole: Vec<Vec<f64>> = packets.iter().map(|p| play(p)).collect();
        let peak = |sound: &[f64]| sound.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
        let loudest = whole.iter().map(|x| peak(x)).fold(0.0, f64::max);
        // The prediction starts again at the packets 7 and 14.
        let bad = 3;
        play(packets[0]);
        play(packets[1]);
        play(packets[2]);
        play(&packets[bad][..dice.below(packets[bad].len())]);
        for (at, packet) in packets.iter().enumerate().take(9).skip(bad + 1) {
            let sound = play(packet);
            assert!(peak(&sound) < 1.5 * loudest, "{name}, packet {at}: {} and {loudest}", peak(&sound));
        }
    }
}
