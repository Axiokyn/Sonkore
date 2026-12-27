//! An encoder, only for the tests: there is none for Linux to make files with.

use std::collections::HashMap;
use std::f64::consts::TAU;

use crate::sv8::CHOICES;
use crate::tables::*;
use crate::*;

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    len: usize,
}

impl Writer {
    fn put(&mut self, value: u32, n: u32) {
        for bit in (0..n).rev() {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            self.bytes[self.len / 8] |= ((value >> bit & 1) as u8) << (7 - self.len % 8);
            self.len += 1;
        }
    }

    fn append(&mut self, other: &Writer) {
        (0..other.len).for_each(|i| self.put(u32::from(other.bytes[i / 8] >> (7 - i % 8) & 1), 1));
    }

    fn code(&mut self, book: &Codebook, value: i32) {
        let &(code, len) = book.get(&value).unwrap_or_else(|| panic!("{value} has a code"));
        self.put(code, len);
    }

    fn one_of(&mut self, value: u32, count: u32) {
        if count > 1 {
            let len = 32 - (count - 1).leading_zeros();
            let short = ((1u64 << len) - u64::from(count)) as u32;
            if value < short { self.put(value, len - 1) } else { self.put(value + short, len) }
        }
    }
}

type Codebook = HashMap<i32, (u32, u32)>;

fn in_order(codes: impl Iterator<Item = (i16, u8)>) -> Codebook {
    let mut next = 0u32;
    codes
        .map(|(value, len)| {
            let code = next >> (16 - len);
            next += 1 << (16 - len);
            (value.into(), (code, len.into()))
        })
        .collect()
}

fn seven(codes: &[(i8, u8)]) -> Codebook {
    in_order(codes.iter().map(|&(value, len)| (value.into(), len)))
}

fn eight(codes: &Codes) -> Codebook {
    let lengths = (1..=16u8).rev().flat_map(|len| vec![len; codes.counts[usize::from(len) - 1].into()]);
    in_order(codes.values.iter().copied().zip(lengths))
}

/// A frame of bands and their samples, in whole steps.
#[derive(Clone)]
pub struct Plan {
    pub(crate) bands: Vec<Band>,
    pub steps: Vec<[[i32; 36]; 2]>,
}

/// The bits of a frame of SV7, without its length. `book`: which of the two
/// books of samples.
fn frame7(plan: &Plan, config: &Config, last: &mut [[i32; 32]; 2], book: usize) -> Writer {
    let mut w = Writer::default();
    let (sharing, scale, precision) = (seven(SHARING_7), seven(SCALE_7), seven(PRECISION_7));
    let none = Band::default();
    let mut below = [0; 2];
    for i in 0..config.bands {
        let band = plan.bands.get(i).unwrap_or(&none);
        for ch in 0..2 {
            let p = band.precision[ch];
            let change = p - below[ch];
            if i == 0 {
                w.put(p as u32, 4);
            } else if change != 4 && precision.contains_key(&change) {
                w.code(&precision, change);
            } else {
                w.code(&precision, 4);
                w.put(p as u32, 4);
            }
            below[ch] = p;
        }
        if band.precision != [0; 2] && config.mid_side {
            w.put(band.mid_side.into(), 1);
        }
    }
    let said = |i: usize, ch: usize| plan.bands[i].precision[ch] != 0;
    let all: Vec<(usize, usize)> = (0..plan.bands.len()).flat_map(|i| [(i, 0), (i, 1)]).collect();
    for &(i, ch) in all.iter().filter(|&&(i, ch)| said(i, ch)) {
        w.code(&sharing, plan.bands[i].sharing[ch].into());
    }
    for &(i, ch) in all.iter().filter(|&&(i, ch)| said(i, ch)) {
        let band = &plan.bands[i];
        for (third, number) in band.scales[ch].into_iter().enumerate() {
            if third == 1 && band.sharing[ch] & 2 != 0 || third == 2 && band.sharing[ch] & 1 != 0 {
                continue;
            }
            let change = number - last[ch][i];
            if change != 8 && scale.contains_key(&change) {
                w.code(&scale, change);
            } else {
                w.code(&scale, 8);
                w.put(number as u32, 6);
            }
            last[ch][i] = number;
        }
    }
    for &(i, ch) in &all {
        let steps = &plan.steps[i][ch];
        let p = plan.bands[i].precision[ch];
        if (1..=7).contains(&p) {
            w.put(book as u32, 1);
        }
        match p {
            0 | -1 => {}
            1 | 2 => {
                let (many, levels) = if p == 1 { (3, 3) } else { (2, 5) };
                let book = seven(SAMPLES_7[p as usize - 1][book]);
                for some in steps.chunks(many) {
                    w.code(&book, some.iter().rev().fold(0, |v, s| v * levels + s + levels / 2));
                }
            }
            3..=7 => {
                let book = seven(SAMPLES_7[p as usize - 1][book]);
                steps.iter().for_each(|&s| w.code(&book, s));
            }
            _ => steps.iter().for_each(|&s| w.put((s + (1 << (p - 2)) - 1) as u32, p as u32 - 1)),
        }
    }
    w
}

