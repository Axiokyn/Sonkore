//! Packets that never came: what is played instead, and what comes after.

mod common;

use common::{NAMES, Stream, db, level, peak};
use sonkore_opus::packet_frames;

/// What to do when a packet is not there.
#[derive(Clone, Copy, Debug)]
enum Then {
    Conceal,
    /// Gives the decoder a damaged one, and puts silence.
    Fail,
}

/// Decodes a stream without some packets, and gives each piece with whether it
/// was lost.
fn decode(stream: &Stream, then: Then, lost: impl Fn(usize) -> bool) -> Vec<(bool, Vec<f64>)> {
    let mut decoder = stream.decoder();
    let mut pieces = Vec::new();
    for (i, (_, packet)) in stream.packets.iter().enumerate() {
        let mut out = Vec::new();
        let frames = packet_frames(packet).unwrap();
        match (lost(i), then) {
            (false, _) => assert_eq!(decoder.decode(packet, &mut out), Ok(frames)),
            (true, Then::Conceal) => assert_eq!(decoder.conceal(frames, &mut out), frames),
            (true, Then::Fail) => {
                assert!(decoder.decode(&[], &mut out).is_err());
                out.resize(frames * stream.head.channels, 0.0);
            }
        }
        assert_eq!(out.len(), frames * stream.head.channels);
        pieces.push((lost(i), out));
    }
    pieces
}

/// No piece may be much louder than it would have been, whether it is made up
/// or comes after.
#[test]
fn no_bursts() {
    for name in NAMES {
        let stream = Stream::read(name);
        let whole = decode(&stream, Then::Conceal, |_| false);
        for then in [Then::Conceal, Then::Fail] {
            let (mut made, mut after) = (-99.0, -99.0);
            for (every, run) in [(5, 1), (7, 1), (13, 1), (9, 4), (11, 3)] {
                let pieces = decode(&stream, then, |i| i % every >= every - run);
                // Compared with the loudest of the pieces around, or -40 dB.
                for (i, (lost, piece)) in pieces.iter().enumerate() {
                    let around = &whole[i.saturating_sub(run + 1)..(i + 2).min(whole.len())];
                    let around = around.iter().map(|(_, x)| level(x.iter().copied())).fold(0.0, f64::max);
                    let over = db(level(piece.iter().copied()) / around.max(0.01));
                    let most: &mut f64 = if *lost { &mut made } else { &mut after };
                    *most = most.max(over);
                }
            }
            println!("{name:16} {then:?}: made up {made:5.1} dB, after it {after:5.1} dB");
            assert!(made < 4.0 && after < 6.0, "{name} {then:?}");
        }
    }
}

/// A loss without end dies out, or stays as the noise there was.
#[test]
fn dies_out() {
    for name in NAMES {
        let stream = Stream::read(name);
        let mut decoder = stream.decoder();
        let mut out = Vec::new();
        for (_, packet) in stream.packets.iter().take(20) {
            decoder.decode(packet, &mut out).unwrap();
        }
        let before = level(out.iter().copied());
        out.clear();
        // Of a length that is not that of any packet.
        assert_eq!(decoder.conceal(96001, &mut out), 96001);
        assert_eq!(out.len(), 96001 * stream.head.channels);
        let end = level(out[out.len() / 2..].iter().copied());
        println!("{name:16} from {:5.1} dB to {:5.1} dB, peak {:.2}", db(before), db(end), peak(&out));
        assert!(end < 0.3 * before && peak(&out) < 2.0, "{name}");
    }
}

#[test]
fn nothing_before() {
    for name in NAMES {
        let stream = Stream::read(name);
        let mut decoder = stream.decoder();
        let mut out = Vec::new();
        decoder.conceal(1000, &mut out);
        assert!(out.iter().all(|&x| x == 0.0), "{name}");
        // And it does not change what comes next.
        out.clear();
        for (_, packet) in &stream.packets {
            decoder.decode(packet, &mut out).unwrap();
        }
        assert!(out == stream.decode(), "{name}");
    }
}
