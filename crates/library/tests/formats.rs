//! The less common formats, in the library: listed, their tags, length and
//! format read (by the library's own readers), and their loudness measured.
//! With the corpus of tests/make_corpus.sh (`SONKORE_TEST_CORPUS=<dir>`, files
//! in <dir>/ffmpeg), without which some of these tests check nothing.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sonkore_library::loudness::{Measurement, measure_album};
use sonkore_library::metadata;

fn corpus() -> Option<PathBuf> {
    let c = PathBuf::from(std::env::var_os("SONKORE_TEST_CORPUS")?);
    if !c.join("ffmpeg").is_dir() {
        eprintln!("skipped: no corpus/ffmpeg (tests/make_corpus.sh)");
        return None;
    }
    Some(c)
}

fn s(p: &Path) -> String {
    sonkore_core::paths::stored_path(&p.to_string_lossy())
}

fn measure(path: &str) -> Measurement {
    measure_album(&[path.to_string()], &AtomicBool::new(false)).tracks[0]
}

#[test]
fn formats_are_listed_with_tags_length_and_format() {
    for ext in ["opus", "ape", "wv", "tta", "tak", "mpc", "wma", "w64", "ac3", "dts"] {
        assert!(metadata::is_audio_file(&format!("/music/x.{ext}")), "{ext}");
    }
    let Some(c) = corpus() else { return };
    let f = |name: &str| s(&c.join("ffmpeg").join(name));
    for (name, codec, rate, bits) in [
        ("wavpack-16.wv", "WavPack", 44100, 16),
        ("tta-16.tta", "TTA", 44100, 16),
        ("opus.opus", "Opus", 48000, 0),
        ("wma.wma", "WMA", 44100, 0),
    ] {
        let t = metadata::read(&f(name)).unwrap_or_else(|| panic!("{name} not read"));
        assert_eq!(
            (t.title.as_str(), &*t.artist, &*t.album, t.track_no, t.year, &*t.genre),
            ("Título FFmpeg", "Artista FF", "Álbum FF", 3, 2021, "Jazz"),
            "{name}"
        );
        assert_eq!((&*t.codec, t.sample_rate, t.bits, t.channels), (codec, rate, bits, 2), "{name}");
        // The length that is played, to the millisecond (WMA's header is in
        // milliseconds and leaves out the encoder's delay).
        let mut stream = sonkore_media::Stream::open_path(Path::new(&f(name))).unwrap();
        let mut buf = vec![0f64; 8192];
        let mut frames = 0;
        loop {
            let n = stream.read_f64(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            frames += n;
        }
        let played = frames as f64 / rate as f64;
        let slack = if codec == "WMA" { 0.1 } else { 0.001 };
        assert!((t.duration - played).abs() <= slack, "{name}: {} s listed, {played} s played", t.duration);
    }
    for (name, label) in [("wavpack-24.wv", "WavPack 24/96"), ("tta-24.tta", "TTA 24/96"), ("ac3.ac3", "AC-3 384k")] {
        assert_eq!(metadata::read(&f(name)).unwrap().format_label(), label, "{name}");
    }
}

#[test]
fn formats_are_measured() {
    let Some(c) = corpus() else { return };
    let f = |name: &str| s(&c.join("ffmpeg").join(name));
    // Lossless: the very same measurement as the source WAV's.
    for (name, source) in [
        ("wavpack-16.wv", "src-16-44.wav"),
        ("tta-16.tta", "src-16-44.wav"),
        ("wavpack-24.wv", "src-24-96.wav"),
        ("tta-24.tta", "src-24-96.wav"),
        // (Its last frame is FFmpeg's padding: too little to be heard.)
        ("pcm-24.w64", "src-24-96.wav"),
    ] {
        let (m, want) = (measure(&f(name)), measure(&f(source)));
        assert!(m.ok && want.ok, "{name}");
        assert_eq!((m.lufs, m.peak), (want.lufs, want.peak), "{name}");
    }
    // Lossy: close to the source.
    let src48 = measure(&f("src-16-48.wav"));
    for name in ["opus.opus", "opus-in-ogg.ogg", "opus.webm", "ac3.ac3"] {
        let m = measure(&f(name));
        assert!(m.ok, "{name}");
        assert!((m.lufs - src48.lufs).abs() < 0.3, "{name}: {} LUFS, the source {}", m.lufs, src48.lufs);
    }
    let m = measure(&f("wma.wma"));
    assert!(m.ok && (m.lufs - measure(&f("src-16-44.wav")).lufs).abs() < 0.3);
    // A WavPack CD image's track: its stretch, as the FLAC image's.
    for n in [1, 3] {
        let wv = measure(&format!("{}#{n}", f("cue/image.cue")));
        let flac = measure(&format!("{}#{n}", s(&c.join("cue/image.cue"))));
        assert!(wv.ok, "track {n}");
        assert_eq!((wv.lufs, wv.peak), (flac.lufs, flac.peak), "track {n}");
    }
}

/// The library says of a file what the player makes of it, down to the
/// frame, for every kind of file there is.
#[test]
fn what_is_listed_is_what_plays() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data");
    let mut files = 0;
    for file in std::fs::read_dir(&data).unwrap().map(|entry| entry.unwrap().path()) {
        if !metadata::is_audio_file(&s(&file)) {
            continue;
        }
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let listed = metadata::read(&s(&file)).unwrap_or_else(|| panic!("{name} is not listed"));
        let stream = sonkore_media::Stream::open_path(&file).unwrap();
        let info = stream.info();
        assert_eq!((listed.sample_rate, listed.channels), (info.rate as i32, info.channels as i32), "{name}");
        if info.codec != "PCM" {
            assert_eq!(&*listed.codec, info.codec, "{name}");
            assert_eq!(listed.bits, if info.lossless { info.bits as i32 } else { 0 }, "{name}");
            assert!(info.lossless || listed.bitrate_kbps > 0, "{name}");
        }
        if let Some(frames) = info.frames {
            assert_eq!((listed.duration * f64::from(info.rate)).round() as u64, frames, "{name}");
        }
        files += 1;
    }
    assert!(files > 40, "{files}");
}

