//! Makes the files of `tests/data` again, with FFmpeg and libvorbis:
//! `cargo run -p sonkore-vorbis --example data -- crates/vorbis/tests/data`

#[path = "../tests/common/mod.rs"]
mod common;

use common::ffmpeg::{ffmpeg, run};
use common::ogg::{self, Stream};
use common::signal::{signal, wav};
use common::writer::{self, For};
use std::path::PathBuf;

fn main() {
    let folder = PathBuf::from(std::env::args().nth(1).expect("the directory to write to"));
    let temp = std::env::temp_dir().join(format!("sonkore-vorbis-{}", std::process::id()));
    let refer = |name: &str, stream: &Stream| {
        let count = stream.decode().0.len();
        std::fs::write(&temp, ogg::write(&stream.packets, |i| 1000 * i as u64)).unwrap();
        // Only some samples: they are enough to see that they are the same.
        let sound = ffmpeg(temp.to_str().unwrap(), count);
        let few: Vec<u8> = sound.iter().step_by(common::STEP).flat_map(|&x| (x as f32).to_le_bytes()).collect();
        std::fs::write(folder.join(format!("{name}.ref")), few).unwrap();
    };
    let coded: [(&str, u32, usize, f64, f64, &[&str]); 8] = [
        ("high-44100", 44100, 2, 0.4, 1.0, &["libvorbis", "-q:a", "10"]),
        ("low-44100", 44100, 2, 0.5, 1.0, &["libvorbis", "-q:a", "-1"]),
        ("loud-32000", 32000, 1, 0.4, 5.0, &["libvorbis", "-q:a", "6"]),
        ("mono-8000", 8000, 1, 0.8, 1.0, &["libvorbis", "-q:a", "3"]),
        ("mono-96000", 96000, 1, 0.2, 1.0, &["libvorbis", "-q:a", "3"]),
        ("six-48000", 48000, 6, 0.3, 1.0, &["libvorbis", "-q:a", "4"]),
        ("eight-22050", 22050, 8, 0.3, 1.0, &["libvorbis", "-q:a", "4"]),
        ("ffmpeg-44100", 44100, 2, 0.4, 1.0, &["vorbis", "-q:a", "3"]),
    ];
    for (name, rate, channels, seconds, gain, way) in coded {
        let mut sound = signal(rate, channels, (seconds * f64::from(rate)) as usize);
        sound.iter_mut().for_each(|x| *x *= gain);
        std::fs::write(&temp, wav(rate, channels, &sound)).unwrap();
        let input = ["-v", "error", "-i", temp.to_str().unwrap(), "-strict", "experimental", "-c:a"];
        let file = run("/usr/bin/ffmpeg", &[&input[..], way, &["-bitexact", "-f", "ogg", "-"]].concat());
        std::fs::write(folder.join(format!("{name}.ogg")), &file).unwrap();
        refer(name, &ogg::read(&file)[0]);
    }
    // The tests write these again themselves.
    for seed in common::SEEDS {
        refer(&format!("random-{seed}"), &writer::stream(seed, common::PACKETS, For::Ffmpeg));
    }
    std::fs::remove_file(&temp).unwrap();
}
