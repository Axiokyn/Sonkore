//! Going to a place in the stream has to sound the same as playing up to it.

mod common;

use common::{Stream, difference, made};
use sonkore_dts::Decoder;

/// What each packet gives; the lossless ones too in ±1. Nothing if it fails,
/// which only happens where a lossless frame started before.
fn play(decoder: &mut Decoder, packets: &[&[u8]]) -> Vec<Vec<f64>> {
    let lossless = decoder.info().lossless;
    let full = f64::from(1u32 << (decoder.info().bits.max(1) - 1));
    let sound = packets.iter().map(|packet| {
        let (mut real, mut exact) = (Vec::new(), Vec::new());
        if lossless {
            let _ = decoder.decode_exact(packet, &mut exact);
            real.extend(exact.into_iter().map(|x| f64::from(x) / full));
        } else {
            decoder.decode(packet, &mut real).unwrap();
        }
        real
    });
    sound.collect()
}

/// The loudest difference from playing from the start, by packets after
/// starting at `from`.
fn after(stream: &Stream, from: usize) -> Vec<f64> {
    let packets = stream.packets();
    let mut decoder = stream.decoder().unwrap();
    let whole = play(&mut decoder, &packets);
    decoder.reset();
    let again = play(&mut decoder, &packets[from..]);
    let far = |(a, b): (&Vec<f64>, &Vec<f64>)| if a.len() == b.len() { difference(a, b).1 } else { f64::INFINITY };
    again.iter().zip(&whole[from..]).map(far).collect()
}

/// The prediction of the core goes on from one packet to the next. In this
/// file it always does, and its marks fade.
#[test]
fn prediction_fades() {
    let stream = Stream::new(include_bytes!("data/surround.dts").to_vec());
    for from in 1..5 {
        let far = after(&stream, from);
        assert!(far[..4].iter().any(|&d| d > -60.0) && far[12..].iter().all(|&d| d < -150.0), "{far:?}");
    }
    // This one has none.
    for from in 1..5 {
        let far = after(&Stream::new(include_bytes!("data/stereo.dts").to_vec()), from);
        assert!(far[1..].iter().all(|&d| d < -200.0), "{far:?}");
    }
}

/// These streams stop predicting every seven packets. What comes after is the
/// same, and to the last bit if it is lossless.
#[test]
fn every_kind_comes_back() {
    let masters = made::masters(1).into_iter().map(|m| (m.name, m.data));
    for (name, data) in made::cores(1).into_iter().chain(masters) {
        let far = after(&Stream::new(data), 3);
        let sound = if name.starts_with("master") { -400.0 } else { -200.0 };
        // The noise of 96/24 is other noise.
        let sound = if name.contains("x96") && !name.starts_with("master") { -20.0 } else { sound };
        assert!(far[5..].iter().all(|&d| d <= sound), "{name}: {far:.0?}");
    }
}

/// Express: as loud as it was.
#[test]
fn express_goes_on() {
    for (name, data) in made::expresses(1) {
        let stream = Stream::new(data);
        let packets = stream.packets();
        let mut decoder = stream.decoder().unwrap();
        let whole = play(&mut decoder, &packets);
        decoder.reset();
        let again = play(&mut decoder, &packets[3..]);
        let size = |sound: &[Vec<f64>]| sound.iter().flatten().map(|x| x * x).sum::<f64>().sqrt();
        let (a, b) = (size(&again[3..]), size(&whole[6..]));
        assert!((0.8..1.25).contains(&(a / b)), "{name}: {a} and {b}");
    }
}

/// Nothing survives a reset: the first packets sound the same again, to the
/// last bit, also after an error.
#[test]
fn a_reset_leaves_it_as_new() {
    let masters = made::masters(2).into_iter().map(|m| (m.name, m.data));
    for (name, data) in made::cores(2).into_iter().chain(made::expresses(2)).chain(masters) {
        let stream = Stream::new(data);
        let packets = stream.packets();
        let mut decoder = stream.decoder().unwrap();
        let first = play(&mut decoder, &packets);
        for stop in [1, 2, 5, packets.len()] {
            decoder.reset();
            assert!(play(&mut decoder, &packets[..stop]) == first[..stop], "{name}, {stop} packets");
        }
        decoder.reset();
        play(&mut decoder, &packets[2..5]);
        let cut = &packets[5][..packets[5].len().min(90)];
        assert!(decoder.decode(cut, &mut Vec::new()).is_err() && decoder.decode_exact(cut, &mut Vec::new()).is_err());
        decoder.reset();
        assert!(play(&mut decoder, &packets) == first, "{name}, after an error");
    }
}