/// The same recording has the same loudness whatever it was compressed with.
#[test]
fn lossless_formats_measure_the_same() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lossless/tests/data");
    let measure = |name: &str| {
        let path = sonkore_core::paths::stored_path(&data.join(name).to_string_lossy());
        let m = measure_album(&[path], &AtomicBool::new(false)).tracks[0];
        assert!(m.ok, "{name}");
        (m.lufs, m.peak)
    };
    let long = measure("long-16.wv");
    assert!(long.0 < -5.0 && long.0 > -70.0, "{long:?}");
    assert_eq!(measure("long-16.ape"), long);
    assert_eq!(measure("long-16.tta"), long);
}

/// And DSD, as it sounds where the output takes none; WavPack may hold it.
#[test]
fn dsd_is_known_and_measured_in_wavpack_too() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dsd/tests/data");
    for name in ["fast.wv", "high.wv"] {
        let path = sonkore_core::paths::stored_path(&data.join(name).to_string_lossy());
        let track = metadata::read(&path).unwrap();
        assert_eq!((&*track.codec, track.sample_rate, track.channels), ("DSD64", 2_822_400 / 8, 2), "{name}");
    }
    // A second of a sine of 1 kHz in both channels, whose loudness is its level.
    let sine: Vec<f64> =
        (0..2 * 2_822_400).map(|i| 0.25 * (f64::from(i / 2) * std::f64::consts::TAU / 2822.4).sin()).collect();
    let mut modulator = sonkore_dsd::SigmaDelta::new();
    modulator.setup(64, 2, sonkore_dsd::DsdPacking::NativeU32Be);
    let mut words = vec![0; sine.len() / 32];
    let frames = modulator.process(&sine, &mut words);
    let bytes: Vec<[u8; 4]> = words[..2 * frames].iter().map(|w| w.to_ne_bytes()).collect();
    let bits: Vec<u8> = bytes.chunks_exact(2).flat_map(|p| (0..4).flat_map(|i| [p[0][i], p[1][i]])).collect();
    let chunk = |id: &[u8; 4], body: &[u8]| [&id[..], &(body.len() as u64).to_be_bytes(), body].concat();
    let about =
        [&b"SND "[..], &chunk(b"FS  ", &2_822_400u32.to_be_bytes()), &chunk(b"CHNL", b"\0\x02SLFTSRGT")].concat();
    let file = chunk(b"FRM8", &[&b"DSD "[..], &chunk(b"PROP", &about), &chunk(b"DSD ", &bits)].concat());
    let path = std::env::temp_dir().join(format!("sonkore-loudness-{}.dff", std::process::id()));
    std::fs::write(&path, file).unwrap();
    let found = measure_album(&[sonkore_core::paths::stored_path(&path.to_string_lossy())], &AtomicBool::new(false));
    std::fs::remove_file(&path).unwrap();
    let found = found.tracks[0];
    assert!(found.ok && (found.lufs - 20.0 * found.peak.log10()).abs() < 0.2 && found.peak > 0.1, "{found:?}");
}
