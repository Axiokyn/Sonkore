//! The files of `tests/data`, that `examples/data.rs` makes.

mod common;

use common::compare::{Difference, decibels};
use common::ogg::{self, Stream};
use common::signal::signal;
use common::writer::{self, Bits, For};
use sonkore_vorbis::{Decoder, Error, Info};

const FILES: [&str; 8] =
    ["high-44100", "low-44100", "loud-32000", "mono-8000", "mono-96000", "six-48000", "eight-22050", "ffmpeg-44100"];

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn file(name: &str) -> Stream {
    ogg::read(&data(&format!("{name}.ogg"))).pop().unwrap()
}

fn check(name: &str, stream: &Stream) {
    let (found, errors) = stream.decode();
    let few: Vec<f64> = found.into_iter().step_by(common::STEP).collect();
    let expected: Vec<f64> =
        data(&format!("{name}.ref")).as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b).into()).collect();
    assert_eq!((few.len(), &errors[..]), (expected.len(), &[][..]), "{name}");
    let d = Difference::new(&few, &expected);
    assert!(d.db() < -125.0 && d.peak < 1e-5, "{name}: {} dB, {d:?}", d.db());
}

#[test]
fn like_ffmpeg() {
    FILES.iter().for_each(|name| check(name, &file(name)));
}

/// What no encoder makes.
#[test]
fn like_ffmpeg_random() {
    for seed in common::SEEDS {
        check(&format!("random-{seed}"), &writer::stream(seed, common::PACKETS, For::Ffmpeg));
    }
}

/// What is left of a file without what its positions leave out.
fn sound(name: &str) -> (Info, Vec<f64>) {
    let stream = file(name);
    let info = stream.decoder().unwrap().info().clone();
    let (early, len) = stream.cut();
    let sound = stream.decode().0[early * info.channels..][..len * info.channels].to_vec();
    (info, sound)
}

/// At the best quality: near the sound that was encoded, in time and in
/// level, and with its exact length.
#[test]
fn like_the_original() {
    let (info, found) = sound("high-44100");
    assert_eq!(info, Info { rate: 44100, channels: 2, blocks: [256, 2048] });
    let original = signal(44100, 2, 17640);
    assert_eq!(found.len(), original.len());
    let noise = |shift: usize| Difference::new(&found[2 * shift..], &original).db();
    let ratio = decibels(Difference::new(&found, &original).level) - noise(0);
    assert!(ratio > 25.0, "{ratio} dB");
    assert!(noise(0) < noise(1) - 3.0, "it is a sample late");
}

/// Encoded at five times the level: nothing is cut.
#[test]
fn over_full_scale() {
    let (_, found) = sound("loud-32000");
    let original: Vec<f64> = signal(32000, 1, 12800).iter().map(|x| 5.0 * x).collect();
    let peak = |sound: &[f64]| sound.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
    assert!(
        peak(&original) > 1.7 && (peak(&found) / peak(&original) - 1.0).abs() < 0.1,
        "{} {}",
        peak(&found),
        peak(&original)
    );
}

/// Each channel is where it was in the WAV file that was encoded.
#[test]
fn order_of_channels() {
    for (name, frames) in [("six-48000", 14400), ("eight-22050", 6615)] {
        let (Info { rate, channels, .. }, found) = sound(name);
        let original = signal(rate, channels, frames);
        assert_eq!(found.len(), original.len());
        let pick =
            |sound: &[f64], channel| -> Vec<f64> { sound[channel..].iter().step_by(channels).copied().collect() };
        for channel in 0..channels {
            let own = pick(&found, channel);
            let far = |other: &usize| Difference::new(&own, &pick(&original, *other)).rms;
            let nearest = (0..channels).min_by(|a, b| far(a).total_cmp(&far(b)));
            assert_eq!(nearest, Some(channel), "{name}");
        }
    }
}

/// Going on from any packet: the first gives nothing, and the rest is the
/// same to the last bit. And [`Decoder::block`] tells how much each one gives.
#[test]
fn from_the_middle() {
    for name in FILES {
        let stream = file(name);
        let mut decoder = stream.decoder().unwrap();
        let channels = decoder.info().channels;
        let packets = &stream.packets[3..];
        let decode = |decoder: &mut Decoder, packet: &[u8]| {
            let mut out = Vec::new();
            assert_eq!(decoder.decode(packet, &mut out), Ok(out.len() / channels), "{name}");
            out
        };
        let whole: Vec<Vec<f64>> = packets.iter().map(|packet| decode(&mut decoder, packet)).collect();
        let blocks: Vec<usize> = packets.iter().map(|packet| decoder.block(&packet[..2]).unwrap()).collect();
        assert!(whole[0].is_empty());
        for (pair, sound) in blocks.windows(2).zip(&whole[1..]) {
            assert_eq!(sound.len(), (pair[0] + pair[1]) / 4 * channels);
        }
        for start in (1..packets.len()).step_by(5) {
            decoder.reset();
            assert!(decode(&mut decoder, &packets[start]).is_empty());
            for (packet, sound) in packets[start + 1..].iter().zip(&whole[start + 1..]).take(3) {
                assert!(decode(&mut decoder, packet) == *sound, "{name} {start}");
            }
        }
    }
}

