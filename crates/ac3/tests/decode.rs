//! The sound of small files and of streams written here against FFmpeg's, and
//! what the decoder promises. `data/make.sh` makes the files.

mod common;

use common::writer::{Chance, Shape, seal};
use common::{STEP, Stream, channel, db, difference, folder, rms, sample};
use sonkore_ac3::{Decoder, Error, Header, Info};

/// One of every so many samples of another decoder.
fn kept(name: &str) -> Vec<f64> {
    let data = std::fs::read(folder().join(format!("{name}.f32"))).unwrap();
    data.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).collect()
}

fn whole(stream: &Stream) -> (Info, Vec<f64>) {
    let (decoder, sound, failed) = stream.decode().unwrap();
    assert_eq!(failed, 0);
    (decoder.info().clone(), sound)
}

fn check(name: &str, sound: &[f64], limit: f64) {
    let ours: Vec<f64> = sound.iter().step_by(STEP).copied().collect();
    let theirs = kept(name);
    assert_eq!(ours.len(), theirs.len(), "{name}");
    let far = db(difference(&ours, &theirs).0);
    assert!(far < limit, "{name}: {far:.1} dB");
}

#[test]
fn encoded_files_are_as_the_reference() {
    for (name, rate, enhanced) in [("pair.ac3", 44100, false), ("pair.eac3", 48000, true)] {
        let (info, sound) = whole(&sample(name));
        assert_eq!(info, Info { rate, channels: 2, frame: 1536, enhanced, bit_rate: 256_000, mask: 3 });
        check(name, &sound, -138.0);
    }
}

/// Blocks with all that the syntax allows. Their exponents are by chance and
/// FFmpeg, that has the coefficients in 24 bits, loses the end of some.
#[test]
fn written_streams_are_as_the_reference() {
    for seed in [0, 4, 5, 12, 15, 24, 28, 31, 37, 39, 49, 50, 51, 53] {
        let (_, packets) = Shape::stream(seed, true);
        let (_, sound, failed) = Stream { packets }.decode().unwrap();
        assert_eq!(failed, 0);
        assert!(rms(&sound) > 0.01);
        check(&seed.to_string(), &sound, -105.0);
    }
}

/// With what FFmpeg does not do as the standard says, or fills with noise:
/// this is what came out when the rest was compared with it.
#[test]
fn hybrid_and_extended_streams_are_as_they_were() {
    for seed in [10, 22, 23, 36] {
        let (shape, packets) = Shape::stream(seed, true);
        assert!(shape.hybrid || shape.extension);
        let (_, sound, failed) = Stream { packets }.decode_with(false, false).unwrap();
        assert_eq!(failed, 0);
        check(&seed.to_string(), &sound, -130.0);
    }
}

/// Also those that FFmpeg lacks: half rates and enhanced coupling.
#[test]
fn all_that_can_be_written_is_decoded() {
    for seed in 0..150 {
        let (shape, packets) = Shape::stream(seed, false);
        let stream = Stream { packets };
        let (info, sound) = whole(&stream);
        let rate = [48000, 44100, 32000][shape.code as usize] >> shape.halved;
        assert_eq!((info.rate, info.channels, info.frame), (rate, shape.channels(), shape.blocks * 256));
        let level = rms(&sound);
        assert!((1e-3..4.0).contains(&level), "{seed}: {level} {shape:?}");
    }
}

/// A tone in each channel: each comes out in the place that a WAV has for it.
#[test]
fn channels_are_in_the_order_of_a_wav() {
    for name in ["five.ac3", "five.eac3"] {
        let (info, sound) = whole(&sample(name));
        assert_eq!((info.channels, info.mask, info.bit_rate), (6, 0x60f, 384_000));
        for (c, tone) in [300.0, 600.0, 900.0, 60.0, 1500.0, 1800.0].into_iter().enumerate() {
            let sound = &channel(&sound, c, 6)[2048..12000];
            let wave = |phase: f64| {
                let turn = std::f64::consts::TAU * tone / 48000.0;
                let part: f64 = sound.iter().enumerate().map(|(i, x)| x * (turn * i as f64 + phase).sin()).sum();
                part * 2.0 / sound.len() as f64
            };
            let level = wave(0.0).hypot(wave(std::f64::consts::FRAC_PI_2));
            assert!((level - 0.3).abs() < 0.01, "{name}, channel {c}: {level}");
            assert!((rms(sound) - 0.3 / 2f64.sqrt()).abs() < 0.01, "{name}, channel {c}: {}", rms(sound));
        }
    }
}