fn mask(w: &mut Writer, mask: u32, size: u32) {
    let count = mask.count_ones();
    if count == 0 || count == size {
        return;
    }
    let mask = if 2 * count > size { !mask & (!0 >> (32 - size)) } else { mask };
    let few = mask.count_ones() as usize;
    let mut left = few;
    let mut code = 0;
    for n in (0..size).rev().filter(|n| mask >> n & 1 != 0) {
        code += CHOICES[left][n as usize];
        left -= 1;
    }
    w.one_of(code, CHOICES[few][size as usize]);
}

/// A packet of SV8.
fn packet8(plans: &[Plan], config: &Config) -> Vec<u8> {
    let mut w = Writer::default();
    let bands = eight(&BANDS_8);
    let both = |books: [Codes; 2]| books.each_ref().map(eight);
    let (sharing, scale, precision) = (both(SHARING_8), both(SCALE_8), both(PRECISION_8));
    let (threes, twos) = (both(THREES_8), both(TWOS_8));
    let samples = SAMPLES_8.each_ref().map(|four| four.each_ref().map(eight));
    let (ones, high) = (eight(&ONES_8), eight(&HIGH_8));
    let mut before: Option<usize> = None;
    let mut last = [[None; 32]; 2];
    for plan in plans {
        let count = plan.bands.len();
        match before {
            None => w.one_of(count as u32, config.bands as u32 + 2),
            Some(before) => w.code(&bands, (count as i32 - before as i32).rem_euclid(33)),
        }
        before = Some(count);
        let mut above = [0; 2];
        for band in plan.bands.iter().rev() {
            for (&p, above) in band.precision.iter().zip(&mut above) {
                w.code(&precision[usize::from(*above > 2)], (p - *above).rem_euclid(17));
                *above = p;
            }
        }
        if config.mid_side {
            let with_sound: Vec<bool> =
                plan.bands.iter().filter(|b| b.precision != [0; 2]).map(|b| b.mid_side).collect();
            let bits = with_sound.iter().fold(0u32, |m, &b| m << 1 | u32::from(b));
            w.one_of(bits.count_ones(), with_sound.len() as u32 + 1);
            mask(&mut w, bits, with_sound.len() as u32);
        }
        for band in &plan.bands {
            let [a, b] = band.sharing.map(i32::from);
            match band.precision {
                [0, 0] => {}
                [_, 0] => w.code(&sharing[0], a),
                [0, _] => w.code(&sharing[0], b),
                _ => w.code(&sharing[1], a << 2 | b),
            }
        }
        for (i, band) in plan.bands.iter().enumerate() {
            for ch in (0..2).filter(|&ch| band.precision[ch] != 0) {
                for (third, number) in band.scales[ch].into_iter().enumerate() {
                    if third == 1 && band.sharing[ch] & 2 != 0 || third == 2 && band.sharing[ch] & 1 != 0 {
                        continue;
                    }
                    let Some(old) = last[ch][i].replace(number) else {
                        w.put((number + 6) as u32, 7);
                        continue;
                    };
                    let change = (number - old + 31).rem_euclid(128);
                    let (book, long) = if third == 0 { (&scale[1], 64) } else { (&scale[0], 31) };
                    if change != long && book.contains_key(&change) {
                        w.code(book, change);
                    } else {
                        w.code(book, long);
                        w.put(change as u32 - 64, 6);
                    }
                }
            }
        }
        for (band, steps) in plan.bands.iter().zip(&plan.steps) {
            for (&p, steps) in band.precision.iter().zip(steps) {
                match p {
                    0 | -1 => {}
                    1 => {
                        for half in steps.chunks(18) {
                            let bits = half.iter().fold(0u32, |m, &s| m << 1 | u32::from(s != 0));
                            w.code(&ones, bits.count_ones() as i32);
                            mask(&mut w, bits, 18);
                            half.iter().filter(|&&s| s != 0).for_each(|&s| w.put((s > 0).into(), 1));
                        }
                    }
                    2 => {
                        let mut loud = 6;
                        for some in steps.chunks(3) {
                            w.code(&threes[usize::from(loud > 3)], some.iter().rev().fold(0, |v, s| v * 5 + s + 2));
                            loud = (loud >> 1) + some.iter().map(|s| s.abs()).sum::<i32>();
                        }
                    }
                    3 | 4 => {
                        steps.chunks(2).for_each(|two| w.code(&twos[p as usize - 3], two[1] << 4 | two[0] & 15));
                    }
                    5..=8 => {
                        let quiet = [1, 3, 4, 8][p as usize - 5];
                        let mut loud = 2 * quiet;
                        for &s in steps {
                            w.code(&samples[usize::from(loud > quiet)][p as usize - 5], s);
                            loud = (loud >> 1) + s.abs();
                        }
                    }
                    _ => {
                        let low = p as u32 - 9;
                        for &s in steps {
                            let s = s + (1 << (p - 2)) - 1;
                            w.code(&high, s >> low);
                            w.put(s as u32 & ((1 << low) - 1), low);
                        }
                    }
                }
            }
        }
    }
    w.bytes
}

