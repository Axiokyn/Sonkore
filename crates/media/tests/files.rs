//! Every container and codec with small files that ffmpeg and lame made
//! (data.py): what is lossless bit for bit, the rest against the tones that
//! went in, which also tells whether the sound starts where it must.

use std::f64::consts::TAU;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use sonkore_media::{EXTENSIONS, Error, Info, Result, Stream};

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

fn bytes(name: &str) -> Vec<u8> {
    std::fs::read(data(name)).unwrap()
}

fn open(bytes: Vec<u8>) -> Result<Stream> {
    Stream::open(Box::new(Cursor::new(bytes)), || None)
}

/// Everything from where the stream is to the end, asked for in pieces of
/// changing sizes.
fn rest(stream: &mut Stream) -> Result<Vec<f64>> {
    let channels = stream.info().channels;
    let mut out = Vec::new();
    let mut piece = vec![0.0; 5000 * channels];
    for size in [1, 700, 4096, 33, 5000].into_iter().cycle() {
        let n = stream.read_f64(&mut piece[..size * channels])?;
        if n == 0 {
            break;
        }
        assert!(n <= size);
        out.extend_from_slice(&piece[..n * channels]);
    }
    Ok(out)
}

fn whole(bytes: Vec<u8>) -> (Info, Vec<f64>) {
    let mut stream = open(bytes).unwrap();
    let sound = rest(&mut stream).unwrap();
    let info = stream.info().clone();
    let frames = (sound.len() / info.channels) as u64;
    // (WMA only counts in milliseconds, at most what it has.)
    let says = info.frames.expect("how long it is");
    let near = if info.codec.starts_with("WMA") { frames + 4096 } else { frames };
    assert!((frames..=near).contains(&says), "it says {says} frames, not {frames}");
    (info, sound)
}

/// What data.py put in.
fn tone(frame: usize, channel: usize, rate: u32) -> f64 {
    let t = TAU * frame as f64 / f64::from(rate);
    let c = channel as f64;
    0.4 * ((440.0 + 220.0 * c) * t).sin() + 0.2 * ((1500.0 + 400.0 * c) * t).sin()
}

/// How far below the tones the difference is, in dB, if they start at
/// `lead`. One frame out of place is already 12 dB or worse.
fn clean(sound: &[f64], info: &Info, lead: usize, frames: usize) -> f64 {
    let (mut signal, mut error) = (0.0, 0.0);
    // (The edges, where the tones start and stop at once, are the encoder's.)
    for i in 600..frames - 600 {
        for c in 0..info.channels {
            let wanted = tone(i, c, info.rate);
            signal += wanted * wanted;
            error += (sound[(lead + i) * info.channels + c] - wanted).powi(2);
        }
    }
    10.0 * (signal / error).log10()
}

const SHORT: usize = 3007;
const LONG: usize = 30_011;

