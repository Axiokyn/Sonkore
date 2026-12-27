//! Frames with changed bits, cut, repeated and out of order: whatever they
//! say, the decoder goes on, and neither makes a noise that no file has nor
//! gives samples with an error.

mod common;

use common::frames::split;
use common::writer::{Dice, Kind, Layer3, layer1};
use sonkore_mp3::{Decoder, Error, Header, Tag};

/// The decoder refuses what is above +24 dB: an intact file of the standard's
/// own test vectors reaches +18 dB.
const LOUDEST: f64 = 16.0;

fn files() -> Vec<Vec<u8>> {
    let folder = std::fs::read_dir(format!("{}/tests/data", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut paths: Vec<_> = folder.map(|f| f.unwrap().path()).filter(|p| p.extension().unwrap() == "mp3").collect();
    paths.sort();
    paths.iter().map(|p| std::fs::read(p).unwrap()).collect()
}

/// Decodes one frame and checks what must always be so.
fn step(decoder: &mut Decoder, frame: &[u8], out: &mut Vec<f64>) -> bool {
    out.clear();
    out.push(0.125);
    let result = decoder.decode(frame, out);
    assert_eq!(out[0], 0.125);
    match result {
        Ok(count) => {
            let header = Header::parse(frame).unwrap();
            assert_eq!((count, out.len()), (header.frames, 1 + count * header.channels));
            assert!(out.iter().all(|x| x.abs() <= LOUDEST));
        }
        Err(_) => assert_eq!(out.len(), 1),
    }
    result.is_ok()
}

#[test]
fn damaged_frames() {
    let mut dice = Dice(11);
    let (mut fine, mut count) = (0, 0);
    let mut out = Vec::new();
    for file in files() {
        let frames = split(&file);
        let mut decoder = Decoder::new();
        for _ in 0..900 {
            let mut frame = frames[dice.roll(frames.len())].to_vec();
            match dice.roll(6) {
                0 => {
                    for _ in 0..1 + dice.roll(20) {
                        let at = dice.roll(8 * frame.len());
                        frame[at / 8] ^= 128 >> (at % 8);
                    }
                }
                // In what says how to read the rest.
                1 => {
                    let at = dice.roll(8 * 40.min(frame.len()));
                    frame[at / 8] ^= 128 >> (at % 8);
                }
                2 => frame.truncate(dice.roll(frame.len() + 1)),
                3 => {
                    let from = 4 + dice.roll(frame.len() - 4);
                    frame[from..].iter_mut().for_each(|byte| *byte = dice.roll(256) as u8);
                }
                4 => {
                    let from = dice.roll(frame.len());
                    frame[from..].fill(if dice.roll(2) == 0 { 0 } else { 255 });
                }
                _ => {}
            }
            fine += u32::from(step(&mut decoder, &frame, &mut out));
            count += 1;
            Tag::parse(&frame);
        }
    }
    assert!(fine > count / 5 && fine < count, "{fine} of {count}");
}

/// Any header, any bits and any length after it.
#[test]
fn random_bytes() {
    let mut dice = Dice(5);
    let mut decoder = Decoder::new();
    let mut out = Vec::new();
    for i in 0..15_000 {
        let mut frame: Vec<u8> = (0..dice.roll(700)).map(|_| dice.roll(256) as u8).collect();
        if i % 16 > 0 && frame.len() > 1 {
            frame[0] = 255;
            frame[1] |= 0xE0;
        }
        step(&mut decoder, &frame, &mut out);
    }
}

/// After the damage the sound is again the same as without it, and in
/// between it isn't louder.
#[test]
fn goes_on_after() {
    let mut dice = Dice(23);
    let mut writer = Layer3::new(0, 0, Kind::Joint);
    let mut own: Vec<Vec<u8>> = (0..20).map(|_| writer.frame(&mut dice)).collect();
    own.extend((0..20).map(|_| layer1(&mut dice, Kind::Joint)));
    let mut all: Vec<Vec<Vec<u8>>> =
        files().iter().map(|f| split(f).into_iter().map(<[u8]>::to_vec).collect()).collect();
    all.extend(own.chunks(20).map(<[_]>::to_vec));
    for (which, frames) in all.iter().enumerate() {
        let mut out = Vec::new();
        let mut whole = Decoder::new();
        let sound: Vec<Vec<f64>> = frames
            .iter()
            .map(|frame| {
                step(&mut whole, frame, &mut out);
                out.clone()
            })
            .collect();
        let peak = sound.iter().flatten().fold(0.0f64, |peak, x| peak.max(x.abs()));
        for bad in 2..frames.len().min(8) {
            let mut decoder = Decoder::new();
            for frame in &frames[..bad] {
                step(&mut decoder, frame, &mut out);
            }
            assert_eq!(decoder.decode(&[0; 100], &mut out), Err(Error::Invalid("not a frame of MPEG audio")));
            let mut same = 0;
            for (frame, sound) in frames[bad + 1..].iter().zip(&sound[bad + 1..]) {
                step(&mut decoder, frame, &mut out);
                assert!(out.iter().all(|x| x.abs() <= 1.5 * peak), "{which}");
                same += usize::from(out == *sound);
            }
            let after = frames.len() - bad - 1;
            assert!(same + 10 >= after && (same > 0 || after < 10), "{which}: {same} of {after}");
        }
    }
}
