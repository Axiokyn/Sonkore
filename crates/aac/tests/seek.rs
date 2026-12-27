//! Going to a place in the stream has to sound the same as playing up to it.

mod common;

use common::difference;
use sonkore_aac::Decoder;

const ALL: [&str; 9] =
    ["noise.aac", "pair.aac", "one.aac", "main.aac", "ltp.aac", "sbr.aac", "ps.aac", "phases.aac", "surround.aac"];

fn play(decoder: &mut Decoder, packets: &[Vec<u8>]) -> Vec<f64> {
    let mut sound = Vec::new();
    for packet in packets {
        decoder.decode(packet, &mut sound).unwrap();
    }
    sound
}

/// The bands of noise are filled with chance, that must be the same chance.
#[test]
fn plain_aac_is_the_same_after_a_few_packets() {
    const EARLIER: usize = 8;
    for name in ["noise.aac", "pair.aac"] {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        let count = decoder.info().frame * decoder.info().channels;
        let whole = play(&mut decoder, &stream.packets);
        for k in (EARLIER..stream.packets.len() - 3).step_by(7) {
            decoder.reset();
            let again = play(&mut decoder, &stream.packets[k - EARLIER..k + 3]);
            let (_, most) = difference(&again[EARLIER * count..], &whole[k * count..]);
            assert!(most < 1e-9, "{name}: {most:e} from packet {k} on");
        }
    }
}

/// SBR counts its noise from the start in steps of a frame, that repeat every
/// 16. It has to wait for a packet that does not lean on the one before, that
/// these files have every 12, and what it filters goes from one frame to the
/// next, each time by a quarter or less.
#[test]
fn sbr_and_parametric_stereo_come_near_and_then_are_the_same() {
    for name in ["sbr.aac", "ps.aac", "phases.aac"] {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        let count = decoder.info().frame * decoder.info().channels;
        let whole = play(&mut decoder, &stream.packets);
        decoder.reset();
        for (from, to, near) in [(16, 24, f64::INFINITY), (24, 32, 1e-5), (32, stream.packets.len(), 1e-9)] {
            let again = play(&mut decoder, &stream.packets[from..to]);
            let (_, most) = difference(&again, &whole[from * count..]);
            assert!(most < near && decoder.settled(), "{name}: {most:e} from packet {from} on");
        }
    }
}

/// Nothing survives a reset: the first packets sound the same again, to the
/// last bit.
#[test]
fn a_reset_leaves_it_as_new() {
    for name in ALL {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        let first = play(&mut decoder, &stream.packets);
        for stop in [1, 2, 5, 13, stream.packets.len()] {
            decoder.reset();
            let again = play(&mut decoder, &stream.packets[..stop.min(stream.packets.len())]);
            let same = again.iter().zip(&first).all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(same, "{name}, {stop} packets");
        }
        // From the middle, and with an error.
        play(&mut decoder, &stream.packets[7..9]);
        let packet = &stream.packets[9];
        assert!(decoder.decode(&packet[..packet.len() / 2], &mut Vec::new()).is_err());
        decoder.reset();
        let again = play(&mut decoder, &stream.packets);
        assert!(again.iter().zip(&first).all(|(a, b)| a.to_bits() == b.to_bits()), "{name}, after an error");
    }
}
