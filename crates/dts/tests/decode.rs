//! The sound of each kind of stream, against what was encoded or what FFmpeg
//! makes of it.

mod common;

use common::core::{Core, More};
use common::express::Express;
use common::write::{Asset, Part, pack, substream};
use common::{Decoded, Dice, KEPT, Sound, Stream, difference, hash, kept, made, original};
use sonkore_dts::{Decoder, Error, Header, Packing, dtshd};

const REFERENCES: &[u8] = include_bytes!("data/references.bin");

fn files() -> [(&'static str, &'static [u8]); 3] {
    [
        ("mono.dts", include_bytes!("data/mono.dts")),
        ("stereo.dts", include_bytes!("data/stereo.dts")),
        ("surround.dts", include_bytes!("data/surround.dts")),
    ]
}

fn decode(data: Vec<u8>) -> Decoded {
    let done = Stream::new(data).decode().unwrap();
    assert_eq!(done.failed, 0);
    done
}

/// What FFmpeg's encoder was given comes back, 512 samples later.
#[test]
fn encoded_sound() {
    for ((name, data), (rate, channels, frames, far)) in
        files().into_iter().zip([(8000, 1, 8000, -60.0), (44100, 2, 16000, -39.0), (48000, 6, 9600, -35.0)])
    {
        let done = decode(data.to_vec());
        let info = done.decoder.info().clone();
        assert_eq!((info.rate, info.channels, info.frame, info.kind), (rate, channels, 512, "DTS"));
        assert_eq!((info.bits, info.lossless), (0, false));
        let sound = done.sound.real();
        let (from, to) = (2048 * channels, (frames - 1024) * channels);
        let (mean, _) =
            difference(&sound[from + 512 * channels..to + 512 * channels], &original(rate, channels, frames)[from..to]);
        assert!(mean < far, "{name}: {mean:.1} dB");
    }
}

/// The core with all of its extensions, and Express: written by the tests, and
/// compared with some samples of what FFmpeg makes of them.
#[test]
fn like_ffmpeg() {
    let files = files().into_iter().map(|(name, data)| (name.to_string(), data.to_vec()));
    let streams: Vec<_> = files.chain(made::cores(1)).chain(made::expresses(1)).collect();
    let mut references = REFERENCES.chunks_exact(8 + 4 * KEPT);
    let mut kinds = Vec::new();
    for ((name, data), reference) in streams.into_iter().zip(&mut references) {
        let (sum, reference) = reference.split_first_chunk().unwrap();
        assert_eq!(hash(&data), u64::from_le_bytes(*sum), "{name} is not the stream that was compared");
        let done = decode(data);
        let info = done.decoder.info().clone();
        kinds.push(info.kind);
        let sound = done.sound.real();
        for (i, theirs) in kept(sound.len(), info.channels).zip(common::floats(reference)) {
            // Express puts its bass through a filter that single precision,
            // which is FFmpeg's, is not enough for.
            let bass = info.kind == "DTS Express" && info.channels == 6 && i % 6 == 3;
            let most = if bass { 1e-2 } else { 2e-5 };
            assert!((sound[i] - theirs).abs() < most, "{name}, sample {i}: {} and not {theirs}", sound[i]);
        }
    }
    for kind in ["DTS", "DTS-ES", "DTS 96/24", "DTS-HD HRA", "DTS Express"] {
        assert!(kinds.contains(&kind), "{kind}");
    }
}

/// Master Audio gives the sound that was encoded. That the streams are right,
/// with the core's integers under them, was compared with FFmpeg.
#[test]
fn lossless() {
    let mut sums = REFERENCES.rchunks_exact(8).take(24).map(|sum| u64::from_le_bytes(sum.try_into().unwrap()));
    for made in made::masters(1).into_iter().rev() {
        let name = made.name;
        assert_eq!(hash(&made.data), sums.next().unwrap(), "{name} is not the stream that was compared");
        let done = decode(made.data);
        let info = done.decoder.info().clone();
        assert!(info.lossless && info.kind == "DTS-HD MA" && matches!(info.bits, 16 | 24));
        let sound = done.sound.exact();
        assert_eq!(sound.len(), made.sound.len(), "{name}");
        assert_eq!(sound.len(), 9 * info.frame * info.channels, "{name}");
        let wrong = sound.iter().zip(&made.sound).skip(made.skipped).position(|(a, b)| a != b);
        assert_eq!(wrong, None, "{name}");
    }
}