/// A whole file of SV7: `length` frames of sound are to be heard.
fn file7(plans: &[Plan], config: &Config, length: usize) -> Vec<u8> {
    let counted = length.div_ceil(FRAME);
    let mut w = Writer::default();
    w.put(0, 1);
    w.put(config.mid_side.into(), 1);
    w.put(config.bands as u32 - 1, 6);
    w.put(10 << 2, 6);
    w.put(0, 18);
    w.put(0, 32);
    w.put(0, 32);
    w.put(1, 1);
    w.put((length - (counted - 1) * FRAME) as u32 % 1152, 11);
    w.put(0, 20);
    w.put(115, 8);
    let mut last = [[0; 32]; 2];
    for (i, plan) in plans.iter().enumerate() {
        if i == counted {
            w.put((length - (counted - 1) * FRAME) as u32 % 1152, 11);
        }
        let frame = frame7(plan, config, &mut last, i % 2);
        w.put(frame.len as u32, 20);
        w.append(&frame);
    }
    w.bytes.resize(w.bytes.len().next_multiple_of(4), 0);
    w.bytes.as_chunks_mut::<4>().0.iter_mut().for_each(|word| word.reverse());
    let mut file = b"MP+\x07".to_vec();
    file.extend((counted as u32).to_le_bytes());
    file.extend(w.bytes);
    file
}

fn varlen(value: u64) -> Vec<u8> {
    let mut bytes = vec![(value & 127) as u8];
    let mut rest = value >> 7;
    while rest > 0 {
        bytes.insert(0, (rest & 127) as u8 | 128);
        rest >>= 7;
    }
    bytes
}