#[test]
fn lossless_files_give_back_every_sample() {
    let source = |kind| whole(bytes(&format!("source-{kind}.wav"))).1;
    let (s16, s24, f32) = (source("s16"), source("s24"), source("f32"));
    for (i, x) in f32.iter().enumerate() {
        let wanted = tone(i / 2, i % 2, 44_100);
        assert_eq!(*x, f64::from(wanted as f32));
        assert_eq!(s16[i], (wanted * 32_768.0).round_ties_even() / 32_768.0);
        assert_eq!(s24[i], (wanted * 8_388_608.0).round_ties_even() / 8_388_608.0);
    }
    for (name, codec, bits, float) in [
        ("pcm-s16.aiff", "PCM", 16, false),
        ("pcm-s16-swapped.aifc", "PCM", 16, false),
        ("pcm-s16.mka", "PCM", 16, false),
        ("pcm-s16.mov", "PCM", 16, false),
        ("pcm-s16.rf64.wav", "PCM", 16, false),
        ("pcm-s24.caf", "PCM", 24, false),
        ("pcm-s24.mov", "PCM", 24, false),
        ("pcm-f32.aiff", "PCM", 32, true),
        ("pcm-f32.caf", "PCM", 32, true),
        ("pcm-f64.w64", "PCM", 64, true),
        ("flac-s16.flac", "FLAC", 16, false),
        ("flac-s16.oga", "FLAC", 16, false),
        ("flac-s16.mp4", "FLAC", 16, false),
        ("flac-s16.caf", "FLAC", 16, false),
        ("flac-s24.mka", "FLAC", 24, false),
        ("alac-s16.m4a", "ALAC", 16, false),
        ("alac-s24.caf", "ALAC", 24, false),
        ("wavpack-s16.wv", "WavPack", 16, false),
        ("truehd-s16.mka", "TrueHD", 24, false),
        ("truehd-s24.mka", "TrueHD", 24, false),
        ("truehd-s24.mp4", "TrueHD", 24, false),
    ] {
        let (info, sound) = whole(bytes(name));
        let frames = Some(SHORT as u64);
        assert_eq!(info, Info { codec, rate: 44_100, channels: 2, bits, float, lossless: true, frames }, "{name}");
        assert!(
            sound
                == *if name.contains("s16") {
                    &s16
                } else if bits == 24 {
                    &s24
                } else {
                    &f32
                },
            "{name}"
        );
        // The same through whole numbers.
        let mut stream = open(bytes(name)).unwrap();
        let mut out = vec![0; 2 * SHORT + 2];
        let mut n = 0;
        while let got @ 1.. = stream.read_i32(&mut out[2 * n..]).unwrap() {
            n += got;
        }
        assert_eq!(n, SHORT, "{name}");
        assert!(
            out.iter().zip(&sound).all(|(a, b)| f64::from(*a) == (b * 2_147_483_648.0).round_ties_even()),
            "{name}"
        );
    }
}

/// Name, codec, rate, channels, where the tones start, how many frames there
/// are, and the least that the difference has to be below them (dB).
type Lossy = (&'static str, &'static str, u32, usize, usize, usize, f64);
const LOSSY: [Lossy; 39] = [
    ("pcm-u8.wav", "PCM", 44_100, 2, 0, SHORT, 36.0),
    ("alaw.wav", "A-law", 44_100, 2, 0, SHORT, 37.0),
    ("mulaw.aiff", "µ-law", 44_100, 2, 0, SHORT, 37.0),
    ("ima.wav", "ADPCM", 44_100, 2, 0, SHORT, 38.0),
    ("ms.wav", "ADPCM", 44_100, 2, 0, SHORT, 37.0),
    ("ima4.caf", "ADPCM", 44_100, 2, 0, SHORT, 38.0),
    ("aac.m4a", "AAC", 44_100, 2, 0, LONG, 25.0),
    ("aac.aac", "AAC", 44_100, 2, 1024, 31_744, 25.0),
    ("aac.mka", "AAC", 44_100, 2, 1024, 31_744, 25.0),
    ("aac-pieces.mp4", "AAC", 44_100, 2, 1024, 31_035, 25.0),
    ("aac-low.m4a", "AAC", 22_050, 2, 0, LONG, 21.0),
    ("vorbis.ogg", "Vorbis", 44_100, 2, 0, LONG, 39.0),
    ("vorbis.mka", "Vorbis", 44_100, 2, 0, LONG, 39.0),
    ("vorbis.webm", "Vorbis", 44_100, 2, 0, LONG, 39.0),
    ("opus.opus", "Opus", 48_000, 2, 0, LONG, 42.0),
    ("opus.webm", "Opus", 48_000, 2, 0, LONG, 42.0),
    ("opus.mp4", "Opus", 48_000, 2, 0, LONG, 42.0),
    ("mp2.mp2", "MP2", 44_100, 2, 481, 31_104, 34.0),
    ("cbr.mp3", "MP3", 44_100, 2, 0, LONG, 26.0),
    ("vbr.mp3", "MP3", 44_100, 2, 0, LONG, 34.0),
    ("mono.mp3", "MP3", 44_100, 1, 0, LONG, 26.0),
    ("low.mp3", "MP3", 22_050, 2, 0, LONG, 26.0),
    ("bare.mp3", "MP3", 44_100, 2, 1105, 32_256, 26.0),
    ("mp3.mka", "MP3", 44_100, 2, 1105, 31_116, 26.0),
    ("mp3.mp4", "MP3", 44_100, 2, 0, 31_151, 26.0),
    ("mlp.mka", "MLP", 44_100, 1, 0, 30_040, 84.0),
    ("ac3.ac3", "AC-3", 44_100, 2, 256, 30_720, 26.0),
    ("ac3.mka", "AC-3", 44_100, 2, 256, 30_720, 26.0),
    ("ac3.mp4", "AC-3", 44_100, 2, 256, 30_714, 26.0),
    ("ac3-cd.wav", "AC-3", 44_100, 2, 256, 12_288, 26.0),
    ("eac3.eac3", "E-AC-3", 48_000, 2, 256, 30_720, 26.0),
    ("eac3.mka", "E-AC-3", 48_000, 2, 256, 30_720, 26.0),
    ("eac3.mp4", "E-AC-3", 48_000, 2, 256, 30_720, 26.0),
    ("dts.dts", "DTS", 44_100, 2, 512, 30_208, 26.0),
    ("dts-cd.wav", "DTS", 44_100, 2, 512, 11_264, 26.0),
    // (Their length is said in ms, and rounded up here.)
    ("wma1.wma", "WMA", 44_100, 2, 0, 30_032, 30.0),
    ("wma2.wma", "WMA", 44_100, 2, 0, 30_032, 30.0),
    ("musepack7.mpc", "MPC", 44_100, 2, 0, LONG, 40.0),
    ("musepack8.mpc", "MPC", 48_000, 2, 0, LONG, 40.0),
];

