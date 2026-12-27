//! The files of `tests/data`, that `examples/data.rs` makes.

mod common;

use common::compare::Difference;
use common::frames::{decode, split};
use common::signal::signal;
use common::writer::{Dice, Kind, Layer3};
use sonkore_mp3::{Decoder, Error, Header, Tag};

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Its frames, without the tag, and the tag.
fn frames(file: &[u8]) -> (Vec<&[u8]>, Option<Tag>) {
    let mut frames = split(file);
    let tag = Tag::parse(frames[0]);
    if tag.is_some() {
        frames.remove(0);
    }
    (frames, tag)
}

#[test]
fn like_ffmpeg() {
    let mut count = 0;
    for entry in std::fs::read_dir(format!("{}/tests/data", env!("CARGO_MANIFEST_DIR"))).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let Some(stem) = name.strip_suffix(".mp3") else { continue };
        let file = data(&name);
        let (found, errors) = decode(&frames(&file).0);
        let few: Vec<f64> = found.into_iter().step_by(common::STEP).collect();
        let expected: Vec<f64> =
            data(&format!("{stem}.ref")).as_chunks::<4>().0.iter().map(|&b| f32::from_le_bytes(b).into()).collect();
        assert_eq!((few.len(), &errors[..]), (expected.len(), &[][..]), "{name}");
        let d = Difference::new(&few, &expected);
        assert!(d.db() < -125.0 && d.peak < 1e-5 && d.level > 5e-5, "{name}: {} dB, {d:?}", d.db());
        count += 1;
    }
    assert_eq!(count, 13);
}

/// At 320 kbit/s: near the sound that was encoded, in time and in level, and
/// with its exact length.
#[test]
fn like_the_original() {
    let file = data("high-44100.mp3");
    let (frames, tag) = frames(&file);
    let tag = tag.unwrap();
    assert_eq!(tag.frames, Some(frames.len() as u64));
    let original = signal(44100, 2, 17640);
    let (found, _) = decode(&frames);
    let delay = (tag.delay.unwrap() + Decoder::DELAY) as usize;
    let padding = (tag.padding.unwrap() - Decoder::DELAY) as usize;
    let found = &found[2 * delay..found.len() - 2 * padding];
    assert_eq!(found.len(), original.len());
    let noise = |shift: usize| Difference::new(&found[2 * shift..], &original).db();
    let level = Difference::new(found, &original).level;
    let ratio = 20.0 * level.log10() - noise(0);
    assert!(ratio > 25.0, "{ratio} dB");
    assert!(noise(0) < noise(1) - 3.0, "it is a sample late");
}

/// Going on from the middle: what lacks the bits of earlier frames says so,
/// and what comes later is the same to the last bit.
#[test]
fn from_the_middle() {
    for (name, granules) in [("joint-44100.mp3", 2), ("joint-22050.mp3", 1), ("short-32000.mp3", 2)] {
        let file = data(name);
        let (frames, _) = frames(&file);
        let (whole, _) = decode(&frames);
        let mut decoder = Decoder::new();
        let mut late = 0;
        for start in 1..frames.len() - 6 {
            decoder.reset();
            let mut ready = 0;
            for (i, frame) in frames.iter().enumerate().skip(start) {
                let mut out = Vec::new();
                match decoder.decode(frame, &mut out) {
                    Err(Error::NotYet) => {
                        assert!(out.is_empty() && ready == 0, "{name} {start} {i}");
                        late += 1;
                    }
                    Err(e) => panic!("{name} {start} {i}: {e}"),
                    Ok(_) => {
                        // What was there before ends within the next granule
                        // and the length of the filter bank.
                        ready += granules;
                        if ready > 2 {
                            let from = i * out.len();
                            assert_eq!(out, whole[from..][..out.len()], "{name} {start} {i}");
                        }
                    }
                }
            }
            assert!(ready > 2);
        }
        assert!(late > 0, "{name} has no reservoir");
    }
}

