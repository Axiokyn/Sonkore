//! What libopus encoded, against what it decodes and against the original.

mod common;

use std::f64::consts::TAU;

use common::{NAMES, STEP, Stream, data, db, level, peak};
use sonkore_opus::{Decoder, Error, Head, packet_frames};

/// The channel of libopus for each one here, where they are not the same.
fn wav_order(name: &str) -> &'static [usize] {
    match name {
        "surround-5.1" => &[0, 2, 1, 5, 3, 4],
        "surround-7.1" => &[0, 2, 1, 7, 5, 6, 3, 4],
        _ => &[0, 1, 2],
    }
}

#[test]
fn like_libopus() {
    for name in NAMES {
        let stream = Stream::read(name);
        let channels = stream.head.channels;
        let mut decoder = stream.decoder();
        let mut out = Vec::new();
        // Where nothing had to be made up: that is up to each decoder.
        let mut sure = Vec::new();
        for (range, packet) in &stream.packets {
            let frames = decoder.decode(packet, &mut out).unwrap();
            assert_eq!(Some(frames), packet_frames(packet), "{name}");
            if packet.len() > 1 {
                assert_eq!(decoder.final_range(), *range, "{name}");
            }
            sure.resize(out.len(), packet.len() > 1);
        }
        let order = wav_order(name);
        let expected = data(&format!("{name}.ref"));
        let expected = expected.as_chunks::<4>().0;
        assert_eq!(expected.len(), out.len().div_ceil(STEP), "{name}");
        let pairs = (expected.iter().zip((0..).step_by(STEP))).filter(|&(_, at)| sure[at]).map(|(&expected, at)| {
            let c = order.iter().position(|&from| from == at % channels).unwrap();
            (f64::from(f32::from_le_bytes(expected)), out[at / channels * channels + c])
        });
        let wrong = db(level(pairs.clone().map(|(x, y)| x - y)));
        let all = db(level(pairs.map(|(x, _)| x)));
        println!("{name:16} {wrong:7.1} dB, for a sound of {all:6.1} dB");
        // There the speech model gives 16 bits, and the transform has the sines
        // of its gains in 16.
        let most = match name {
            // And where models meet, both decoders have to make some up.
            "splices" => -85.0,
            _ if name.starts_with("celt") => -104.0,
            _ => -93.0,
        };
        assert!(all > -30.0 && wrong < most, "{name}");
    }
}

/// Each channel has a tone of its own, which must be at its place, on time and
/// with its size: another one, or this one late, would be no better than 0 dB.
#[test]
fn channels_at_their_place() {
    let tones: [(&str, &[f64]); 3] = [
        ("surround-5.1", &[400.0, 500.0, 600.0, 60.0, 900.0, 1000.0]),
        ("surround-7.1", &[400.0, 500.0, 600.0, 60.0, 700.0, 800.0, 900.0, 1000.0]),
        ("discrete", &[400.0, 500.0, 600.0]),
    ];
    for (name, tones) in tones {
        let stream = Stream::read(name);
        let out = stream.decode();
        assert_eq!(stream.head.channels, tones.len());
        for (c, tone) in tones.iter().enumerate() {
            let wrong =
                out.chunks_exact(tones.len()).skip(stream.head.pre_skip).enumerate().skip(4800).map(|(i, x)| {
                    let original = 0.2 * (TAU * tone * i as f64 / 48000.0).sin();
                    x[c] - original
                });
            let wrong = db(level(wrong) / 0.2 * 2f64.sqrt());
            println!("{name} {c}: {wrong:.1} dB");
            assert!(wrong < -8.0, "{name} {c}");
        }
    }
}

#[test]
fn above_full_scale() {
    let stream = Stream::read("celt-loud");
    let out = stream.decode();
    assert!(peak(&out) > 1.5, "{}", peak(&out));
}

#[test]
fn reset_forgets_everything() {
    for name in NAMES {
        let stream = Stream::read(name);
        let mut decoder = stream.decoder();
        let mut first = Vec::new();
        for (_, packet) in &stream.packets {
            decoder.decode(packet, &mut first).unwrap();
        }
        decoder.reset();
        let mut second = Vec::new();
        for (_, packet) in &stream.packets {
            decoder.decode(packet, &mut second).unwrap();
        }
        assert!(first == second, "{name}");
    }
}

/// The same stream for one channel or two. Where the encoder has one shape for
/// both channels, one of them in reverse, a mono output does not lose it.
#[test]
fn to_other_channels() {
    let mix = |out: &[f64]| out.as_chunks().0.iter().map(|[l, r]| 0.5 * (l + r)).collect::<Vec<f64>>();
    for (name, most) in [("celt-stereo", -20.0), ("silk-16k-stereo", -30.0), ("hybrid-stereo", -30.0)] {
        let mut stream = Stream::read(name);
        let stereo = mix(&stream.decode());
        stream.head = head(1, 0, 0, &[]);
        let mono = stream.decode();
        assert_eq!(mono.len(), stereo.len());
        let wrong = db(level(mono.iter().zip(&stereo).map(|(x, y)| x - y)) / level(stereo));
        println!("{name}: {wrong:.1} dB");
        assert!(wrong < most, "{name}: {wrong}");
    }
    for name in ["celt-10ms-mono", "silk-8k-mono", "silk-12k-60ms", "hybrid-10ms"] {
        let mut stream = Stream::read(name);
        let mono = stream.decode();
        stream.head = head(2, 0, 0, &[]);
        let stereo = stream.decode();
        assert!(stereo.as_chunks().0.iter().zip(&mono).all(|([l, r], x)| l == x && r == x), "{name}");
    }
}