/// `mp3.wav` is not here: the Info frame hides in the sound of a WAV file.
#[test]
fn lossy_files_start_and_end_where_they_must() {
    for (name, codec, rate, channels, lead, frames, least) in LOSSY {
        let (info, sound) = whole(bytes(name));
        assert_eq!((info.codec, info.rate, info.channels), (codec, rate, channels), "{name}");
        assert_eq!(sound.len(), frames * channels, "{name}");
        assert_eq!(info.lossless, matches!(codec, "PCM" | "MLP"), "{name}");
        let clean = clean(&sound, &info, lead, (frames - lead).min(LONG));
        assert!(clean > least, "{name}: {clean:.1} dB");
    }
}

/// The packets are the same ones, so the sound is too.
#[test]
fn the_container_changes_nothing() {
    for (name, others) in [
        ("aac.aac", &[("aac.m4a", 1024), ("aac.mka", 0), ("aac-pieces.mp4", 0)][..]),
        ("../../../aac/tests/data/sbr.aac", &[("he.m4a", 0)]),
        ("../../../aac/tests/data/ps.aac", &[("he2.m4a", 0), ("he2.mka", 0)]),
        ("../../../aac/tests/data/ltp.aac", &[("ltp.m4a", 0)]),
        ("../../../aac/tests/data/main.aac", &[("main.m4a", 0)]),
        ("vorbis.ogg", &[("vorbis.mka", 0), ("vorbis.webm", 0)]),
        ("opus.opus", &[("opus.webm", 0), ("opus.mp4", 0)]),
        ("ac3.ac3", &[("ac3.mka", 0), ("ac3.mp4", 0), ("ac3-cd.wav", 0)]),
        ("eac3.eac3", &[("eac3.mka", 0), ("eac3.mp4", 0)]),
        ("dts.dts", &[("dts.mka", 0), ("dts.mp4", 0), ("dts-cd.wav", 0)]),
        ("bare.mp3", &[("cbr.mp3", 1105), ("mp3.mka", 0), ("mp3.mp4", 1105)]),
    ] {
        let (_, one) = whole(bytes(name));
        for &(other, lead) in others {
            let (_, two) = whole(bytes(other));
            // (Two frames: the edges of what one of them does not have.)
            let from = 2 * 1152 * 2;
            let n = two.len().min(one.len() - 2 * lead) - from;
            let apart = |i: usize| (one[2 * lead + i] - two[i]).abs();
            let most = (from..n).map(apart).fold(0.0, f64::max);
            assert!(most == 0.0, "{name} and {other}: {most}");
        }
    }
}

