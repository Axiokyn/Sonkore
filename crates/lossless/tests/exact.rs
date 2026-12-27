//! What comes out is what was recorded, bit by bit, from any place; and
//! damaged files are silent where the damage is, never noise.
//!
//! The files in `data` were made with the official encoders (TTA's with
//! FFmpeg, TAK's with the one of its tests) by `tools/lossless-fixtures.py`,
//! from the recordings that these tests compute again. `tools/lossless-matrix.py` tries every
//! setting of the encoders, where they are installed.

mod recordings;

use recordings::{RATE, RECORDINGS, Recording};
use sonkore_lossless::{Error, Input, Stream};
use std::io::Cursor;

/// The same numbers every time.
struct Random(u32);

impl Random {
    fn below(&mut self, top: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % top
    }
}

fn open(bytes: Vec<u8>, correction: Option<Vec<u8>>) -> Result<Stream, Error> {
    Stream::open(Box::new(Cursor::new(bytes)), || correction.map(|c| Box::new(Cursor::new(c)) as Input))
}

fn files(recording: &Recording) -> (Vec<u8>, Option<Vec<u8>>) {
    (std::fs::read(recording.path()).unwrap(), std::fs::read(recording.path().with_extension("wvc")).ok())
}

/// The next `frames` as the decoder has them, read in uneven pieces.
fn read(stream: &mut Stream, frames: usize) -> Result<Vec<i32>, Error> {
    let (channels, float) = (stream.info().channels, stream.info().float);
    let mut samples = Vec::new();
    let mut piece = 1;
    while samples.len() < frames * channels {
        let wanted = piece.min(frames - samples.len() / channels) * channels;
        let mut floats = vec![0.0; wanted];
        let mut whole = vec![0; wanted];
        let got = if float { stream.read_f64(&mut floats)? } else { stream.read_i32(&mut whole)? };
        if got == 0 {
            break;
        }
        if float {
            samples.extend(floats[..got * channels].iter().map(|&s| (s as f32).to_bits() as i32));
        } else {
            samples.extend(&whole[..got * channels]);
        }
        piece = piece * 3 % 4999 + 1;
    }
    Ok(samples)
}

/// Where two recordings part, without printing them whole.
fn same(name: &str, found: &[i32], expected: &[i32]) {
    let at = found.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(at, None, "{name}: a sample differs");
    assert_eq!(found.len(), expected.len(), "{name}: length");
}

#[test]
fn every_format_gives_the_recording_back() {
    for recording in &RECORDINGS {
        let (bytes, correction) = files(recording);
        let mut stream = open(bytes, correction).unwrap();
        let info = stream.info().clone();
        let found = (info.rate, info.channels, info.bits, info.float, info.lossless, info.frames);
        let expected = (RATE, recording.channels, recording.bits, recording.float, true, recording.frames as u64);
        assert_eq!(found, expected, "{}", recording.name);
        same(recording.name, &read(&mut stream, usize::MAX >> 8).unwrap(), &recording.samples());
    }
}

#[test]
fn seeking_lands_on_the_exact_sample() {
    let mut random = Random(7);
    for recording in &RECORDINGS {
        let expected = recording.samples();
        let (bytes, correction) = files(recording);
        let mut stream = open(bytes, correction).unwrap();
        let mut places: Vec<usize> = (0..10).map(|_| random.below(recording.frames)).collect();
        places.extend([recording.frames - 1, 0, recording.frames, recording.frames / 2]);
        for frame in places {
            assert_eq!(stream.seek(frame as u64).unwrap(), frame as u64);
            let found = read(&mut stream, 700).unwrap();
            let end = expected.len().min((frame + 700) * recording.channels);
            same(&format!("{} from {frame}", recording.name), &found, &expected[frame * recording.channels..end]);
        }
        assert_eq!(stream.seek(u64::MAX).unwrap(), recording.frames as u64);
        assert!(read(&mut stream, 1).unwrap().is_empty());
    }
}

#[test]
fn a_tag_in_front_is_skipped() {
    let recording = &RECORDINGS[0];
    let mut bytes = b"ID3\x04\0\0\0\0\x01\x05".to_vec();
    bytes.extend([0x77; 133]);
    bytes.extend(files(recording).0);
    same("tag", &read(&mut open(bytes, None).unwrap(), usize::MAX >> 8).unwrap(), &recording.samples());
}

