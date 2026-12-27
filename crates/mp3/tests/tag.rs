//! What the first frame says of the file.

mod common;

use common::frames::split;
use sonkore_mp3::{Tag, Toc};

#[test]
fn lame() {
    let file = std::fs::read(format!("{}/tests/data/vbr-48000.mp3", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let frames = split(&file);
    let tag = Tag::parse(frames[0]).unwrap();
    assert_eq!(tag.frames, Some(frames.len() as u64 - 1));
    assert_eq!(tag.bytes, Some(file.len() as u64));
    assert!(tag.encoder.as_ref().unwrap().starts_with("LAME"), "{tag:?}");
    let total = 1152 * (frames.len() as u32 - 1);
    assert_eq!(total - tag.delay.unwrap() - tag.padding.unwrap(), 24000);
    // Near the real places of the frames.
    let len = frames[0].len();
    let mut at = len;
    for (i, frame) in frames.iter().enumerate().skip(1) {
        let place = tag.place(i as u64 - 1, len).unwrap() as f64;
        assert!((place - at as f64).abs() < 0.08 * file.len() as f64, "{i}: {place} and {at}");
        at += frame.len();
    }
    assert!(Tag::parse(frames[1]).is_none());
}

/// Cut anywhere, it says less or nothing.
#[test]
fn cut_short() {
    let file = std::fs::read(format!("{}/tests/data/vbr-48000.mp3", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let whole = Tag::parse(&file[..200]).unwrap();
    for len in 0..200 {
        if let Some(tag) = Tag::parse(&file[..len]) {
            assert!(tag.frames.is_none() || tag.frames == whole.frames);
            assert!(tag.delay.is_none() || tag.delay == whole.delay);
        }
    }
}

#[test]
fn fraunhofer() {
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
    frame.resize(36, 0);
    frame.extend(b"VBRI");
    frame.extend([0, 1, 0x0D, 0xB1, 0, 100]);
    frame.extend(50_000u32.to_be_bytes());
    frame.extend(120u32.to_be_bytes());
    // Three pieces of 40 frames, in pairs of bytes to multiply by 2.
    frame.extend([0, 3, 0, 2, 0, 2, 0, 40]);
    for bytes in [5000u16, 10_000, 9_800] {
        frame.extend(bytes.to_be_bytes());
    }
    frame.resize(417, 0);
    let tag = Tag::parse(&frame).unwrap();
    assert_eq!((tag.frames, tag.bytes, tag.quality, tag.delay), (Some(120), Some(50_000), Some(100), None));
    assert_eq!(tag.toc, Some(Toc::Pieces { frames: 40, bytes: vec![10_000, 20_000, 19_600] }));
    let place = |frame| tag.place(frame, 417);
    assert_eq!(place(0), Some(417));
    assert_eq!(place(60), Some(417 + 10_000 + 10_000));
    assert_eq!(place(120), Some(417 + 49_600));
    assert_eq!(place(u64::MAX), place(120));
}
