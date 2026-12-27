//! The sound of small files against FFmpeg's, and against what they were made
//! of. `data/make.sh` makes them.

mod common;

use common::{Stream, db, difference, powers};
use sonkore_aac::{Decoder, Error, Info};

fn whole(name: &str) -> (Info, Vec<f64>) {
    let (decoder, sound, failed) = common::sample(name).decode().unwrap();
    assert_eq!(failed, 0, "{name}");
    (decoder.info().clone(), sound)
}

/// Against one of every 41 samples of FFmpeg's.
fn check(name: &str, skip: usize) -> f64 {
    let path = common::folder().join(name).with_extension("f32");
    let data = std::fs::read(path).unwrap();
    let theirs: Vec<f64> = data.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).collect();
    let (info, sound) = whole(name);
    let ours: Vec<f64> = sound.into_iter().step_by(41).collect();
    assert_eq!(ours.len(), theirs.len(), "{name}");
    let skip = skip * info.frame * info.channels / 41 + 1;
    db(difference(&ours[skip..], &theirs[skip..]).0)
}

#[test]
fn plain_and_ltp_are_as_the_reference() {
    for name in ["pair.aac", "ltp.aac"] {
        let far = check(name, 0);
        assert!(far < -135.0, "{name}: {far:.1} dB");
    }
}

/// The first frame of SBR is not smoothed here, since it starts from nothing;
/// its end is in the second one.
#[test]
fn sbr_and_parametric_stereo_are_as_the_reference() {
    for (name, channels, ps) in [("sbr.aac", 2, false), ("ps.aac", 2, true)] {
        let (info, _) = whole(name);
        assert_eq!((info.channels, info.frame, info.sbr, info.ps), (channels, 2048, true, ps));
        let far = check(name, 2);
        assert!(far < -120.0, "{name}: {far:.1} dB");
    }
}

/// Main starts from what is before it: with the prediction by chance there is
/// no original to look at, but the sound has to be sane.
#[test]
fn main_and_phases_are_sane() {
    for name in ["main.aac", "phases.aac"] {
        let (_, sound) = whole(name);
        let peak = sound.iter().fold(0.0f64, |p, x| p.max(x.abs()));
        assert!((0.1..4.0).contains(&peak), "{name}: {peak}");
    }
}

/// A tone in each channel: each comes out in the place that a WAV has for it.
#[test]
fn channels_are_in_the_order_of_a_wav() {
    for (name, tones) in [
        ("surround.aac", &[300.0, 600.0, 900.0, 60.0, 1500.0, 1800.0][..]),
        ("wide.aac", &[300.0, 600.0, 900.0, 60.0, 1500.0, 1800.0, 2100.0, 2400.0]),
    ] {
        let (info, sound) = whole(name);
        assert_eq!((info.rate, info.channels), (48000, tones.len()));
        for (channel, tone) in tones.iter().enumerate() {
            // Once it has started, and before it ends.
            let sound: Vec<f64> = sound.iter().skip(channel).step_by(tones.len()).copied().collect();
            let powers = powers(sound[4096..14000].iter().copied());
            let at = (tone / 48000.0 * common::SIZE as f64).round() as usize;
            let near: f64 = powers[at.saturating_sub(3)..at + 4].iter().sum();
            let all: f64 = powers.iter().sum();
            // The encoder is up to 1.2 dB away.
            assert!((near - 0.045).abs() < 0.015, "{name}, channel {channel}: {near}");
            assert!((all - near) / near < 1e-3, "{name}, channel {channel}: {all} and not {near}");
        }
    }
}

/// The sound is that of the original, one frame later, which is the delay of
/// the encoder, and with SBR what [`Decoder::delay`] says besides. In the
/// last one the configuration asks for the rate of the core, and not twice.
#[test]
fn delays() {
    let kept = [0x2B, 0x93, 0x88, 0x00];
    for (name, config, rate, delay) in [
        ("one.aac", None, 24000, 0),
        ("pair.aac", None, 22050, 0),
        ("sbr.aac", None, 44100, 962),
        ("sbr.aac", Some(kept), 22050, 481),
    ] {
        let mut stream = common::sample(name);
        stream.config = config.map_or(stream.config, |c| c.to_vec());
        let (decoder, sound, _) = stream.decode().unwrap();
        let info = decoder.info();
        assert_eq!((info.rate, decoder.delay()), (rate, delay));
        let left: Vec<f64> = sound.into_iter().step_by(info.channels).collect();
        let sweep = |n: usize| {
            let t = n as f64 / f64::from(info.rate);
            (std::f64::consts::TAU * (200.0 + 400.0 * t) * t).sin()
        };
        let original: Vec<f64> = (0..12000).map(sweep).collect();
        let fit = |delay: usize| -> f64 { original.iter().zip(&left[delay..]).map(|(x, y)| x * y).sum() };
        let told = info.frame + decoder.delay();
        let best = (told - 40..told + 40).max_by(|&a, &b| fit(a).total_cmp(&fit(b))).unwrap();
        assert_eq!(best, told, "{name}");
    }
}

