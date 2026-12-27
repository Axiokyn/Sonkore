//! The sound of small files against FFmpeg's, and against what they were made
//! of. `data/make.sh` makes them.

mod common;

use std::f64::consts::TAU;

use common::{db, difference, sample, shift};
use sonkore_wma::{Decoder, Error, Info};

/// The sound of a file with the noise that FFmpeg makes up.
fn whole(name: &str) -> (Info, Vec<f64>) {
    let stream = sample(name);
    let (sound, failed) = stream.decode().unwrap();
    assert_eq!(failed, 0, "{name}");
    (stream.decoder().unwrap().info().clone(), sound)
}

/// How far a file is from what FFmpeg made of it, of which there is one of
/// every so many samples.
fn far(name: &str, every: usize) -> f64 {
    let (info, sound) = whole(name);
    let data = std::fs::read(common::folder().join(name).with_extension("f32")).unwrap();
    let mut theirs: Vec<(usize, f64)> =
        data.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).enumerate().collect();
    theirs.iter_mut().for_each(|(at, _)| *at *= every);
    if info.kind == "WMA" {
        // It gives one frame before the first one, half a sound, and does not
        // decode the last one.
        let frame = info.frame * info.channels;
        theirs.retain_mut(|(at, _)| {
            let after = at.checked_sub(frame).filter(|at| at + 2 * frame <= sound.len());
            *at = after.unwrap_or(0);
            after.is_some()
        });
    }
    if info.mask == 0x13F {
        // It has the back one after the pair: as the speakers are counted, but
        // not as the 6.1 of WAV files is.
        theirs.iter_mut().for_each(|(at, _)| *at = *at / 7 * 7 + [0, 1, 2, 3, 5, 6, 4][*at % 7]);
    }
    assert!(theirs.len() > 20, "{name}: {}", theirs.len());
    let (ours, theirs): (Vec<f64>, Vec<f64>) = theirs.iter().map(|&(at, x)| (sound[at], x)).unzip();
    assert!(common::effective(&ours) > 1e-3, "{name}");
    db(difference(&ours, &theirs).0)
}

#[test]
fn standard_is_as_the_reference() {
    // Where the spectrum is an LSP, FFmpeg takes a power out of a table.
    for (i, most) in [-140.0, -110.0, -140.0, -140.0, -110.0, -140.0, -140.0, -110.0].into_iter().enumerate() {
        let far = far(&format!("standard-{i}.wma"), 331);
        assert!(far < most, "{i}: {far:.1} dB");
    }
}

#[test]
fn pro_is_as_the_reference() {
    for (name, channels, mask) in [
        ("pro-1.wma", 1, 4),
        ("pro-2.wma", 2, 3),
        ("pro-long.wma", 2, 3),
        ("pro-3.wma", 3, 7),
        ("pro-5.1.wma", 6, 0x3F),
        ("pro-6.1.wma", 7, 0x13F),
        ("pro-7.1.wma", 8, 0x63F),
    ] {
        let info = whole(name).0;
        assert_eq!((info.kind, info.channels, info.mask), ("WMA Pro", channels, mask), "{name}");
        let far = far(name, 61);
        assert!(far < -140.0, "{name}: {far:.1} dB");
    }
}

#[test]
fn voice_is_as_the_reference() {
    for i in 0..6 {
        let far = far(&format!("voice-{i}.wma"), 61);
        assert!(far < -105.0, "{i}: {far:.1} dB");
    }
}

/// The filter of the end changes the sound, but not much, nor its length.
#[test]
fn the_filter_of_the_voice_is_sane() {
    for i in 0..6 {
        let mut stream = sample(&format!("voice-{i}.wma"));
        let plain = stream.decode().unwrap().0;
        stream.format.extra[18] |= 1;
        let (sound, failed) = stream.decode().unwrap();
        assert_eq!((sound.len(), failed), (plain.len(), 0), "{i}");
        let (before, after) = (common::effective(&plain), common::effective(&sound));
        assert!(sound != plain && (0.3..3.0).contains(&(after / before)), "{i}: {before} and {after}");
        assert_eq!(shift(&sound, &plain, 1), 0, "{i}");
    }
}