/// HE-AAC has twice the rate that its file says, and its second version two
/// channels out of the only one there is. The file may not say so: the first
/// packets do.
#[test]
fn he_aac_is_known_from_its_packets() {
    for (name, codec, rate, channels) in [
        ("he.m4a", "HE-AAC", 44_100, 2),
        ("he2.m4a", "HE-AAC", 48_000, 2),
        ("he2.mka", "HE-AAC", 48_000, 2),
        ("ltp.m4a", "AAC", 22_050, 2),
        ("main.m4a", "AAC", 22_050, 2),
    ] {
        let (info, sound) = whole(bytes(name));
        assert_eq!((info.codec, info.rate, info.channels), (codec, rate, channels), "{name}");
        assert!(sound.iter().any(|x| x.abs() > 0.1), "{name}");
    }
}

/// 2.1: the third channel is not the centre. What it does not have is silent.
#[test]
fn every_channel_goes_to_its_speaker() {
    let wav = |mask: u32, frames: &[[i16; 3]]| {
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x28\0\0\0\xfe\xff\x03\0".to_vec();
        file.extend(48_000u32.to_le_bytes());
        file.extend((48_000u32 * 6).to_le_bytes());
        file.extend([6, 0, 16, 0, 22, 0, 16, 0]);
        file.extend(mask.to_le_bytes());
        file.extend(b"\x01\0\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71data");
        file.extend((frames.len() as u32 * 6).to_le_bytes());
        file.extend(frames.iter().flatten().flat_map(|s| s.to_le_bytes()));
        file
    };
    let frames: Vec<[i16; 3]> = (0..5000i16).map(|i| [i, -i, 7 * (i % 100)]).collect();
    let mut stream = open(wav(0x00b, &frames)).unwrap();
    assert_eq!((stream.info().channels, stream.info().lossless), (6, true));
    let check = |stream: &mut Stream, from: usize| {
        let mut out = vec![1; 6 * 900];
        let n = stream.read_i32(&mut out).unwrap();
        assert!(n > 0);
        for (got, &[left, right, bass]) in out.as_chunks::<6>().0[..n].iter().zip(&frames[from..]) {
            assert_eq!(got.map(|s| s >> 16), [left, right, 0, bass, 0, 0].map(i32::from));
        }
    };
    check(&mut stream, 0);
    stream.seek(3333).unwrap();
    check(&mut stream, 3333);
    // The usual three, and a file that does not say.
    for mask in [0x7, 0] {
        assert_eq!(open(wav(mask, &frames)).unwrap().info().channels, 3);
    }
}

struct Random(u32);

impl Random {
    fn below(&mut self, top: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % top
    }
}

fn names() -> Vec<String> {
    let of = |folder: &str| -> Vec<String> {
        let files = std::fs::read_dir(data(folder)).unwrap();
        files.map(|e| format!("{folder}{}", e.unwrap().file_name().into_string().unwrap())).collect()
    };
    let mut all = of("");
    // Of the other kinds of WMA there is nothing that writes music.
    all.extend(of("../../../wma/tests/data/").into_iter().filter(|name| name.ends_with(".wma")));
    all.sort();
    assert!(all.len() > 60);
    all
}

/// Every file at once, each with random numbers of its own.
fn every_file(attempt: impl Fn(&str, Vec<u8>, &mut Random) + Sync) {
    let names = names();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            scope.spawn(|| {
                while let Some(name) = names.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let seed = name.bytes().fold(7, |a: u32, b| a.wrapping_mul(31).wrapping_add(b.into()));
                    attempt(name, bytes(name), &mut Random(seed | 1));
                }
            });
        }
    });
}

#[test]
fn seeking_is_the_same_as_playing_up_to_there() {
    every_file(|name, bytes, random| {
        let (info, sound) = whole(bytes.clone());
        let frames = sound.len() / info.channels;
        let mut stream = open(bytes).unwrap();
        let mut out = vec![0.0; 900 * info.channels];
        let ends = [0, frames - 1, frames, 1, frames + 5000, 0];
        let near_the_end: Vec<_> = (0..20).map(|_| frames - 1 - random.below(frames.min(6000))).collect();
        for to in ends.into_iter().chain(near_the_end).chain((0..40).map(|_| random.below(frames))) {
            let to = stream.seek(to as u64).unwrap() as usize;
            assert!(to as u64 <= info.frames.unwrap());
            let to = to.min(frames);
            let n = stream.read_f64(&mut out).unwrap();
            assert!(n > 0 || to == frames, "{name}: nothing at {to}");
            let found = &out[..n * info.channels];
            let wanted = &sound[to * info.channels..][..found.len()];
            // (What WMA Voice hears before leaves a trace that dies away.)
            let least = if name.contains("voice") { 1e-6 } else { 0.0 };
            let same = found.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= least);
            assert!(same, "{name}: another sound at {to} of {frames}");
        }
    });
}