#[test]
fn swapped_bytes_are_the_same_sound() {
    let stream = sample("pair.ac3");
    let mut swapped = stream.packets.clone();
    swapped.iter_mut().flat_map(|p| p.as_chunks_mut::<2>().0).for_each(|word| word.reverse());
    let header = Header::parse(&swapped[0]).unwrap();
    assert_eq!(Header { swapped: false, ..header }, Header::parse(&stream.packets[0]).unwrap());
    assert!(header.swapped);
    assert!(whole(&stream).1 == whole(&Stream { packets: swapped }).1);
}

/// MP4 joins those of less than 6 blocks up to that many.
#[test]
fn several_syncframes_in_a_packet_are_the_same_sound() {
    for (seed, blocks) in [(5, 2), (39, 3), (51, 1)] {
        let (shape, packets) = Shape::stream(seed, true);
        assert_eq!(shape.blocks, blocks);
        let joined: Vec<Vec<u8>> = packets.chunks_exact(6 / blocks).map(|p| p.concat()).collect();
        let count = joined.len() * 1536 * shape.channels();
        let (info, sound) = whole(&Stream { packets: joined });
        assert_eq!(info.frame, 1536);
        assert!(sound[..] == whole(&Stream { packets }).1[..count]);
    }
}

/// AC-3 has a checksum for the first 5/8 of a syncframe: with only the rest
/// damaged, its first blocks are as good as ever, and the others repeat the
/// last of them, each time fainter.
#[test]
fn a_damaged_end_keeps_the_start() {
    let stream = sample("pair.ac3");
    let (_, good) = whole(&stream);
    let mut damaged = stream.packets.clone();
    let at = damaged[9].len() * 7 / 8;
    damaged[9][at] ^= 0x10;
    let (_, sound) = whole(&Stream { packets: damaged.clone() });
    let packet = |sound: &[f64], n: usize| sound[n * 3072..][..3072].to_vec();
    assert!(packet(&good, 8) == packet(&sound, 8) && packet(&good, 11) == packet(&sound, 11));
    let (good, sound) = (packet(&good, 9), packet(&sound, 9));
    let same = good.iter().zip(&sound).take_while(|(a, b)| a == b).count() / 512;
    assert!((2..5).contains(&same), "{same} blocks");
    let levels: Vec<f64> = sound.chunks_exact(512).map(rms).collect();
    assert!(levels[5] < 0.8 * levels[same - 1] && levels[5] > 0.05 * levels[same - 1], "{levels:?}");
    // With the start damaged there is nothing.
    damaged[9][20] ^= 1;
    let mut decoder = stream.decoder().unwrap();
    let mut out = Vec::new();
    assert!(matches!(decoder.decode(&damaged[9], &mut out), Err(Error::Invalid(_))));
    assert!(out.is_empty());
}

/// Without right checksums in any packet, they are not believed.
#[test]
fn wrong_checksums_in_all_of_them_are_let_go() {
    let stream = sample("pair.eac3");
    let mut packets = stream.packets.clone();
    packets.iter_mut().for_each(|p| *p.last_mut().unwrap() ^= 0x55);
    assert!(Decoder::new(&[&packets[0], &packets[1]]).is_err());
    assert!(whole(&Stream { packets }).1 == whole(&stream).1);
}

/// The channels are those of the start. What comes later goes to them, and
/// there is silence where nothing does.
#[test]
fn other_channels_later_keep_the_promise() {
    // 48 kHz both.
    let (five, two) = (sample("five.eac3"), sample("pair.eac3"));
    let mut decoder = five.decoder().unwrap();
    let mut out = Vec::new();
    decoder.decode(&five.packets[0], &mut out).unwrap();
    let start = out.len();
    for packet in &two.packets[..4] {
        decoder.decode(packet, &mut out).unwrap();
    }
    assert_eq!(out.len(), 5 * 1536 * 6);
    let mut alone = Vec::new();
    let mut other = two.decoder().unwrap();
    two.packets[..4].iter().for_each(|p| assert_eq!(other.decode(p, &mut alone), Ok(1536)));
    for c in 0..6 {
        // The first block has the end of the others.
        let sound = &channel(&out[start..], c, 6)[256..];
        if c < 2 {
            assert!(sound == &channel(&alone, c, 2)[256..], "{c}");
        } else {
            assert!(sound.iter().all(|x| *x == 0.0), "{c}");
        }
    }

    // The other way: they are mixed, L with C and Ls at -3 dB.
    let mut decoder = two.decoder().unwrap();
    out.clear();
    five.packets.iter().for_each(|p| assert_eq!(decoder.decode(p, &mut out), Ok(1536)));
    let (_, six) = whole(&five);
    for (c, parts) in [(0, [0, 2, 4]), (1, [1, 2, 5])] {
        let sound = channel(&out, c, 2);
        for (i, x) in sound.iter().enumerate().skip(256) {
            let part = |c: usize| six[i * 6 + c];
            let mix = part(parts[0]) + (part(parts[1]) + part(parts[2])) * std::f64::consts::FRAC_1_SQRT_2;
            assert!((x - mix).abs() < 1e-12, "{c}, {i}: {x} {mix}");
        }
    }
}

