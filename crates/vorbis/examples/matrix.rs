//! Compares the decoder with FFmpeg's, and in part with libvorbis, in all the
//! shapes that the encoders can write and in some that none does, or in the
//! files given:
//! `cargo run --profile fast -p sonkore-vorbis --example matrix -- [files]`
//!
//! Files of the first encoders, with floors of type 0, are only -107 to
//! -117 dB from FFmpeg: that is its single precision.

#[path = "../tests/common/mod.rs"]
mod common;

use common::compare::{Difference, decibels};
use common::ffmpeg::{ffmpeg, libvorbis, run};
use common::ogg::{self, Stream};
use common::signal::{signal, wav};
use common::writer::{self, For};
use sonkore_vorbis::LOUDEST;
use std::path::PathBuf;
use std::time::Instant;

struct Check {
    /// Where the stream that is compared is written, alone and from 0.
    file: PathBuf,
    count: usize,
    bad: usize,
    /// How many have sound that is refused because of its level.
    loud: usize,
}

impl Check {
    /// Prints how far a stream is from the sound of the others, except for
    /// the random ones that are right.
    fn stream(&mut self, name: &str, stream: &Stream, reader: For, random: bool) {
        self.count += 1;
        let info = match stream.decoder() {
            Ok(decoder) => decoder.info().clone(),
            Err(e) => {
                println!("FAIL {name}: {e}");
                self.bad += 1;
                return;
            }
        };
        let start = Instant::now();
        let (mut found, errors) = stream.decode();
        let spent = start.elapsed().as_secs_f64();
        std::fs::write(&self.file, ogg::write(&stream.packets, |i| 1000 * i as u64)).unwrap();
        let path = self.file.to_str().unwrap();
        let (expected, limit) = match reader {
            For::Ffmpeg => (ffmpeg(path, found.len()), -120.0),
            For::Libvorbis => {
                found.iter_mut().for_each(|x| *x = x.clamp(-1.0, 32767.0 / 32768.0));
                (libvorbis(path, info.channels), -98.0)
            }
        };
        let d = Difference::new(&found, &expected);
        let peak = expected.iter().fold(0.0f64, |peak, x| peak.max(x.abs()));
        // In 16 bits all that can be seen is that it was cut.
        let loudest = if reader == For::Ffmpeg { LOUDEST } else { 0.999 };
        let loud = random && !errors.is_empty() && peak.partial_cmp(&loudest) != Some(std::cmp::Ordering::Less);
        self.loud += usize::from(loud);
        let fine = loud || d.db() < limit && errors.is_empty() && found.len() == expected.len();
        self.bad += usize::from(!fine);
        if random && fine {
            return;
        }
        if let Some(folder) = std::env::var_os("KEEP").filter(|_| !fine) {
            std::fs::copy(&self.file, PathBuf::from(folder).join(name.replace([' ', '/'], "_"))).unwrap();
        }
        let seconds = found.len() as f64 / info.channels as f64 / f64::from(info.rate);
        println!(
            "{} {name}: {:?}, {} packets, {:.0} dB, peak {:.0} dB, level {:.0} dB, {:.0} x{}{}",
            if fine { "PASS" } else { "FAIL" },
            info.blocks,
            stream.packets.len(),
            d.db(),
            decibels(d.peak),
            decibels(d.level),
            seconds / spent,
            if errors.is_empty() { String::new() } else { format!(", errors {:?}", &errors[..errors.len().min(5)]) },
            if found.len() == expected.len() { "" } else { ", not as long" },
        );
    }

    fn files(&mut self, name: &str, file: &[u8]) {
        for (i, stream) in ogg::read(file).iter().enumerate().filter(|(_, stream)| stream.packets.len() > 4) {
            self.stream(
                &format!("{name}{}", if i > 0 { format!(" {i}") } else { String::new() }),
                stream,
                For::Ffmpeg,
                false,
            );
        }
    }

    fn random(&mut self, seeds: u64, reader: For) {
        for seed in 0..seeds {
            self.stream(&format!("random {seed}"), &writer::stream(seed, 20, reader), reader, true);
        }
        println!("{seeds} random streams for {reader:?}: {} failed so far, {} too loud", self.bad, self.loud);
    }
}

fn main() {
    let folder = std::env::temp_dir().join(format!("sonkore-vorbis-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut check = Check { file: folder.join("one.ogg"), count: 0, bad: 0, loud: 0 };
    let given: Vec<String> = std::env::args().skip(1).collect();
    for path in &given {
        check.files(path, &std::fs::read(path).unwrap());
    }
    if given.is_empty() {
        let sound = folder.join("sound.wav");
        let sound = sound.to_str().unwrap();
        let mut encode = |rate: u32, channels: usize, seconds: usize, ways: &[&[&str]]| {
            std::fs::write(sound, wav(rate, channels, &signal(rate, channels, seconds * rate as usize))).unwrap();
            for way in ways {
                let input = ["-v", "error", "-i", sound, "-strict", "experimental", "-c:a"];
                let file = run("/usr/bin/ffmpeg", &[&input[..], way, &["-f", "ogg", "-"]].concat());
                check.files(&format!("{rate} Hz {channels} ch {}", way.join(" ")), &file);
            }
        };
        let some = |quality| ["libvorbis", "-q:a", quality];
        for rate in [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 88200, 96000, 192_000] {
            for channels in [1, 2] {
                encode(rate, channels, 4, &[&some("-1"), &some("3"), &some("6"), &some("10")]);
            }
            encode(rate, 2, 4, &[&["vorbis", "-q:a", "1"], &["vorbis", "-q:a", "10"]]);
        }
        for channels in 3..=8 {
            for rate in [16000, 44100, 48000] {
                encode(rate, channels, 2, &[&some("-1"), &some("4"), &some("10")]);
            }
        }
        encode(
            44100,
            2,
            4,
            &[&["libvorbis", "-b:a", "64k"], &["libvorbis", "-b:a", "128k", "-minrate", "128k", "-maxrate", "128k"]],
        );
        check.random(150, For::Ffmpeg);
        check.random(150, For::Libvorbis);
    }
    std::fs::remove_dir_all(&folder).unwrap();
    println!("{} compared, {} failed", check.count, check.bad);
    std::process::exit(i32::from(check.bad > 0));
}