/// What it is does not depend on the name, and every name that is said to be
/// known is.
#[test]
fn the_extensions_are_those_of_the_files() {
    for name in names() {
        let extension = name.rsplit('.').next().unwrap();
        assert!(sonkore_media::handles_extension(&extension.to_uppercase()), "{name}");
        assert!(EXTENSIONS.contains(&extension));
    }
}

/// A page's checksum, as Ogg wants it.
fn sign(page: &mut [u8]) {
    page[22..26].fill(0);
    let sum = page.iter().fold(0u32, |sum, &byte| {
        (0..8).fold(sum ^ u32::from(byte) << 24, |s, _| s << 1 ^ if s >> 31 == 1 { 0x04c1_1db7 } else { 0 })
    });
    page[22..26].copy_from_slice(&sum.to_le_bytes());
}

/// The same stream with another number.
fn with_serial(mut ogg: Vec<u8>, serial: u32) -> Vec<u8> {
    let mut at = 0;
    while at < ogg.len() {
        let count = usize::from(ogg[at + 26]);
        let size = 27 + count + ogg[at + 27..][..count].iter().map(|&n| usize::from(n)).sum::<usize>();
        let page = &mut ogg[at..at + size];
        page[14..18].copy_from_slice(&serial.to_le_bytes());
        sign(page);
        at += size;
    }
    ogg
}

#[test]
fn ogg_streams_one_after_another_are_all_played() {
    for name in ["vorbis.ogg", "opus.opus", "flac-s16.oga"] {
        let one = bytes(name);
        let (_, sound) = whole(one.clone());
        for serials in [[1, 2, 3], [7, 7, 7], [1, 2, 1]] {
            let joined: Vec<u8> = serials.iter().flat_map(|&s| with_serial(one.clone(), s)).collect();
            let (info, all) = whole(joined.clone());
            assert!(all == [&sound[..]; 3].concat(), "{name} {serials:?}: {} of {}", all.len(), 3 * sound.len());
            // Into each of them, from the last to the first.
            let mut stream = open(joined).unwrap();
            let mut out = vec![0.0; 600];
            for to in (0..all.len() / 2 - 300).step_by(1777).rev() {
                assert_eq!(stream.seek(to as u64).unwrap(), to as u64);
                let n = stream.read_f64(&mut out).unwrap();
                assert!(n > 0 && out[..2 * n] == all[2 * to..][..2 * n], "{name} {serials:?} at {to} of {info:?}");
            }
        }
    }
}

/// Tags between two files take no time. What cannot be read is silence of
/// the length it would have had, so all that follows stays in its place.
#[test]
fn joined_mp3s_and_what_is_between_them() {
    let one = bytes("bare.mp3");
    let (_, sound) = whole(one.clone());
    let mut old_tag = b"TAG".to_vec();
    old_tag.resize(128, b' ');
    let mut tag = b"ID3\x04\0\0\0\0\0\x10".to_vec();
    tag.resize(10 + 16, 0xff);
    // (A frame has 418 bytes.)
    for (between, frames) in [(vec![], 0), (old_tag, 0), (tag, 0), (vec![0; 3000], 7), (vec![0xff; 836], 2)] {
        let (_, all) = whole([&one[..], &between, &one].concat());
        let second = sound.len() + frames * 1152 * 2;
        assert_eq!(all.len(), second + sound.len(), "{} bytes between", between.len());
        assert!(all[..sound.len()] == sound);
        // (The second begins with what the first left in the filters.)
        let start = 3 * 1152 * 2;
        assert!(all[sound.len() + start.min(second - sound.len())..second].iter().all(|&x| x == 0.0));
        assert!(all[second + start..] == sound[start..], "{} bytes between", between.len());
    }
}