fn chunk(name: &[u8; 2], body: &[u8]) -> Vec<u8> {
    let mut size = varlen(0);
    while varlen((2 + size.len() + body.len()) as u64).len() != size.len() {
        size.push(0);
    }
    [name.as_slice(), &varlen((2 + size.len() + body.len()) as u64), body].concat()
}

/// A whole file of SV8, of which the first `silence` frames are not to be
/// heard; with a table of where its packets are.
fn file8(plans: &[Plan], config: &Config, length: usize, silence: usize) -> Vec<u8> {
    let Version::Eight(unit) = config.version else { panic!("a file of SV8") };
    let power = unit.trailing_zeros() as u8 / 2;
    let rate = RATES.iter().position(|&r| r == config.rate).unwrap() as u8;
    let head = [
        &[0x12, 0x34, 0x56, 0x78, 8][..],
        &varlen((length + silence) as u64),
        &varlen(silence as u64),
        &[
            rate << 5 | (config.bands - 1) as u8,
            (config.channels as u8 - 1) << 4 | u8::from(config.mid_side) << 3 | power,
        ],
    ]
    .concat();
    let mut file = b"MPCK".to_vec();
    file.extend(chunk(b"SH", &head));
    file.extend(chunk(b"RG", &[1, 0, 0, 0, 0, 0, 0, 0, 0]));
    let packets: Vec<Vec<u8>> = plans.chunks(unit).map(|plans| chunk(b"AP", &packet8(plans, config))).collect();
    let mut at = file.len() + 6;
    let sound: usize = packets.iter().map(Vec::len).sum();
    let offset = varlen((6 + sound) as u64);
    // (Always six bytes long.)
    let padded = [vec![128; 3 - offset.len()], offset].concat();
    file.extend(chunk(b"SO", &padded));
    let mut places = Vec::new();
    for packet in &packets {
        places.push(at as i64);
        at += packet.len();
    }
    let mut w = Writer::default();
    varlen(places.len() as u64).into_iter().for_each(|b| w.put(b.into(), 8));
    w.put(0, 4);
    for (i, &place) in places.iter().enumerate() {
        if i < 2 {
            varlen(place as u64).into_iter().for_each(|b| w.put(b.into(), 8));
        } else {
            let change = place - 2 * places[i - 1] + places[i - 2];
            let code = (change.unsigned_abs() << 1 | u64::from(change < 0)) as u32;
            (0..code >> 12).for_each(|_| w.put(0, 1));
            w.put(1, 1);
            w.put(code & 0xfff, 12);
        }
    }
    file.extend(packets.concat());
    file.extend(chunk(b"ST", &w.bytes));
    file.extend(chunk(b"SE", &[]));
    file
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: i32) -> i32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as i32
    }
}

/// Any frame that the format can have, up to precision `most`.
fn anything(random: &mut Random, bands: usize, most: i32) -> Plan {
    let mut plan = Plan { bands: Vec::new(), steps: Vec::new() };
    for i in 0..bands {
        let mut band = Band { mid_side: random.below(2) == 0, ..Band::default() };
        let mut steps = [[0; 36]; 2];
        for ch in 0..2 {
            // (The last band has sound, or it would not be counted.)
            let p = if i + 1 == bands { 1 + random.below(most) } else { random.below(most + 2).max(1) - 1 };
            band.precision[ch] = p;
            if p == 0 {
                continue;
            }
            band.sharing[ch] = random.below(4) as u8;
            let first = random.below(60);
            let second = if band.sharing[ch] & 2 != 0 { first } else { (first + random.below(20) - 10).clamp(0, 63) };
            let third = if band.sharing[ch] & 1 != 0 { second } else { random.below(64) };
            band.scales[ch] = [first, second, third];
            // (One that is the same has to be said to be: SV8 has no other way.)
            band.sharing[ch] = u8::from(first == second) << 1 | u8::from(second == third);
            let top = if p < 5 { p } else { (1 << (p - 2)) - 1 };
            // (Quiet and loud ones, for all the books.)
            let top = if random.below(2) == 0 { top } else { top.min(1) };
            steps[ch] = std::array::from_fn(|_| random.below(2 * top + 1) - top);
        }
        band.mid_side &= band.precision != [0; 2];
        plan.bands.push(band);
        plan.steps.push(steps);
    }
    plan
}