/// A packet may end before all it could say: what is missing is 0.
#[test]
fn short_packets() {
    let stream = file("high-44100");
    let mut decoder = stream.decoder().unwrap();
    let packets = &stream.packets[3..];
    let mut out = Vec::new();
    decoder.decode(&packets[4], &mut out).unwrap();
    decoder.decode(&packets[5], &mut out).unwrap();
    let whole = std::mem::take(&mut out);
    let mut last = 0.0;
    for part in [2, 50, 90, 100] {
        decoder.reset();
        decoder.decode(&packets[4], &mut out).unwrap();
        // So short that there isn't even an envelope, or without some of the
        // residue.
        let len = (packets[5].len() * part / 100).max(2);
        let len = if part == 2 { 2 } else { len };
        decoder.decode(&packets[5][..len], &mut out).unwrap();
        assert_eq!(out.len(), whole.len());
        let near = -Difference::new(&out, &whole).db();
        assert!(near > last, "{part} %: {near} dB");
        last = near;
        out.clear();
    }
    assert!(last > 300.0);
}

#[test]
fn headers() {
    let stream = file("low-44100");
    let [first, comment, setup] = &stream.packets[..3] else { unreachable!() };
    let fails = |first: &[u8], setup: &[u8]| Decoder::new(first, setup).err();
    assert_eq!(fails(first, setup), None);
    assert!(matches!(fails(first, comment), Some(Error::Invalid(_))));
    assert!(matches!(fails(setup, first), Some(Error::Invalid(_))));
    for len in 0..first.len() {
        assert!(matches!(fails(&first[..len], setup), Some(Error::Invalid(_))), "{len}");
    }
    for len in (0..setup.len()).step_by(7) {
        assert!(matches!(fails(first, &setup[..len]), Some(Error::Invalid(_))), "{len}");
    }
    // The version, the channels, the rate, the blocks and the last bit.
    for (at, byte) in [(7, 1), (11, 0), (28, 0x8B), (28, 0xB5), (28, 0xE8), (29, 0)] {
        let mut first = first.clone();
        first[at] = byte;
        assert!(fails(&first, setup).is_some(), "{at}");
    }
    let mut still = first.clone();
    still[12..16].fill(0);
    assert!(fails(&still, setup).is_some());
}

/// A few bytes that say there are codebooks of gigabytes.
#[test]
fn huge_codebooks() {
    let first = &file("low-44100").packets[0];
    let setup = |books: usize, dimensions: usize, size: usize, lookup: usize| {
        let mut bits = Bits::default();
        [5].iter().chain(b"vorbis").for_each(|&byte| bits.put(byte.into(), 8));
        bits.put(books - 1, 8);
        for _ in 0..books {
            bits.put(0x564342, 24);
            bits.put(dimensions, 16);
            bits.put((1 << size) - 1, 24);
            // In order, all as long but the first one.
            bits.put(1, 1);
            bits.put(size - 2, 5);
            bits.put(1, size);
            bits.put((1 << size) - 2, size);
            bits.put(lookup, 4);
            if lookup > 0 {
                // From 0 by 0, with a list of one number of one bit.
                bits.put(0, 32 + 4);
                bits.put(0, 32 + 1);
                bits.put(1, 1);
            }
        }
        bits.put(0, 6 + 16);
        // An envelope of type 0 that uses the first one.
        bits.put(0, 6 + 16);
        for (value, size) in [(8, 8), (44100, 16), (256, 16), (8, 6), (100, 8), (0, 4), (0, 8)] {
            bits.put(value, size);
        }
        bits.put(0, 64);
        bits.bytes
    };
    let start = std::time::Instant::now();
    let fails = |setup: Vec<u8>| Decoder::new(first, &setup).err();
    assert_eq!(fails(setup(1, 65535, 24, 1)), Some(Error::Invalid("a codebook too large")));
    // One that is allowed but many times, and one with many vectors.
    assert!(matches!(fails(setup(256, 1, 19, 0)), Some(Error::Unsupported(_))));
    assert!(matches!(fails(setup(1, 31, 19, 1)), Some(Error::Unsupported(_))));
    assert!(start.elapsed().as_secs() < 5);
}