#[test]
fn a_lossy_file_without_its_correction_says_so() {
    let recording = RECORDINGS.iter().find(|r| r.name.starts_with("hybrid")).unwrap();
    let mut stream = open(files(recording).0, None).unwrap();
    assert!(!stream.info().lossless);
    let (found, expected) = (read(&mut stream, usize::MAX >> 8).unwrap(), recording.samples());
    assert_eq!(found.len(), expected.len());
    // (Near, but not the same.)
    let apart = |a: i32, b: i32| (f64::from(a) - f64::from(b)).abs() / 2_147_483_648.0;
    let mean = found.iter().zip(&expected).map(|(&a, &b)| apart(a, b)).sum::<f64>() / found.len() as f64;
    assert!(mean > 0.0 && mean < 0.05, "{mean}");
}

/// Reads what a damaged file gives; `None` when it does not open or breaks
/// off with an error. It must not panic, nor go on for ever.
fn survive(bytes: Vec<u8>, correction: Option<Vec<u8>>, seek: usize) -> Option<Vec<i32>> {
    let mut stream = open(bytes, correction).ok()?;
    let most = 400_000 / stream.info().channels;
    let samples = read(&mut stream, most).ok();
    let _ = stream.seek(seek as u64);
    let _ = read(&mut stream, 500);
    samples
}

/// Tries every recording at once, each with random numbers of its own.
/// (More, to look for trouble: SONKORE_LOSSLESS_DAMAGE=2000.)
fn damage(times: usize, attempt: impl Fn(&Recording, &mut Random, usize) + Sync) {
    let times = std::env::var("SONKORE_LOSSLESS_DAMAGE").map_or(times, |n| n.parse().unwrap());
    std::thread::scope(|scope| {
        for (i, recording) in RECORDINGS.iter().enumerate().filter(|(_, r)| r.frames < 100_000) {
            let attempt = &attempt;
            scope.spawn(move || attempt(recording, &mut Random(99 + i as u32), times));
        }
    });
}

#[test]
fn damage_is_silence_and_never_noise() {
    damage(12, |recording, random, times| {
        let (bytes, correction) = files(recording);
        let expected = recording.samples();
        // (Where the correction is damaged there is still the lossy sound.)
        let lossy =
            correction.as_ref().map(|_| read(&mut open(bytes.clone(), None).unwrap(), usize::MAX >> 8).unwrap());
        let lossy = lossy.as_ref().unwrap_or(&expected);
        for time in 0..times {
            let mut damaged = bytes.clone();
            let mut correction = correction.clone();
            // Cut, or some bytes changed past the header.
            let header = 200.min(bytes.len() / 4);
            let place = header + random.below(bytes.len() - header);
            match (time % 3, &mut correction) {
                (0, _) => damaged.truncate(place),
                (1, Some(correction)) => {
                    let place = random.below(correction.len());
                    correction[place] ^= 1 << random.below(8);
                }
                _ => {
                    for byte in damaged[place..].iter_mut().take(time % 5 + 1) {
                        *byte ^= random.below(255) as u8 + 1;
                    }
                }
            }
            let Some(found) = survive(damaged, correction, random.below(recording.frames)) else { continue };
            let known = expected.iter().zip(lossy);
            let noise = found.iter().zip(known).position(|(s, (exact, near))| ![exact, near, &0].contains(&s));
            assert_eq!(noise, None, "{} damaged at {place}, time {time}", recording.name);
        }
    });
}

#[test]
fn damaged_headers_are_survived() {
    damage(60, |recording, random, times| {
        let (bytes, correction) = files(recording);
        for _ in 0..times {
            let mut damaged = bytes.clone();
            for _ in 0..=random.below(3) {
                let value = [0, 0xFF, 0x7F, 0x80, random.below(256) as u8][random.below(5)];
                damaged[random.below(200.min(bytes.len()))] = value;
            }
            survive(damaged, correction.clone(), random.below(recording.frames));
        }
        for cut in 0..80 {
            survive(bytes[..cut].to_vec(), None, 0);
        }
    });
}

/// For `tools/lossless-fixtures.py`: writes what the encoders are given.
#[test]
#[ignore = "makes the WAVs the files in data are encoded from"]
fn write_the_recordings() {
    let to = std::path::PathBuf::from(std::env::var("SONKORE_LOSSLESS_WAVS").unwrap());
    for recording in &RECORDINGS {
        std::fs::write(to.join(format!("{}.wav", recording.name)), recording.wav()).unwrap();
    }
}
