//! Packets that are damaged, cut, repeated, lost or out of order, and plain
//! noise: nothing may panic, and what is not an error may not be a blast.

mod common;

use common::{NAMES, Stream, peak};
use sonkore_opus::{Decoder, Error, Head, packet_frames};

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 20) as usize % n
    }
}

fn damage(dice: &mut Dice, packet: &mut Vec<u8>) {
    let len = packet.len().max(1);
    match dice.below(7) {
        // A bit here and there, sometimes only in what says how it is.
        0 => {
            for _ in 0..=dice.below(4) {
                let at = dice.below(len);
                packet.iter_mut().skip(at).take(1).for_each(|byte| *byte ^= 1 << dice.below(8));
            }
        }
        1 => packet.iter_mut().take(2).for_each(|byte| *byte ^= 1 << dice.below(8)),
        2 => packet.truncate(dice.below(len)),
        3 => {
            let from = dice.below(len);
            packet.iter_mut().skip(from).for_each(|byte| *byte = dice.next() as u8);
        }
        4 => packet.iter_mut().skip(1).for_each(|byte| *byte = dice.next() as u8),
        5 => packet.extend((0..dice.below(300)).map(|_| dice.next() as u8)),
        _ => {
            let fill = [0, 255][dice.below(2)];
            packet.iter_mut().skip(1).for_each(|byte| *byte = fill);
        }
    }
}

#[derive(Default, Debug)]
struct Seen {
    packets: usize,
    errors: usize,
    peak: f64,
}

impl Seen {
    /// 18 dB over full scale: no music gets there, so more is an error.
    fn hear(&mut self, out: &[f64]) {
        assert!(out.iter().all(|x| x.abs() <= 8.0));
        self.peak = self.peak.max(peak(out));
    }
}

/// Decodes a packet and checks what must always be true.
fn give(decoder: &mut Decoder, channels: usize, packet: &[u8], out: &mut Vec<f64>, seen: &mut Seen) {
    out.clear();
    out.push(0.25);
    seen.packets += 1;
    match decoder.decode(packet, out) {
        Ok(frames) => {
            assert_eq!(out.len(), 1 + frames * channels);
            assert_eq!(packet_frames(packet), Some(frames));
        }
        Err(Error::Invalid(_)) => {
            assert_eq!(out.len(), 1);
            seen.errors += 1;
        }
        Err(e) => panic!("{e}"),
    }
    seen.hear(out);
}

#[test]
fn damaged_packets() {
    let mut dice = Dice(0x9e3779b97f4a7c15);
    let mut out = Vec::new();
    for name in NAMES {
        let stream = Stream::read(name);
        let channels = stream.head.channels;
        let mut decoder = stream.decoder();
        let mut seen = Seen::default();
        for round in 0..12 {
            for (i, (_, packet)) in stream.packets.iter().enumerate() {
                let mut packet = packet.clone();
                match dice.below(8) {
                    0..3 => damage(&mut dice, &mut packet),
                    3 => packet = stream.packets[dice.below(stream.packets.len())].1.clone(),
                    4 if round > 3 => {
                        out.clear();
                        let frames = dice.below(3000);
                        assert_eq!(decoder.conceal(frames, &mut out), frames);
                        assert_eq!(out.len(), frames * channels);
                        seen.hear(&out);
                        continue;
                    }
                    5 if i % 16 == 0 => decoder.reset(),
                    _ => {}
                }
                give(&mut decoder, channels, &packet, &mut out, &mut seen);
            }
        }
        println!("{name:16} {seen:?}");
    }
}

/// Packets of noise, with every first byte.
#[test]
fn noise() {
    let mut dice = Dice(77);
    let mut out = Vec::new();
    for channels in [1, 2] {
        let mut head = b"OpusHead\x01\x02\0\0\0\0\0\0\0\0\0".to_vec();
        head[9] = channels as u8;
        let mut decoder = Decoder::new(&Head::parse(&head).unwrap()).unwrap();
        let mut seen = Seen::default();
        for i in 0..5000 {
            let len = 1 + dice.below(if i % 9 == 0 { 1500 } else { 150 });
            let mut packet: Vec<u8> = (0..len).map(|_| dice.next() as u8).collect();
            // Of one kind for a while, as in a real stream.
            packet[0] = ((i / 13) * 8 | dice.below(8)) as u8;
            give(&mut decoder, channels, &packet, &mut out, &mut seen);
        }
        println!("{channels} channels: {seen:?}");
    }
}