/// What was promised stays, whatever the packets bring.
#[test]
fn a_packet_without_sbr_keeps_the_rate() {
    let (core, high) = (common::sample("pair.aac"), common::sample("sbr.aac"));
    let mut mixed = high.packets.clone();
    for i in [5, 6, 7, 20, 30, 31] {
        mixed[i] = core.packets[i].clone();
    }
    let mut decoder = high.decoder().unwrap();
    let mut other = high.decoder().unwrap();
    let (mut sound, mut whole) = (Vec::new(), Vec::new());
    for (mixed, high) in mixed.iter().zip(&high.packets) {
        assert_eq!(decoder.decode(mixed, &mut sound), Ok(2048));
        other.decode(high, &mut whole).unwrap();
    }
    // The low half is there all along, and only the high one is missing.
    let size = 2048 * 2;
    let peak = |x: &[f64]| x.iter().fold(0.0f64, |p, x| p.max(x.abs()));
    assert_eq!(sound[..5 * size], whole[..5 * size]);
    assert_ne!(sound[6 * size..7 * size], whole[6 * size..7 * size]);
    assert!(peak(&sound) < 1.5 * peak(&whole));
    // One that starts without it, and is known to bring it.
    let first: Vec<&[u8]> = high.packets.iter().take(4).map(|p| &p[..]).collect();
    let mut decoder = Decoder::new(&high.config, &first).unwrap();
    sound.clear();
    assert_eq!(decoder.decode(&core.packets[0], &mut sound), Ok(2048));
    assert_eq!(sound.len(), size);
}

#[test]
fn a_mono_packet_in_stereo_and_the_other_way_round() {
    let (one, pair) = (common::sample("one.aac"), common::sample("pair.aac"));
    let mut decoder = pair.decoder().unwrap();
    let mut sound = Vec::new();
    for i in 0..30 {
        let packet = if (10..20).contains(&i) { &one.packets[i] } else { &pair.packets[i] };
        assert_eq!(decoder.decode(packet, &mut sound), Ok(1024));
    }
    assert_eq!(sound.len(), 30 * 2048);
    let same = |range: std::ops::Range<usize>| sound[range].as_chunks::<2>().0.iter().all(|[l, r]| l == r);
    assert!(same(11 * 2048..20 * 2048) && !same(0..10 * 2048) && !same(21 * 2048..30 * 2048));
    assert!(sound[11 * 2048..20 * 2048].iter().any(|x| x.abs() > 0.1));

    let mut decoder = one.decoder().unwrap();
    sound.clear();
    for i in 0..30 {
        let packet = if (10..20).contains(&i) { &pair.packets[i] } else { &one.packets[i] };
        assert_eq!(decoder.decode(packet, &mut sound), Ok(1024));
    }
    assert_eq!(sound.len(), 30 * 1024);
    assert!(sound[11 * 1024..20 * 1024].iter().any(|x| x.abs() > 0.1));
}

/// Sound louder than full scale is not clipped, and a file of 16 bits is not
/// what comes out.
#[test]
fn nothing_is_rounded() {
    let (_, sound) = whole("pair.aac");
    let whole = sound.iter().filter(|&&x| (x * 32768.0).fract() == 0.0 && x != 0.0).count();
    assert!(whole < 10);
}

#[test]
fn what_is_not_supported_says_so() {
    let config = |kind: u32, more: u32| {
        // The kind, 44100 Hz and two channels.
        let bits = if kind < 31 { (u64::from(kind) << 59, 5) } else { ((31 << 6 | u64::from(kind - 32)) << 53, 11) };
        let bits = bits.0 | (4 << 3 | 2) << (64 - bits.1 - 8) + 1 | u64::from(more);
        bits.to_be_bytes()
    };
    for kind in [3, 17, 19, 20, 23, 39, 42] {
        assert!(matches!(Decoder::new(&config(kind, 0), &[]), Err(Error::Unsupported(_))), "{kind}");
    }
    assert!(Decoder::new(&[0x12, 0x10], &[]).is_ok());
    assert!(matches!(Decoder::new(&[], &[]), Err(Error::Invalid(_))));
}

/// A stream taken from the middle, as a radio's.
#[test]
fn damage_of_the_config_is_told() {
    let stream = Stream { config: vec![0xFF; 5], packets: Vec::new() };
    assert!(stream.decoder().is_err());
}

/// An ADTS frame may have several packets, one after the other.
#[test]
fn says_where_the_next_packet_starts() {
    for name in ["pair.aac", "ps.aac", "wide.aac"] {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        for two in stream.packets.windows(2) {
            decoder.decode(&two.concat(), &mut Vec::new()).unwrap();
            assert_eq!(decoder.used(), two[0].len(), "{name}");
        }
    }
}
