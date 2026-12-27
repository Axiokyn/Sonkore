//! The streams made here: one of each kind, always the same.

use super::Dice;
use super::core::{Core, More};
use super::express::Express;
use super::master::{Low, Master};

/// Names and bytes.
pub fn cores(seed: u64) -> Vec<(String, Vec<u8>)> {
    let plain = Core::PLAIN;
    let mut list = Vec::new();
    let names = ["mono", "dual", "stereo", "sum", "matrix", "3.0", "2.1 back", "3.1 back", "4.0", "5.0"];
    for (mode, name) in names.into_iter().enumerate() {
        list.push((name, Core { mode, blocks: 8 + 8 * (mode % 4), ..plain }));
        let bass = 1 + mode as u32 % 2;
        let odd = mode % 2 == 1;
        let extra =
            Core { mode, bass, perfect: odd, extras: true, open: !odd, joint: mode > 0, difference: odd, ..plain };
        list.push((name, extra));
    }
    let six = Core { mode: 9, bass: 2, ..plain };
    list.push(("long", Core { mode: 2, blocks: 128, ..plain }));
    list.push(("xch", Core { more: More::Xch, ..six }));
    list.push(("xch perfect", Core { more: More::Xch, extras: true, perfect: true, joint: true, ..six }));
    list.push(("xxch 2", Core { more: More::Xxch(2), ..six }));
    list.push(("xxch 1", Core { more: More::Xxch(1), extras: true, mode: 8, ..six }));
    list.push(("xxch apart", Core { more: More::XxchApart(2), joint: true, ..six }));
    list.push(("x96", Core { x96: true, mode: 2, ..plain }));
    list.push(("x96 5.1", Core { x96: true, extras: true, joint: true, ..six }));
    list.push(("x96 apart", Core { x96_apart: true, joint: true, ..six }));
    list.push(("xbr", Core { xbr: true, ..six }));
    list.push(("xbr extras", Core { xbr: true, extras: true, ..six }));
    list.push(("xbr xxch x96", Core { xbr: true, more: More::XxchApart(2), x96_apart: true, ..six }));
    list.push(("xbr xch", Core { xbr: true, more: More::Xch, ..six }));
    let made = |(i, (name, core)): (usize, (&str, Core))| {
        (format!("core {i} {name}"), core.stream(&mut Dice(seed * 1000 + i as u64 + 1), 12))
    };
    list.into_iter().enumerate().map(made).collect()
}

pub fn expresses(seed: u64) -> Vec<(String, Vec<u8>)> {
    let mut list = Vec::new();
    for rate in [12, 6, 2, 11, 5, 1, 10, 0] {
        for (limit, mask, mixed) in
            [(5, 2, false), (2, 7, false), (4, 6, false), (5, 1, false), (5, 15, false), (2, 5, false), (5, 7, true)]
        {
            // There have to be 8 subbands left.
            let doubled = match rate {
                2 | 6 | 12 => 2,
                1 | 5 | 11 => 1,
                _ => 0,
            };
            if limit == 4 && doubled < 2 || limit == 2 && doubled < 1 {
                continue;
            }
            // FFmpeg leaves the bass out at these two rates.
            if mask & 8 != 0 && [2, 6].contains(&rate) {
                continue;
            }
            let express = Express { rate, limit, mask, mixed, bit_rate: 40000 + 90000 * u32::from(mask & 1) };
            let dice = &mut Dice(seed * 1000 + list.len() as u64 + 1);
            let mix = if mixed { " mixed" } else { "" };
            list.push((format!("express {rate} {limit} {mask}{mix}"), express.stream(dice, 12, false)));
        }
    }
    list
}

/// A lossless one.
pub struct Made {
    pub name: String,
    pub data: Vec<u8>,
    /// What it has to give.
    pub sound: Vec<i32>,
    /// Samples at the start that are the core's instead: with several sets of
    /// channels, its first packet has nothing to filter it with.
    pub skipped: usize,
}

pub fn masters(seed: u64) -> Vec<Made> {
    const FIVE: u32 = 0b11_1111;
    let plain = Master::PLAIN;
    let core = Core { mode: 9, bass: 2, ..Core::PLAIN };
    let low = Low::Apart;
    let list = [
        ("stereo 16", Master { rate: 44100, bits: 16, storage: 16, sets: &[0], ..plain }),
        ("mono", Master { sets: &[1], segments: 3, segment: 6, ..plain }),
        ("16 apart", Master { bits: 16, storage: 16, low, segments: 2, segment: 7, ..plain }),
        ("18 of 20", Master { bits: 18, storage: 20, low, checksums: 1, ..plain }),
        ("20 of 24", Master { bits: 20, sets: &[0b111], low: Low::Fixed, checksums: 2, ..plain }),
        ("two sets", Master { sets: &[FIVE, 0x180], low, ..plain }),
        ("two sets mixed", Master { sets: &[FIVE, 0x600], mixed: true, low, ..plain }),
        ("three sets mixed", Master { sets: &[6, 0x39, 0x180], mixed: true, segments: 0, segment: 9, ..plain }),
        ("four sets mixed", Master { sets: &[6, 0x21, 0x18, 0x180], mixed: true, low, ..plain }),
        ("smooth", Master { sets: &[FIVE], smooth: true, segments: 2, segment: 7, ..plain }),
        ("96", Master { rate: 96000, sets: &[0b11111], segments: 1, segment: 9, low, ..plain }),
        ("192", Master { rate: 192000, segments: 2, segment: 8, checksums: 3, low, ..plain }),
        ("176.4 smooth", Master { rate: 176400, segments: 1, segment: 9, smooth: true, ..plain }),
        ("192 mixed", Master { rate: 192000, sets: &[FIVE, 0x180], mixed: true, segments: 2, low, ..plain }),
        ("core stereo", Master { bits: 16, storage: 16, core: Some(Core::PLAIN), low, ..plain }),
        ("core", Master { sets: &[FIVE], core: Some(Core { extras: true, open: true, ..core }), ..plain }),
        ("core low", Master { sets: &[FIVE], core: Some(core), low, checksums: 2, ..plain }),
        ("core sets", Master { sets: &[FIVE, 0x600], core: Some(core), low, ..plain }),
        ("core mixed", Master { sets: &[FIVE, 0x180], core: Some(core), mixed: true, low, ..plain }),
        ("core xch", Master { sets: &[0b111_1111], core: Some(Core { more: More::Xch, ..core }), ..plain }),
        ("core smooth", Master { sets: &[FIVE], core: Some(core), smooth: true, low, ..plain }),
        ("core 96", Master { rate: 96000, sets: &[FIVE], core: Some(core), segments: 2, low, ..plain }),
        ("core x96", Master { rate: 96000, core: Some(Core { x96: true, ..Core::PLAIN }), segments: 2, low, ..plain }),
        ("core 192", Master { rate: 192000, sets: &[FIVE], core: Some(core), segments: 2, low, ..plain }),
    ];
    const PACKETS: usize = 9;
    let made = |(i, (name, master)): (usize, (&str, Master))| {
        let (data, sound) = master.stream(&mut Dice(seed * 1000 + i as u64 + 1), PACKETS);
        let skipped = if master.core.is_some() && master.sets.len() > 1 { sound.len() / PACKETS } else { 0 };
        Made { name: format!("master {i} {name}"), data, sound, skipped }
    };
    list.into_iter().enumerate().map(made).collect()
}