/// Reads what a damaged file gives, if it opens. It must not panic, go on
/// for ever, or give what is not a number.
fn survive(name: &str, bytes: Vec<u8>, seek: usize) {
    let Ok(mut stream) = open(bytes) else { return };
    let channels = stream.info().channels;
    let mut out = vec![0.0; 4096 * channels];
    for seek in [None, Some(seek), Some(0)] {
        if let Some(frame) = seek
            && stream.seek(frame as u64).is_err()
        {
            return;
        }
        for _ in 0..12 {
            match stream.read_f64(&mut out) {
                Ok(1..) => assert!(out.iter().all(|x| x.is_finite()), "{name}: not a number"),
                _ => break,
            }
        }
    }
}

/// (More, to look for trouble: SONKORE_MEDIA_DAMAGE=1000.)
fn times() -> usize {
    std::env::var("SONKORE_MEDIA_DAMAGE").map_or(25, |n| n.parse().unwrap())
}

#[test]
fn damage_is_survived() {
    every_file(|name, bytes, random| {
        for time in 0..times() {
            let mut damaged = bytes.clone();
            // Anywhere, or in what describes the rest.
            let area = if time % 2 == 0 { bytes.len() } else { 600.min(bytes.len()) };
            match time % 5 {
                0 => damaged.truncate(random.below(area)),
                1 => {
                    let from = random.below(area);
                    let to = (from + random.below(400)).min(bytes.len());
                    damaged.drain(from..to);
                }
                2 => {
                    let from = random.below(area);
                    let more: Vec<u8> = (0..random.below(300)).map(|_| random.below(256) as u8).collect();
                    damaged.splice(from..from, more);
                }
                _ => {
                    for _ in 0..=random.below(6) {
                        let value = [0, 0xff, 0x7f, 0x80, random.below(256) as u8][random.below(5)];
                        damaged[random.below(area)] = value;
                    }
                }
            }
            // Where a checksum would keep the damage out of the decoder.
            if name.ends_with(".ogg") || name.ends_with(".opus") || name.ends_with(".oga") {
                let marks: Vec<usize> =
                    damaged.windows(4).enumerate().filter(|(_, w)| w == b"OggS").map(|(i, _)| i).collect();
                for (i, &at) in marks.iter().enumerate() {
                    let end = marks.get(i + 1).copied().unwrap_or(damaged.len());
                    if end - at > 27 {
                        sign(&mut damaged[at..end]);
                    }
                }
            }
            survive(name, damaged, random.below(LONG));
        }
    });
}

#[test]
fn what_is_no_music_is_refused() {
    let mut random = Random(5);
    for size in [0, 1, 3, 15, 16, 100, 5000, 200_000] {
        let noise: Vec<u8> = (0..size).map(|_| random.below(256) as u8).collect();
        assert!(open(noise).is_err(), "{size} random bytes");
        assert!(open(vec![0; size]).is_err(), "{size} zeros");
        assert!(open(vec![0xff; size]).is_err(), "{size} times 0xff");
        let text: Vec<u8> = b"This is a text about music. ".iter().copied().cycle().take(size).collect();
        assert!(matches!(open(text), Err(Error::Invalid(_))), "{size} bytes of text");
    }
}

/// What is on a CD is only taken for AC-3 or DTS if frame after frame says so.
#[test]
fn sound_that_only_looks_like_frames_is_played_as_it_is() {
    let cd = bytes("dts-cd.wav");
    let head = &cd[..44];
    for (sound, codec) in [
        // Silence, and a header here and there.
        (vec![0; 40_000], "PCM"),
        ([&[0x0b, 0x77, 0, 0, 0x54, 0x40][..], &[1; 29_998], &[0x7f, 0xfe, 0x80, 0x01], &[2; 30_000]].concat(), "PCM"),
        // One frame, or two, and then something else.
        ([&cd[44..44 + 4000 + 2100], &[3; 30_000][..]].concat(), "PCM"),
        ([&cd[44..44 + 4000 + 4200], &[3; 30_000][..]].concat(), "PCM"),
        (cd[44..].to_vec(), "DTS"),
    ] {
        let mut file = head.to_vec();
        file[40..44].copy_from_slice(&(sound.len() as u32).to_le_bytes());
        file.extend_from_slice(&sound);
        let (info, all) = whole(file);
        assert_eq!(info.codec, codec);
        if codec == "PCM" {
            assert_eq!(all.len(), sound.len() / 2);
        }
    }
}
