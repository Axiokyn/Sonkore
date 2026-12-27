//! Makes the files of `tests/data` again, with LAME and FFmpeg:
//! `cargo run -p sonkore-mp3 --example data -- crates/mp3/tests/data`

#[path = "../tests/common/mod.rs"]
mod common;

use common::ffmpeg::{ffmpeg, run};
use common::frames::split;
use common::signal::{signal, wav};
use common::writer::{Dice, Kind, Layer3, layer1};
use std::path::PathBuf;

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("the directory to write to"));
    let sound = std::env::temp_dir().join(format!("sonkore-mp3-{}.wav", std::process::id()));
    let write = |name: &str, file: &[u8]| {
        std::fs::write(folder.join(name), file).unwrap();
        let mut frames = split(file);
        if sonkore_mp3::Tag::parse(frames[0]).is_some() {
            frames.remove(0);
        }
        // Only some samples: they are enough to see that they are the same.
        let few: Vec<u8> =
            ffmpeg(&frames).iter().step_by(common::STEP).flat_map(|&x| (x as f32).to_le_bytes()).collect();
        std::fs::write(folder.join(name).with_extension("ref"), few).unwrap();
    };
    let coded: [(&str, u32, usize, f64, &[&str]); 9] = [
        ("joint-44100", 44100, 2, 0.5, &["-b", "128", "-p", "-t"]),
        ("vbr-48000", 48000, 2, 0.5, &["-V", "4"]),
        ("short-32000", 32000, 1, 0.5, &["-b", "96", "--allshort", "-t"]),
        ("free-44100", 44100, 2, 0.3, &["-b", "160", "--freeformat", "-t"]),
        ("joint-22050", 22050, 2, 0.5, &["-b", "64", "-t"]),
        ("mono-8000", 8000, 1, 0.8, &["-b", "24", "-t"]),
        ("high-44100", 44100, 2, 0.4, &["-b", "320"]),
        ("layer2-48000", 48000, 2, 0.3, &["192k"]),
        ("layer2-24000", 24000, 1, 0.5, &["64k"]),
    ];
    for (name, rate, channels, seconds, args) in coded {
        let frames = (seconds * f64::from(rate)) as usize;
        std::fs::write(&sound, wav(rate, channels, &signal(rate, channels, frames))).unwrap();
        let input = sound.to_str().unwrap();
        let file = if name.starts_with("layer2") {
            let args = ["-v", "error", "-i", input, "-c:a", "mp2", "-b:a", args[0], "-f", "mp2", "-"];
            run("/usr/bin/ffmpeg", &args)
        } else {
            // Into a file, or it can't go back to write the tag.
            let output = sound.with_extension("mp3");
            run("/usr/bin/lame", &[&["-S"], args, &[input, output.to_str().unwrap()]].concat());
            let file = std::fs::read(&output).unwrap();
            std::fs::remove_file(&output).unwrap();
            file
        };
        write(&format!("{name}.mp3"), &file);
    }
    std::fs::remove_file(&sound).unwrap();

    let mut dice = Dice(1);
    let mut frames = |count: usize, next: &mut dyn FnMut(&mut Dice) -> Vec<u8>| {
        (0..count).flat_map(|_| next(&mut dice)).collect::<Vec<u8>>()
    };
    write("random-layer1.mp3", &frames(12, &mut |dice| layer1(dice, Kind::Joint)));
    for (name, version, count) in [("mpeg1", 0, 14), ("mpeg2", 1, 14), ("mpeg25", 2, 10)] {
        let mut writer = Layer3::new(version, 0, Kind::Joint);
        write(&format!("random-{name}.mp3"), &frames(count, &mut |dice| writer.frame(dice)));
    }
}
