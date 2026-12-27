//! DSD inside WavPack: the bits that its own encoder was given.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use sonkore_dsd::{Decoder, DsdDecoder, DsdPacking, DsdToPcm, is_dsd, probe};

const DSD64: u32 = 2_822_400;
/// Two blocks and a bit, as `--blocksize` says.
const BYTES: usize = 10_001;
/// The bits given to the encoder: `sine_dsd(DSD64, 2, BYTES, 1000.0, 0.5)`.
const SINE: &str = "sine.bits";

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)
}

/// Name, the encoder's settings, and the bits of each channel.
fn files() -> Vec<(&'static str, &'static [&'static str], Vec<Vec<u8>>)> {
    // Kept in a file, one channel after the other: made again, a system whose
    // `sin` rounds its last bit another way (Windows) gives other bits.
    let sine = std::fs::read(data(SINE)).unwrap();
    let sine: Vec<Vec<u8>> = sine.chunks(BYTES).map(<[u8]>::to_vec).collect();
    // (What does not get smaller is kept as it is.)
    let mut noise = 0x9E37_79B9u32;
    let noise = (0..BYTES).map(|_| {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        noise as u8
    });
    vec![
        ("fast.wv", &["-f"], sine.clone()),
        ("high.wv", &["-h"], sine.clone()),
        ("mono.wv", &["-hh"], vec![sine[1].clone()]),
        ("alike.wv", &["-h"], vec![sine[0].clone(), sine[0].clone()]),
        ("noise.wv", &["-h"], vec![noise.collect()]),
    ]
}

/// Needs `wavpack`.
#[test]
#[ignore = "writes files"]
fn make_files() {
    std::fs::create_dir_all(data("")).unwrap();
    std::fs::write(data(SINE), sine_dsd(DSD64, 2, BYTES, 1000.0, 0.5).concat()).unwrap();
    for (name, settings, bits) in files() {
        let dff = tmp(name).with_extension("dff");
        write_dff(&dff, DSD64, &bits);
        let mut wavpack = Command::new("wavpack");
        wavpack.args(["-q", "-y", "--blocksize=4096"]).args(settings).arg(&dff).arg("-o").arg(data(name));
        assert!(wavpack.status().unwrap().success(), "{name}");
    }
}

#[test]
fn the_bits_are_those_that_went_in() {
    for (name, _, bits) in files() {
        let path = data(name);
        assert!(is_dsd(&path), "{name}");
        let format = probe(&path).unwrap();
        assert_eq!((format.dsd_rate, format.channels as usize), (DSD64, bits.len()), "{name}");
        assert_eq!(format.bytes_per_channel, BYTES as u64, "{name}");
        let mut decoder = DsdDecoder::open(&path, DsdPacking::NativeU32Be).unwrap();
        assert!(decoder.info().lossless && decoder.info().codec == "DSD64 WavPack native");
        let found = read_native(&mut decoder, 333);
        for (found, bits) in found.iter().zip(&bits) {
            assert!(found[..BYTES] == bits[..] && found[BYTES..] == [0x69; 3], "{name}");
        }
        // From anywhere.
        for to in [2400, 7, 1024, 1023, 0, 2500] {
            decoder.seek(to).unwrap();
            let rest = read_native(&mut decoder, 100);
            for (rest, found) in rest.iter().zip(&found) {
                assert!(rest[..] == found[to as usize * 4..], "{name} from {to}");
            }
        }
    }
}

/// And so does the PCM made of them.
#[test]
fn it_sounds_like_the_same_bits_in_a_dff() {
    let (_, _, bits) = files().swap_remove(0);
    let dff = tmp("as-wavpack.dff");
    write_dff(&dff, DSD64, &bits);
    let read = |path: &Path| {
        let mut decoder = DsdToPcm::open(path).unwrap();
        let mut sound = vec![0.0; 1 << 16];
        let frames = decoder.read_f64(&mut sound).unwrap();
        (frames, sound)
    };
    assert!(read(&dff) == read(&data("fast.wv")));
    // A WavPack file of PCM is none of this.
    assert!(!is_dsd(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../lossless/tests/data/normal-16.wv")));
}

#[test]
fn damage_is_silence() {
    let good = std::fs::read(data("high.wv")).unwrap();
    let sound = |bytes: &[u8]| {
        let source = Box::new(std::io::Cursor::new(bytes.to_vec()));
        let mut decoder = DsdDecoder::from_source(source, DsdPacking::NativeU32Be).ok()?;
        Some(read_native(&mut decoder, 500))
    };
    let whole = sound(&good).unwrap();
    for i in 0..400 {
        let mut bad = good.clone();
        let at = 200 + i * (good.len() - 200) / 400;
        bad[at] ^= 1 << (i % 8);
        let Some(found) = sound(&bad) else { continue };
        for (found, whole) in found.iter().zip(&whole) {
            let wrong = found.iter().zip(whole).position(|(a, b)| a != b && *a != 0x69);
            assert_eq!(wrong, None, "damaged at {at}");
        }
    }
}