#[test]
fn lossless_is_exact() {
    let list = std::fs::read_to_string(common::folder().join("lossless.txt")).unwrap();
    let mut files = 0;
    for line in list.lines() {
        let [name, frames, number] = line.split(' ').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let stream = sample(name);
        let mut decoder = stream.decoder().unwrap();
        let info = decoder.info().clone();
        assert!(info.lossless && info.kind == "WMA Lossless");
        let mut exact = Vec::new();
        let mut count = 0;
        for packet in &stream.packets {
            count += decoder.decode_exact(packet, &mut exact).unwrap();
        }
        count += decoder.finish_exact(&mut exact);
        assert_eq!((count, exact.len()), (frames.parse().unwrap(), count * info.channels), "{name}");
        // FFmpeg gives them at the top of 32 bits.
        let ours = exact.iter().fold(0xCBF2_9CE4_8422_2325u64, |number, &sample| {
            (number ^ u64::from((sample << (32 - info.bits)) as u32)).wrapping_mul(0x100_0000_01B3)
        });
        assert_eq!(format!("{ours:016x}"), number, "{name}");

        let scale = f64::from(1u32 << (info.bits - 1));
        let sound = whole(name).1;
        assert!(sound.iter().map(|x| x * scale).eq(exact.iter().map(|&x| f64::from(x))), "{name}");
        files += 1;
    }
    assert_eq!(files, 5);
}

/// What `data/make.sh` made the two files of FFmpeg's encoders from.
fn original(rate: f64, frames: usize) -> Vec<f64> {
    let one = |i: usize| {
        let t = i as f64 / rate;
        let click = if t % 0.31 < 0.002 { 0.5 } else { 0.0 };
        [
            0.25 * (TAU * (200.0 + 400.0 * t) * t).sin() + click,
            0.2 * (TAU * 997.0 * t).sin() + 0.2 * (TAU * (3000.0 - 500.0 * t) * t).sin(),
        ]
    };
    (0..frames).flat_map(one).collect()
}

/// The first sample out of a file of FFmpeg is the first one that went in, and
/// with `finish` none is missing at the end.
#[test]
fn nothing_is_late_nor_missing() {
    for (name, rate) in [("made-1.wma", 44100), ("made-2.wma", 48000)] {
        let far = far(name, 331);
        assert!(far < -140.0, "{name}: {far:.1} dB");
        let (info, sound) = whole(name);
        assert_eq!((info.kind, info.rate, info.channels, info.frame, info.delay), ("WMA", rate, 2, 2048, 0), "{name}");
        let original = original(f64::from(rate), rate as usize * 11 / 10);
        assert!(sound.len() >= original.len(), "{name}: {} of {}", sound.len(), original.len());
        assert_eq!(shift(&sound, &original, 2), 0, "{name}");
        // The encoder ends without the frame that the last one has to be added
        // to: it fades out, with an echo of itself.
        let sure = sound.len() - info.frame * info.channels;
        for (part, theirs) in original[..sure].chunks(8192).enumerate() {
            let far = db(difference(&sound[8192 * part..], theirs).0);
            assert!(far < -33.0, "{name}, part {part}: {far:.1} dB");
        }
        // As long as the header says, but for the milliseconds.
        let ms = sample(name).duration.unwrap();
        assert!(ms.abs_diff(1100) < 60, "{name}: {ms}");
    }
}

#[test]
fn says_what_it_does_not_do() {
    let mut format = sample("lossless-16.wma").format;
    assert!(Decoder::new(&format).is_ok());
    format.tag = 0x55;
    assert!(matches!(Decoder::new(&format), Err(Error::Unsupported(_))));
    let voice = sample("voice-0.wma");
    let mut decoder = voice.decoder().unwrap();
    assert!(matches!(decoder.decode_exact(&voice.packets[0], &mut Vec::new()), Err(Error::Unsupported(_))));
    for name in ["standard-0.wma", "pro-2.wma", "lossless-16.wma"] {
        let stream = sample(name);
        let mut decoder = stream.decoder().unwrap();
        for packet in [&[][..], &stream.packets[0][1..]] {
            assert!(matches!(decoder.decode(packet, &mut Vec::new()), Err(Error::Invalid(_))), "{name}");
        }
        assert!(!decoder.left_out(), "{name}");
    }
}

/// What WMA 10 adds to WMA Pro is skipped, and it says so. The streams made by
/// chance have some of it, or what looks like it.
#[test]
fn says_that_something_is_left_out() {
    let left_out = ["pro-2.wma", "pro-5.1.wma", "pro-7.1.wma", "pro-1.wma"].map(|name| {
        let stream = sample(name);
        let mut decoder = stream.decoder().unwrap();
        stream.packets.iter().for_each(|packet| _ = decoder.decode(packet, &mut Vec::new()).unwrap());
        decoder.left_out()
    });
    assert!(left_out.contains(&true), "{left_out:?}");
}