fn same(plan: &Plan, count: usize, bands: &[Band; 32], steps: &[Steps; 32]) {
    assert_eq!(count, plan.bands.len());
    for (i, band) in plan.bands.iter().enumerate() {
        assert_eq!((band.precision, band.mid_side), (bands[i].precision, bands[i].mid_side));
        for ch in (0..2).filter(|&ch| band.precision[ch] != 0) {
            assert_eq!(band.scales[ch], bands[i].scales[ch]);
            assert_eq!(plan.steps[i][ch].map(f64::from), steps[i][ch], "precision {}", band.precision[ch]);
        }
    }
}

#[test]
fn every_frame_of_sv7_comes_back() {
    let mut random = Random(7);
    let config = Config { version: Version::Seven, rate: 44_100, bands: 32, mid_side: true, channels: 2 };
    let mut last = [[0; 32]; 2];
    let mut scales = Scales::default();
    let (mut bands, mut steps) = ([Band::default(); 32], [[[0.0; 36]; 2]; 32]);
    for i in 0..400 {
        let bands_now = random.below(33) as usize;
        let plan = anything(&mut random, bands_now, 15);
        let written = frame7(&plan, &config, &mut last, i % 2);
        let mut bits = bits::Bits::new(&written.bytes, 0);
        let mut followed = scales;
        followed.follow(&config, &Frame { data: &written.bytes, skip: 0, len: written.len });
        let count = sv7::side(&mut bits, &config, &mut scales, &mut bands).unwrap();
        assert_eq!(scales, followed);
        sv7::samples(&mut bits, &bands[..count], &mut steps, &mut Noise(1));
        assert_eq!(bits.pos, written.len);
        same(&plan, count, &bands, &steps);
    }
}

#[test]
fn every_packet_of_sv8_comes_back() {
    let mut random = Random(8);
    let config = Config { version: Version::Eight(16), rate: 44_100, bands: 31, mid_side: true, channels: 2 };
    let (mut bands, mut steps) = ([Band::default(); 32], [[[0.0; 36]; 2]; 32]);
    for _ in 0..40 {
        let plans: Vec<Plan> = (0..16)
            .map(|_| {
                let bands_now = random.below(33) as usize;
                anything(&mut random, bands_now, 15)
            })
            .collect();
        let written = packet8(&plans, &config);
        let mut bits = bits::Bits::new(&written, 0);
        let mut state = sv8::State::default();
        for plan in &plans {
            let count = sv8::frame(&mut bits, &config, &mut state, &mut bands, &mut steps, &mut Noise(1)).unwrap();
            same(plan, count, &bands, &steps);
        }
        assert_eq!(bits.pos.div_ceil(8), written.len());
    }
}

/// The filter bank the other way: what gives `sound` back, `DELAY` later.
fn analysis(sound: impl Fn(i64) -> f64, rows: usize) -> Vec<[f64; 32]> {
    let cosines = &*COSINES;
    let answers: Vec<Vec<f64>> = (0..32)
        .map(|k| {
            let mut bank = Synthesis::new();
            let mut answer = vec![0.0; 512];
            for (i, out) in answer.chunks_mut(32).enumerate() {
                let mut band = [0.0; 32];
                band[k] = if i == 0 { 1.0 / 32.0 } else { 0.0 };
                bank.run(cosines, &band, out, 1);
            }
            answer
        })
        .collect();
    (0..rows)
        .map(|row| {
            let x: Vec<f64> = (0..512).map(|n| sound(32 * row as i64 + n - DELAY as i64)).collect();
            std::array::from_fn(|k| answers[k].iter().zip(&x).map(|(a, x)| a * x).sum())
        })
        .collect()
}

