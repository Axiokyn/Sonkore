//! Encodes sound made here with FFmpeg's libopus in many ways, and compares
//! what this decoder makes of it with FFmpeg's two decoders: libopus and its
//! own one.
//!
//! Two things are not differences of sound. FFmpeg's way to libopus puts the
//! channels of family 255 in another order, which its own decoder does not. And
//! where a file changes of model, the 5 ms that have to be made up take their
//! noise from another place in libopus 1.6 than in the RFC.
//!
//! ```text
//! cargo run --profile fast --example matrix
//! ```

use std::f64::consts::TAU;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use sonkore_opus::{Decoder, Head};

const FFMPEG: &str = "/usr/bin/ffmpeg";

struct Case {
    channels: usize,
    rate: u32,
    bitrate: u32,
    application: &'static str,
    /// Of a frame, in ms.
    length: &'static str,
    family: Option<&'static str>,
}

fn run(args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new(FFMPEG)
        .args(["-v", "fatal", "-nostdin", "-threads", "1"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("ffmpeg");
    let mut stdin = child.stdin.take().unwrap();
    std::thread::scope(|scope| {
        // It may stop reading before the end.
        scope.spawn(move || stdin.write_all(input).ok());
        let mut out = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
        assert!(child.wait().unwrap().success(), "{args:?}");
        out
    })
}

/// Chords that fall, a drum, a buzz with pauses, and a little noise, with
/// something of its own in each channel.
fn sound(channels: usize, rate: u32) -> Vec<u8> {
    let mut seed = 1u64;
    let mut out = Vec::new();
    for i in 0..rate as usize * 6 / 5 {
        let t = i as f64 / f64::from(rate);
        let beat = t * 4.0 % 1.0;
        let root = 220.0 * f64::exp2(((t * 4.0) as i32 * 5 % 12) as f64 / 12.0);
        for c in 0..channels {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let noise = (seed >> 40) as f64 / (1 << 23) as f64 - 1.0;
            let own = root * (1.0 + c as f64 / 4.0);
            let chord: f64 = [1.0, 2.0, 3.0, 5.0].map(|k| (TAU * own * k * t).sin() / k).iter().sum();
            let voice = if t % 0.6 < 0.4 { (0.5 + 0.5 * (TAU * 130.0 * t).sin()).powi(12) - 0.2 } else { 0.0 };
            let x =
                0.12 * chord * (-3.0 * beat).exp() + 0.2 * noise * (-60.0 * beat).exp() + 0.15 * voice + 0.003 * noise;
            out.extend((x as f32).to_le_bytes());
        }
    }
    out
}

/// The packets of an Ogg file with one stream, and its length in frames.
fn packets(file: &[u8]) -> (Vec<Vec<u8>>, usize) {
    let (mut packets, mut last) = (vec![Vec::new()], 0);
    let mut rest = file;
    while !rest.is_empty() {
        assert_eq!(&rest[..4], b"OggS");
        let end = u64::from_le_bytes(rest[6..14].try_into().unwrap());
        last = if end == u64::MAX { last } else { end as usize };
        let count = rest[26] as usize;
        let mut at = 27 + count;
        for &size in &rest[27..27 + count] {
            packets.last_mut().unwrap().extend(&rest[at..at + size as usize]);
            at += size as usize;
            if size < 255 {
                packets.push(Vec::new());
            }
        }
        rest = &rest[at..];
    }
    packets.pop();
    (packets, last)
}

fn numbers(bytes: &[u8]) -> Vec<f64> {
    bytes.as_chunks().0.iter().map(|&x| f64::from_le_bytes(x)).collect()
}

/// Level of the difference in dB, at full scale.
fn difference(x: &[f64], y: &[f64]) -> f64 {
    assert_eq!(x.len(), y.len());
    let sum: f64 = x.iter().zip(y).map(|(x, y)| (x - y) * (x - y)).sum();
    10.0 * (sum / x.len() as f64 + 1e-30).log10()
}

struct Result {
    libopus: f64,
    native: f64,
    /// Between the two of FFmpeg.
    both: f64,
    kinds: Vec<u8>,
}

fn compare(case: &Case) -> Result {
    let (rate, channels, bitrate) = (case.rate.to_string(), case.channels.to_string(), case.bitrate.to_string());
    let layout = ["mono", "stereo", "3.0", "quad", "5.0", "5.1", "6.1", "7.1"][case.channels - 1];
    let mut args = vec!["-f", "f32le", "-ar", &rate, "-ac", &channels];
    if case.family.is_none() {
        args.extend(["-channel_layout", layout]);
    }
    args.extend(["-i", "-", "-c:a", "libopus", "-b:a", &bitrate, "-application", case.application]);
    args.extend(["-frame_duration", case.length]);
    args.extend(case.family.iter().flat_map(|family| ["-mapping_family", family]));
    args.extend(["-f", "opus", "-"]);
    let file = run(&args, &sound(case.channels, case.rate));

    let (packets, end) = packets(&file);
    let head = Head::parse(&packets[0]).unwrap();
    let mut decoder = Decoder::new(&head).unwrap();
    let mut out = Vec::new();
    let mut kinds: Vec<u8> = Vec::new();
    for packet in &packets[2..] {
        decoder.decode(packet, &mut out).unwrap();
        kinds.push(b"SHC"[(packet[0] >> 3 >= 12) as usize + (packet[0] >> 3 >= 16) as usize]);
    }
    kinds.sort();
    kinds.dedup();
    let ours = &out[head.pre_skip * case.channels..end * case.channels];

    let theirs = |decoder: &str| {
        let float = ["-request_sample_fmt", "flt"];
        let decoder = ["-c:a", decoder, "-i", "-", "-f", "f64le", "-"];
        numbers(&run(&[&float[..], &decoder].concat(), &file))
    };
    let (libopus, native) = (theirs("libopus"), theirs("opus"));
    Result {
        libopus: difference(ours, &libopus),
        native: difference(ours, &native),
        both: difference(&native, &libopus),
        kinds,
    }
}

fn main() {
    let mut cases = Vec::new();
    let applications = ["voip", "audio", "lowdelay"];
    for channels in [1, 2] {
        for bitrate in [8000, 16000, 32000, 64000, 128000] {
            for application in applications {
                for (rate, length) in [8000, 12000, 16000, 24000]
                    .map(|rate| (rate, "20"))
                    .into_iter()
                    .chain(["2.5", "5", "10", "20", "40", "60", "120"].map(|length| (48000, length)))
                {
                    cases.push(Case { channels, rate, bitrate, application, length, family: None });
                }
            }
        }
    }
    for channels in 3..=8 {
        for each in [12000, 48000] {
            let bitrate = each * channels as u32;
            for application in applications {
                for length in ["10", "20", "60"] {
                    cases.push(Case { channels, rate: 48000, bitrate, application, length, family: None });
                }
            }
            for length in ["20", "120"] {
                cases.push(Case { channels, rate: 48000, bitrate, application: "audio", length, family: Some("255") });
            }
        }
    }
    println!("{} files; level of the differences in dB, at full scale (worst of each row)", cases.len());
    println!("channels  application  kinds  files  with libopus  with FFmpeg's own  between those two");
    // Rows by what plays: speech model, hybrid, or transform.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let result = compare(case);
                    results.lock().unwrap().push((case, result));
                }
            });
        }
    });
    let mut rows = std::collections::BTreeMap::new();
    for (case, result) in results.into_inner().unwrap() {
        let application = case.family.map_or(case.application, |_| "family 255");
        let kinds = String::from_utf8(result.kinds).unwrap();
        let row = rows.entry((case.channels, application, kinds)).or_insert((0, [-400.0f64; 3]));
        row.0 += 1;
        for (worst, new) in row.1.iter_mut().zip([result.libopus, result.native, result.both]) {
            *worst = worst.max(new);
        }
    }
    for ((channels, application, kinds), (files, [libopus, native, both])) in rows {
        println!("{channels:8}  {application:11}  {kinds:5}  {files:5}  {libopus:12.1}  {native:17.1}  {both:17.1}");
    }
}