/// The four ways to pack a frame say the same.
#[test]
fn packings() {
    for (name, data) in files() {
        let stream = Stream::new(data.to_vec());
        let sound = decode(data.to_vec()).sound.real();
        for packing in [Packing::Big, Packing::Little, Packing::Big14, Packing::Little14] {
            let mut packed = Vec::new();
            for packet in stream.packets() {
                let packet = pack(packet, packing);
                let head = Header::parse(&packet[..24]).unwrap();
                assert_eq!((head.packing, head.len, head.extension), (packing, packet.len(), false));
                assert_eq!((head.frames, head.rate), (512, Header::parse(data).unwrap().rate));
                packed.extend(packet);
                // Compact discs have silence after each frame.
                packed.extend([0; 60]);
            }
            assert!(decode(packed).sound.real() == sound, "{name}, {packing:?}");
        }
    }
}

/// A core inside the extension substream has another first word, and is the
/// same in all the rest.
#[test]
fn core_in_the_substream() {
    let core = Core { mode: 9, bass: 2, ..Core::PLAIN };
    let asset = Asset { rate: 12, resolution: 24, channels: 6, mask: 0, duration: 1, sync: None };
    let (mut plain, mut inside) = (Vec::new(), Vec::new());
    let dice = &mut Dice(3);
    for i in 0..6 {
        let (mut frame, _) = core.frame(dice, i > 0);
        frame.resize(frame.len().next_multiple_of(4), 0);
        plain.extend_from_slice(&frame);
        frame[..4].copy_from_slice(&[0x02, 0xb0, 0x92, 0x61]);
        inside.extend(substream(&asset, i % 3 == 0, &[(Part::Core, &frame)]));
    }
    let (plain, inside) = (decode(plain), decode(inside));
    assert_eq!(plain.decoder.info().channels, inside.decoder.info().channels);
    assert!(plain.sound.real() == inside.sound.real());
}

/// The bass of Express at the rates where FFmpeg leaves it out: the first
/// packet, that is the same but for its rate, sounds the same.
#[test]
fn express_bass_at_other_rates() {
    let bass = |rate| {
        let express = Express { rate, limit: 5, mask: 15, mixed: false, bit_rate: 130_000 };
        let done = decode(express.stream(&mut Dice(9), 1, false));
        let sound = done.sound.real();
        assert_eq!(done.decoder.info().channels, 6);
        sound.into_iter().skip(3).step_by(6).collect::<Vec<f64>>()
    };
    let at_48 = bass(12);
    assert!(at_48.iter().any(|x| x.abs() > 1e-4));
    assert!(bass(6) == at_48 && bass(2) == at_48);
}

/// A lossless packet that comes without its lossless part gives the core, and
/// so does one where that is damaged, from the damage on: this stream has
/// checksums in its segments, so a wrong bit is enough.
#[test]
fn core_when_the_rest_is_missing() {
    let made = made::masters(1).into_iter().find(|m| m.name.ends_with(" core low")).unwrap();
    let stream = Stream::new(made.data);
    let packets = stream.packets();
    let core = |packet: &[u8]| Header::parse(packet).unwrap().len.next_multiple_of(4);
    let cores: Vec<u8> = packets.iter().flat_map(|p| p[..core(p)].to_vec()).collect();
    let lossy = decode(cores).sound.real();
    let mut decoder = stream.decoder().unwrap();
    let frame = 512 * 6;
    for (i, packet) in packets.iter().enumerate() {
        let mut out = Vec::new();
        let mut packet = packet.to_vec();
        match i % 3 {
            1 => packet.truncate(core(&packet)),
            // In the second of the two segments.
            2 => {
                let end = packet.len();
                packet[end - 300] ^= 8;
            }
            _ => {}
        }
        assert_eq!(decoder.decode_exact(&packet, &mut out), Ok(512));
        let lossy = &lossy[i * frame..][..frame];
        let near = |out: &[i32], lossy: &[f64]| {
            // The integers of the format have another filter for the bass.
            let mut pairs = out.iter().zip(lossy).enumerate().filter(|(i, _)| i % 6 != 3);
            pairs.all(|(_, (&x, y))| (f64::from(x) / 8388608.0 - y).abs() < 1e-5)
        };
        let whole = &made.sound[i * frame..][..frame];
        match i % 3 {
            1 => assert!(near(&out, lossy), "packet {i}"),
            2 => {
                assert!(out[..frame / 2] == whole[..frame / 2], "packet {i}");
                assert!(near(&out[frame / 2..], &lossy[frame / 2..]), "packet {i}");
            }
            _ => assert!(out == whole, "packet {i}"),
        }
    }
}