/// A substream that leans on another adds channels to it, or takes the place
/// of some.
#[test]
fn dependent_substreams_add_and_replace_channels() {
    let mut chance = Chance::new(9);
    let main = Shape { blocks: 6, ..Shape::enhanced(7, true) };
    // The bits of the map, the first one the highest: L C R Ls Rs, Lc+Rc,
    // Lrs+Rrs, Cs, ...
    let back = Shape { map: Some(0x8000 >> 6), ..Shape::enhanced(2, false) };
    let both = Shape { map: Some(0x8000 >> 3 | 0x8000 >> 4 | 0x8000 >> 6), ..Shape::enhanced(6, false) };
    // A programme of its own, that is not decoded.
    let mut other = Shape::enhanced(2, false).write(&mut chance);
    other[2] |= 1 << 3;
    seal(&mut other, true);
    // (The dependent one, the channels with its sound.)
    for (shape, theirs) in [(&back, &[4, 5][..]), (&both, &[4, 5, 6, 7])] {
        let packets = (0..4).map(|_| [main.silent(&mut chance), shape.write(&mut chance), other.clone()].concat());
        let (info, sound) = whole(&Stream { packets: packets.collect() });
        assert_eq!((info.channels, info.mask, info.frame), (8, 0x63f, 1536));
        for c in 0..8 {
            let level = rms(&channel(&sound, c, 8));
            assert_eq!(level > 1e-3, theirs.contains(&c), "{c}: {level}");
        }
    }
    // And without it, they are silent.
    let first = [main.write(&mut chance), back.write(&mut chance)].concat();
    let mut decoder = Decoder::new(&[&first]).unwrap();
    let mut out = Vec::new();
    decoder.decode(&first, &mut out).unwrap();
    out.clear();
    decoder.decode(&main.write(&mut chance), &mut out).unwrap();
    let levels: Vec<f64> = (0..8).map(|c| rms(&channel(&out, c, 8)[256..])).collect();
    assert!(levels[4] == 0.0 && levels[5] == 0.0 && levels[6] > 1e-3 && levels[7] > 1e-3, "{levels:?}");
}

/// What a stream leaves out for being too faint sounds as noise as strong,
/// and the same one each time.
#[test]
fn noise_is_where_there_are_no_bits() {
    let mut chance = Chance::new(3);
    let shape = Shape { noise: true, coupling: false, ..Shape::plain(2, false) };
    let stream = Stream { packets: vec![shape.silent(&mut chance)] };
    let (_, noisy, _) = stream.decode_with(true, true).unwrap();
    assert!(noisy == stream.decode_with(true, true).unwrap().1);
    assert!(rms(&noisy) > 1e-4);
    assert_eq!(rms(&stream.decode_with(false, true).unwrap().1), 0.0);
}

#[test]
fn what_is_not_a_header() {
    let good = sample("pair.ac3").packets.swap_remove(0);
    assert!(Header::parse(&good[..8]).is_some());
    assert!(Header::parse(&good[..7]).is_none());
    assert!(Header::parse(&good[1..]).is_none());
    for (at, value) in [(4, 0xc0), (4, 38), (5, 17 << 3)] {
        let mut bad = good.clone();
        bad[at] = value;
        assert!(Header::parse(&bad).is_none(), "{at}");
    }
    assert!(Decoder::new(&[]).is_err());
    assert!(Decoder::new(&[&[]]).is_err());
    assert!(Decoder::new(&[&good[..good.len() - 1]]).is_err());
}
