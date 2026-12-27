//! Going to a place in the stream has to sound the same as playing up to it.

mod common;

use common::writer::{Chance, Shape, seal};
use common::{Stream, sample};
use sonkore_ac3::Decoder;

const FILES: [&str; 4] = ["pair.ac3", "pair.eac3", "five.ac3", "five.eac3"];

fn play(decoder: &mut Decoder, packets: &[Vec<u8>]) -> Vec<f64> {
    let mut sound = Vec::new();
    for packet in packets {
        decoder.decode(packet, &mut sound).unwrap();
    }
    sound
}

fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

/// Each packet, started `earlier` packets before, against all of it at once.
fn is_the_same(stream: &Stream, earlier: usize) -> bool {
    let mut decoder = stream.decoder().unwrap();
    let count = decoder.info().frame * decoder.info().channels;
    let whole = play(&mut decoder, &stream.packets);
    (earlier..stream.packets.len()).all(|k| {
        decoder.reset();
        let again = play(&mut decoder, &stream.packets[k - earlier..=k]);
        same(&again[earlier * count..], &whole[k * count..][..count])
    })
}

/// To the last bit, and the noise too: it starts again in each syncframe.
#[test]
fn it_takes_one_packet_before() {
    for name in FILES {
        assert!(is_the_same(&sample(name), 1), "{name}");
        assert!(!is_the_same(&sample(name), 0), "{name}");
    }
    for seed in 0..60 {
        let (shape, packets) = Shape::stream(seed, false);
        assert!(shape.transients || is_the_same(&Stream { packets }, 1), "{seed}: {shape:?}");
    }
}

/// What is played again before a transient can have been told of in the packet
/// before, or some more if they are short, and it comes from up to three
/// blocks earlier. Ten blocks are enough: two packets of the usual ones.
#[test]
fn with_transients_it_takes_two() {
    let mut chance = Chance::new(77);
    for (blocks, earlier) in [(1, 10), (2, 5), (3, 4), (6, 2)] {
        for _ in 0..12 {
            let shape = Shape { transients: true, blocks, ..Shape::enhanced(2, false) };
            let packets = (0..14).map(|_| shape.write(&mut chance)).collect();
            assert!(is_the_same(&Stream { packets }, earlier), "{blocks}");
        }
    }
}

/// Nothing survives a reset: the first packets sound the same again, to the
/// last bit.
#[test]
fn a_reset_leaves_it_as_new() {
    let written = (0..60).map(|seed| Stream { packets: Shape::stream(seed, false).1 });
    for (i, stream) in FILES.map(sample).into_iter().chain(written).enumerate() {
        let mut decoder = stream.decoder().unwrap();
        let packets = &stream.packets;
        let first = play(&mut decoder, packets);
        let count = first.len() / packets.len();
        for stop in [1, 2, packets.len()] {
            decoder.reset();
            assert!(same(&play(&mut decoder, &packets[..stop]), &first[..stop * count]), "{i}, {stop} packets");
        }
        // From the middle, and with an error.
        play(&mut decoder, &packets[3..5]);
        assert!(decoder.decode(&packets[5][..packets[5].len() / 2], &mut Vec::new()).is_err());
        decoder.reset();
        assert!(same(&play(&mut decoder, packets), &first), "{i}, after an error");
    }
}

/// Whatever a syncframe says, right or wrong, it doesn't use anything of the
/// ones before but the end of their sound.
#[test]
fn a_syncframe_stands_alone() {
    let mut chance = Chance::new(5);
    let mut fine = 0;
    for seed in 0..400 {
        let (shape, packets) = Shape::stream(seed, false);
        if shape.transients {
            continue;
        }
        let mut wrong = packets[1].clone();
        for _ in 0..chance.below(4) {
            let at = 6 + chance.below(wrong.len() as u32 - 8) as usize;
            wrong[at] ^= 1 << chance.below(8);
        }
        seal(&mut wrong, shape.enhanced);
        let stream = Stream { packets };
        let mut decoder = stream.decoder().unwrap();
        let (mut alone, mut after) = (Vec::new(), Vec::new());
        if decoder.decode(&wrong, &mut alone).is_err() {
            continue;
        }
        alone.clear();
        decoder.decode(&wrong, &mut alone).unwrap();
        play(&mut decoder, &stream.packets[2..]);
        decoder.decode(&wrong, &mut after).unwrap();
        after.clear();
        decoder.decode(&wrong, &mut after).unwrap();
        assert!(same(&alone, &after), "{seed}: {shape:?}");
        fine += 1;
    }
    assert!(fine > 100, "{fine}");
}