/// Two channels of sound as frames. The precisions go through all of those
/// from `finest` up, one after another.
fn plans(sound: impl Fn(i64, usize) -> f64, count: usize, bands: usize, finest: i32) -> Vec<Plan> {
    let rows = [0, 1].map(|ch| analysis(|i| sound(i, ch), count * 36));
    (0..count)
        .map(|f| {
            let mut plan = Plan { bands: Vec::new(), steps: Vec::new() };
            for i in 0..bands {
                let mid_side = (f + i) % 3 == 0;
                let value = |ch: usize, j: usize| {
                    let [l, r] = [0, 1].map(|ch| rows[ch][36 * f + j][i]);
                    if !mid_side { [l, r][ch] } else { (if ch == 0 { l + r } else { l - r }) / 2.0 }
                };
                let mut band = Band { mid_side, ..Band::default() };
                let mut steps = [[0; 36]; 2];
                for ch in 0..2 {
                    let top = (0..36).fold(0.0, |top: f64, j| top.max(value(ch, j).abs()));
                    if top < 1e-6 {
                        continue;
                    }
                    let p = if top < 1e-3 { 1 + (f + i) as i32 % 8 } else { finest + (f + i) as i32 % (16 - finest) };
                    band.precision[ch] = p;
                    band.scales[ch] = std::array::from_fn(|third| {
                        let top = (0..12).fold(1e-9, |top: f64, j| top.max(value(ch, 12 * third + j).abs()));
                        (1 - (top.ln() / SCALE.ln()).ceil() as i32).clamp(0, 63)
                    });
                    let [a, b, c] = band.scales[ch];
                    band.sharing[ch] = u8::from(a == b) << 1 | u8::from(b == c);
                    let step = STEPS[(p + 1) as usize];
                    let most = if p < 5 { p } else { (1 << (p - 2)) - 1 };
                    steps[ch] = std::array::from_fn(|j| {
                        let x = value(ch, j) / step / scale(band.scales[ch][j / 12]);
                        (x.round() as i32).clamp(-most, most)
                    });
                }
                band.mid_side &= band.precision != [0; 2];
                plan.bands.push(band);
                plan.steps.push(steps);
            }
            while plan.bands.last().is_some_and(|b| b.precision == [0; 2]) {
                plan.bands.pop();
                plan.steps.pop();
            }
            plan
        })
        .collect()
}

/// The tones of `crates/media/tests/data.py`, for its folder:
///
///     cargo test -p sonkore-musepack -- --ignored
#[test]
#[ignore = "writes the files that another crate's tests read"]
fn make_files() {
    const LONG: usize = 30_011;
    let tone = |start: i64, rate: f64| {
        move |i: i64, ch: usize| {
            let i = i - start;
            if !(0..LONG as i64).contains(&i) {
                return 0.0;
            }
            let (t, c) = (TAU * i as f64 / rate, ch as f64);
            0.4 * ((440.0 + 220.0 * c) * t).sin() + 0.2 * ((1500.0 + 400.0 * c) * t).sin()
        }
    };
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../media/tests/data");
    let count = (LONG + DELAY).div_ceil(FRAME);
    let config = Config { version: Version::Seven, rate: 44_100, bands: 20, mid_side: true, channels: 2 };
    let seven = file7(&plans(tone(0, 44_100.0), count, 20, 9), &config, LONG);
    std::fs::write(format!("{folder}/musepack7.mpc"), seven).unwrap();
    let config = Config { version: Version::Eight(4), rate: 48_000, ..config };
    let count = (LONG + 300 + DELAY).div_ceil(FRAME);
    let eight = file8(&plans(tone(300, 48_000.0), count, 20, 9), &config, LONG, 300);
    std::fs::write(format!("{folder}/musepack8.mpc"), eight).unwrap();
}
