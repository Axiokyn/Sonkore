//! Going to a place in the stream has to sound the same as playing up to it.

mod common;

use common::{Stream, db, sample};
use sonkore_wma::{Decoder, Index};

/// All the files, by name.
fn all() -> Vec<(String, Stream)> {
    let entries = std::fs::read_dir(common::folder()).unwrap().map(|entry| entry.unwrap().path());
    let mut names: Vec<String> = entries
        .filter(|path| path.extension().is_some_and(|e| e == "wma"))
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(names.len(), 28);
    names.into_iter().map(|name| (name.clone(), sample(&name))).collect()
}

fn index(stream: &Stream) -> Index {
    let mut index = Index::new(&stream.format).unwrap();
    for packet in &stream.packets {
        index.add(packet);
    }
    index.finish();
    index
}

/// Plays from a packet to the end. Returns the first frame that comes out and
/// all the sound from there on.
fn play(decoder: &mut Decoder, stream: &Stream, index: &Index, start: usize) -> (u64, Vec<f64>) {
    let channels = stream.channels();
    let (mut first, mut out) = (None, Vec::new());
    for (number, packet) in stream.packets.iter().enumerate().skip(start) {
        let count = decoder.decode(packet, &mut out).unwrap();
        if count > 0 {
            first = first.or(Some(index.end(number) - count as u64));
            // Nothing is missing once it has started.
            let from = first.unwrap() + (out.len() / channels) as u64;
            assert_eq!(from, index.end(number), "packet {number} after starting from {start}");
        }
    }
    let count = decoder.finish(&mut out);
    let first = first.unwrap_or(index.frames() - count as u64);
    assert_eq!(first + (out.len() / channels) as u64, index.frames(), "from {start}");
    (first, out)
}

#[test]
fn the_index_counts_what_decoding_gives() {
    for (name, stream) in all() {
        let mut index = Index::new(&stream.format).unwrap();
        let (mut decoder, mut out) = (stream.decoder().unwrap(), Vec::new());
        for (i, packet) in stream.packets.iter().enumerate() {
            let count = decoder.decode(packet, &mut out).unwrap();
            assert_eq!(index.add(packet), count, "{name}, packet {i}");
            assert_eq!(index.end(i) as usize, out.len() / stream.channels(), "{name}, packet {i}");
        }
        assert_eq!(decoder.finish(&mut out), index.finish(), "{name}");
        assert_eq!(index.frames() as usize, out.len() / stream.channels(), "{name}");
        assert_eq!(index.packets(), stream.packets.len(), "{name}");
    }
}

/// From every place where the index says to start, the samples are the same
/// ones to the last bit, but for those of the voice.
#[test]
fn from_anywhere_it_is_the_same() {
    let mut places = 0;
    for (name, stream) in all() {
        let index = index(&stream);
        let mut decoder = stream.decoder().unwrap();
        let channels = stream.channels();
        let (first, whole) = play(&mut decoder, &stream, &index, 0);
        assert_eq!(first, 0, "{name}");
        let mut starts = Vec::new();
        let mut worst = 0.0f64;
        // The first frame of each place to start from: the others that share it
        // come after.
        for frame in (0..index.frames()).step_by(16) {
            let start = index.start(frame);
            if starts.contains(&start) {
                continue;
            }
            starts.push(start);
            decoder.reset();
            let (first, sound) = play(&mut decoder, &stream, &index, start);
            assert!(first <= frame, "{name}: {frame} from packet {start} comes late, at {first}");
            let ours = &sound[(frame - first) as usize * channels..];
            let same = &whole[frame as usize * channels..];
            assert_eq!(ours.len(), same.len(), "{name}");
            worst = ours.iter().zip(same).fold(worst, |worst, (a, b)| worst.max((a - b).abs()));
        }
        assert!(starts.is_sorted(), "{name}: {starts:?}");
        places += starts.len();
        let most = if name.starts_with("voice") { 1e-4 } else { 0.0 };
        assert!(worst <= most, "{name}: {:.1} dB", db(worst));
    }
    assert!(places > 100, "{places}");
}

/// From any other packet some frames may be missing, if they lean on what was
/// before, but what comes is not louder than the rest.
#[test]
fn from_any_packet_it_starts_well() {
    for (name, stream) in all() {
        let mut decoder = stream.decoder().unwrap();
        let loudest = |sound: &[f64]| sound.iter().fold(0.0f64, |most, x| most.max(x.abs()));
        let mut counts = Vec::new();
        let mut whole = 0.0;
        for start in 0..stream.packets.len() {
            decoder.reset();
            let mut out = Vec::new();
            for (number, packet) in stream.packets.iter().enumerate().skip(start) {
                let count = decoder.decode(packet, &mut out).unwrap();
                if start == 0 {
                    counts.push(count);
                }
                assert!(count <= counts[number], "{name}, packet {number} from {start}");
            }
            decoder.finish(&mut out);
            if start == 0 {
                whole = loudest(&out);
            }
            let most = loudest(&out);
            assert!(most <= 2.0 * whole, "{name}: {most} and not {whole} from packet {start}");
        }
    }
}

/// Nothing survives a reset, nor the end of the stream.
#[test]
fn a_reset_leaves_it_as_new() {
    for (name, stream) in all() {
        let index = index(&stream);
        let mut decoder = stream.decoder().unwrap();
        let whole = play(&mut decoder, &stream, &index, 0);
        assert!(play(&mut decoder, &stream, &index, 0) == whole, "{name}, after the end");
        for packet in &stream.packets[..stream.packets.len() / 2] {
            decoder.decode(packet, &mut Vec::new()).unwrap();
        }
        decoder.reset();
        assert!(play(&mut decoder, &stream, &index, 0) == whole, "{name}, after a reset");
    }
}