/// Changes one of the gains of a frame of MPEG 1 in stereo without checksum.
fn raise(frame: &mut [u8], by: u8) {
    for granule in 0..4 {
        // After 20 bits of the whole frame and 21 of this granule.
        let at = 8 * 4 + 20 + 59 * granule + 21;
        let word = u32::from_be_bytes(*frame[at / 8..].first_chunk().unwrap());
        let shift = 24 - at % 8;
        let gain = (word >> shift & 255) as u8;
        let word = word & !(255 << shift) | u32::from(gain.wrapping_add(by)) << shift;
        frame[at / 8..][..4].copy_from_slice(&word.to_be_bytes());
    }
}

/// Four times louder, well over full scale: nothing is cut.
#[test]
fn over_full_scale() {
    let file = data("high-44100.mp3");
    let (frames, _) = frames(&file);
    let mut loud: Vec<Vec<u8>> = frames.iter().map(|f| f.to_vec()).collect();
    loud.iter_mut().for_each(|f| raise(f, 8));
    let (soft, _) = decode(&frames);
    let (loud, errors) = decode(&loud.iter().map(|f| &f[..]).collect::<Vec<_>>());
    assert!(errors.is_empty());
    let peak = loud.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
    assert!(peak > 1.3, "{peak}");
    assert!(soft.iter().zip(&loud).all(|(a, b)| (4.0 * a - b).abs() < 1e-12));
}

/// A wrong checksum is only believed where there were right ones.
#[test]
fn checksums() {
    let mut writer = Layer3 { crc: true, ..Layer3::new(0, 0, Kind::Plain) };
    let mut dice = Dice(3);
    let frames: Vec<Vec<u8>> = (0..12).map(|_| writer.frame(&mut dice)).collect();
    let mut out = Vec::new();
    let mut decoder = Decoder::new();
    for (i, frame) in frames.iter().enumerate() {
        let mut frame = frame.clone();
        if i == 6 {
            frame[20] ^= 16;
            assert!(matches!(decoder.decode(&frame, &mut out), Err(Error::Invalid(_))));
        } else {
            assert_eq!(decoder.decode(&frame, &mut out), Ok(1152), "{i}");
        }
    }
    // An encoder that always gets it wrong.
    let mut decoder = Decoder::new();
    for (i, frame) in frames.iter().enumerate() {
        let mut frame = frame.clone();
        frame[4] ^= 0x5A;
        assert_eq!(decoder.decode(&frame, &mut out), Ok(1152), "{i}");
    }
}

/// Lengths of the frames, by hand: 144 · bits / rate and the like.
#[test]
fn headers() {
    let parse = |bytes: [u8; 4]| Header::parse(&bytes).unwrap();
    let h = parse([0xFF, 0xFB, 0x90, 0x64]);
    assert_eq!(
        (h.layer, h.rate, h.channels, h.bitrate, h.len, h.frames),
        (3, 44100, 2, Some(128_000), Some(417), 1152)
    );
    let h = parse([0xFF, 0xFB, 0x92, 0xC4]);
    assert_eq!((h.channels, h.len, h.padding), (1, Some(418), 1));
    let h = parse([0xFF, 0xF3, 0x84, 0xC4]);
    assert_eq!((h.rate, h.bitrate, h.len, h.frames), (24000, Some(64_000), Some(192), 576));
    let h = parse([0xFF, 0xE3, 0x18, 0xC4]);
    assert_eq!((h.rate, h.bitrate, h.len, h.frames), (8000, Some(8_000), Some(72), 576));
    let h = parse([0xFF, 0xFF, 0xC2, 0x04]);
    assert_eq!((h.layer, h.bitrate, h.len, h.padding, h.frames), (1, Some(384_000), Some(420), 4, 384));
    let h = parse([0xFF, 0xFD, 0x04, 0x04]);
    assert_eq!((h.layer, h.rate, h.bitrate, h.len), (2, 48000, None, None));
    for bad in [[0xFF, 0xEB, 0x90, 0], [0xFF, 0xF9, 0x90, 0], [0xFF, 0xFB, 0xF0, 0], [0xFF, 0xFB, 0x9C, 0], [0xFE; 4]] {
        assert_eq!(Header::parse(&bad), None, "{bad:x?}");
    }
    assert_eq!(Header::parse(&[0xFF, 0xFB, 0x90]), None);
}