/// What the first packets promise stays, whatever comes after.
#[test]
fn channels_that_change() {
    let six = Core { mode: 9, bass: 2, ..Core::PLAIN }.stream(&mut Dice(1), 3);
    let two = Core::PLAIN.stream(&mut Dice(2), 3);
    let one = Core { mode: 0, ..Core::PLAIN }.stream(&mut Dice(2), 3);
    for (first, then) in [(&six, &two), (&two, &six), (&two, &one), (&one, &two)] {
        let first = Stream::new(first.clone());
        let mut decoder = Decoder::new(&first.packets()).unwrap();
        let channels = decoder.info().channels;
        let mut out = Vec::new();
        for packet in Stream::new(then.clone()).packets() {
            assert_eq!(decoder.decode(packet, &mut out), Ok(512));
        }
        assert_eq!(out.len(), 3 * 512 * channels);
        assert!(out.iter().any(|x| x.abs() > 1e-4));
    }
    // At another rate it cannot go on.
    let other = Core { rate: 8, ..Core::PLAIN }.stream(&mut Dice(2), 1);
    let mut decoder = Stream::new(two).decoder().unwrap();
    assert!(matches!(decoder.decode(&other, &mut Vec::new()), Err(Error::Unsupported(_))));
    assert!(decoder.decode_exact(&other, &mut Vec::new()).is_err());
}

/// The headers of extensions tell how long they last.
#[test]
fn extension_headers() {
    let stream = made::masters(1).swap_remove(0);
    let packets = Stream::new(stream.data);
    let head = Header::parse(&packets.packets()[0][..200]).unwrap();
    assert!(head.extension && head.len == packets.ranges[0].len());
    // This one's rate is 44.1 kHz, and its duration counts at 48.
    assert_eq!(head.rate, 44100);
    let core = Stream::new(Core { more: More::XxchApart(2), mode: 9, ..Core::PLAIN }.stream(&mut Dice(1), 2));
    let packet = core.packets()[0];
    let head = Header::parse(packet).unwrap();
    assert!(!head.extension && head.len < packet.len());
    let next = Header::parse(&packet[head.len.next_multiple_of(4)..]).unwrap();
    assert!(next.extension && head.len.next_multiple_of(4) + next.len == packet.len());
    assert_eq!((next.frames, next.rate), (512, 48000));
}

/// The chunks of a `.dtshd` file.
#[test]
fn dtshd_files() {
    let (_, stream) = files()[1];
    let mut file = b"DTSHDHDR\0\0\0\0\0\0\0\x04none".to_vec();
    let mut about = [0; 21];
    about[3..6].copy_from_slice(&44100u32.to_be_bytes()[1..]);
    about[6..10].copy_from_slice(&31u32.to_be_bytes());
    about[10..12].copy_from_slice(&512u16.to_be_bytes());
    about[12..17].copy_from_slice(&15000u64.to_be_bytes()[3..]);
    about[19..21].copy_from_slice(&512u16.to_be_bytes());
    for (tag, data) in [(b"AUPR-HDR", &about[..]), (b"STRMDATA", stream)] {
        file.extend(tag);
        file.extend((data.len() as u64).to_be_bytes());
        file.extend(data);
    }
    let found = dtshd::parse(&file[..100]).unwrap();
    let start = (file.len() - stream.len()) as u64;
    assert_eq!((found.start, found.len), (start, stream.len() as u64));
    assert_eq!((found.rate, found.packets, found.frame), (Some(44100), Some(31), Some(512)));
    assert_eq!((found.frames, found.delay), (Some(15000), Some(512)));
    assert_eq!(dtshd::parse(&file[..30]), None);
    assert_eq!(dtshd::parse(stream), None);
    let Sound::Real(sound) = decode(file).sound else { panic!() };
    assert!(sound == decode(stream.to_vec()).sound.real());
}