fn bytes(channels: u8, gain: i16, family: u8, table: &[u8]) -> Vec<u8> {
    let gain = gain.to_le_bytes();
    let mut head = b"OpusHead\x01".to_vec();
    head.extend([channels, 0x38, 1, 0x44, 0xac, 0, 0, gain[0], gain[1], family]);
    head.extend(table);
    head
}

fn head(channels: u8, gain: i16, family: u8, table: &[u8]) -> Head {
    Head::parse(&bytes(channels, gain, family, table)).unwrap()
}

#[test]
fn heads() {
    let plain = head(2, -1536, 0, &[]);
    assert_eq!((plain.channels, plain.pre_skip, plain.input_rate, plain.gain_db), (2, 312, 44100, -6.0));

    let bad = |bytes: &[u8]| assert!(matches!(Head::parse(bytes), Err(Error::Invalid(_))), "{bytes:?}");
    let whole = bytes(2, 0, 0, &[]);
    (0..whole.len()).for_each(|len| bad(&whole[..len]));
    bad(&bytes(0, 0, 0, &[]));
    bad(&bytes(3, 0, 0, &[]));
    bad(&bytes(9, 0, 1, &[9, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
    bad(&bytes(2, 0, 1, &[1, 1, 0]));
    bad(&bytes(2, 0, 1, &[0, 0, 0, 1]));
    bad(&bytes(2, 0, 1, &[1, 2, 0, 1]));
    bad(&bytes(2, 0, 1, &[1, 1, 0, 2]));
    bad(&bytes(2, 0, 255, &[200, 100, 0, 1]));
    let unsupported = |bytes: &[u8]| assert!(matches!(Head::parse(bytes), Err(Error::Unsupported(_))));
    unsupported(&bytes(4, 0, 2, &[4, 0, 0, 1, 2, 3]));
    unsupported(&bytes(4, 0, 3, &[2, 2]));
    let mut newer = whole.clone();
    newer[8] = 16;
    unsupported(&newer);
    // A smaller step in the version is no obstacle.
    newer[8] = 15;
    assert_eq!(Head::parse(&newer).unwrap(), Head::parse(&whole).unwrap());
}

/// The gain of the header, a channel twice, and one that is silence.
#[test]
fn gain_and_mapping() {
    let mut stream = Stream::read("celt-stereo");
    let plain = stream.decode();
    stream.head = head(4, 1541, 255, &[1, 1, 1, 255, 0, 1]);
    let gain = 10f64.powf(1541.0 / 256.0 / 20.0);
    let out = stream.decode();
    let same = |x: f64, y: f64| (x - y).abs() <= 1e-15;
    for ([a, b, c, d], [l, r]) in out.as_chunks().0.iter().zip(plain.as_chunks().0) {
        assert!(same(*a, gain * r) && *b == 0.0 && same(*c, gain * l) && a == d);
    }
}

#[test]
fn lengths_of_packets() {
    // The first byte alone, for one frame of each configuration.
    let lengths: Vec<usize> = (0..32).map(|config| packet_frames(&[config << 3]).unwrap()).collect();
    let speech = [480, 960, 1920, 2880];
    let hybrid = [480, 960];
    let transform = [120, 240, 480, 960];
    assert_eq!(lengths, [speech.repeat(3), hybrid.repeat(2), transform.repeat(4)].concat());
    assert_eq!(packet_frames(&[31 << 3 | 1]), Some(1920));
    assert_eq!(packet_frames(&[31 << 3 | 2]), Some(1920));
    assert_eq!(packet_frames(&[31 << 3 | 3, 6]), Some(5760));
    assert_eq!(packet_frames(&[28 << 3 | 3, 48 | 0xc0]), Some(5760));
    // Of no length, of more than 120 ms, or cut short.
    for wrong in [&[31 << 3 | 3, 0][..], &[31 << 3 | 3, 7], &[28 << 3 | 3, 49], &[3], &[]] {
        assert_eq!(packet_frames(wrong), None);
    }
}

#[test]
fn an_error_appends_nothing() {
    let mut decoder = Decoder::new(&head(2, 0, 0, &[])).unwrap();
    let mut out = vec![0.5; 7];
    // Empty, two frames that are not equal, and a length that is not there.
    for wrong in [&[][..], &[31 << 3 | 1, 1, 2, 3], &[31 << 3 | 2, 200, 1, 2]] {
        assert!(matches!(decoder.decode(wrong, &mut out), Err(Error::Invalid(_))));
        assert_eq!(out, [0.5; 7]);
    }
}
