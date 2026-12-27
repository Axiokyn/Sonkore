//! An encoder to test with, as the real one only runs on Windows: it
//! compresses badly, but uses everything that the format has, at random, and
//! what comes back has to be the recording all the same.

use super::frame::{CODES, Code, Filter, PLAIN, units, weights};
use super::{StreamInfo, checksum};
use crate::Stream;
use std::io::Cursor;

#[path = "../../tests/recordings/mod.rs"]
#[allow(dead_code)] // (Only some of it.)
mod recordings;

/// The same numbers every time.
struct Random(u32);

impl Random {
    fn below(&mut self, top: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % top
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// A number of `width` bits and its sign.
    fn signed(&mut self, width: u32) -> i32 {
        self.below(1 << width) as i32 - (1 << (width - 1))
    }
}

/// Bits written from the lowest of each byte up.
#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    held: u64,
    count: u32,
}

impl Out {
    fn put(&mut self, value: u32, width: u32) {
        assert!(width == 32 || value >> width == 0, "{value} in {width} bits");
        self.held |= u64::from(value) << self.count;
        self.count += width;
        while self.count >= 8 {
            self.bytes.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    fn signed(&mut self, value: i32, width: u32) {
        let mask = u32::MAX >> (32 - width);
        assert_eq!((value << (32 - width)) >> (32 - width), value, "{value} in {width} bits");
        self.put(value as u32 & mask, width);
    }

    /// `most` zeros, or fewer and a one.
    fn zeros(&mut self, count: u32, most: u32) {
        self.put(0, count);
        if count < most {
            self.put(1, 1);
        }
    }

    fn small(&mut self, value: u32) {
        self.put(u32::from(value > 0), 1);
        if value > 0 {
            self.put(value - 1, 4);
        }
    }

    /// Up to the next byte, and the checksum of what is from `start` on.
    fn close(&mut self, start: usize) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
        let crc = checksum(&self.bytes[start..]);
        self.bytes.extend(crc);
    }
}

fn info(out: &mut Out, info: &StreamInfo, size: u32) {
    out.put(info.codec, 6);
    out.put(2, 4);
    out.put(size, 4);
    out.put(info.frames as u32, 32);
    out.put(0, 3);
    out.put(0, 3);
    out.put(info.rate - 6000, 18);
    out.put(info.bits - 8, 5);
    out.put(info.channels as u32 - 1, 4);
    out.put(0, 1);
}

/// `samples` interleaved, of `bits`; `size` is the code of a frame's length.
fn encode(samples: &[i32], rate: u32, bits: u32, channels: usize, size: u32, seed: u32) -> Vec<u8> {
    let block = match size {
        0..=3 => rate * [3, 4, 6, 8][size as usize] >> 5,
        _ => [4096, 8192, 16384, 512, 1024, 2048][size as usize - 4],
    };
    let mut random = Random(seed);
    let codec = if channels > 2 || random.one_in(3) { 4 } else { 2 };
    let frames = (samples.len() / channels) as u64;
    let stream = StreamInfo { codec, block, frames, kind: 0, rate, bits, channels };
    let mut out = Out::default();
    out.bytes.extend(b"tBaK\x01");
    let mut body = Out::default();
    info(&mut body, &stream, size);
    body.close(0);
    out.bytes.extend(&(body.bytes.len() as u32).to_le_bytes()[..3]);
    out.bytes.extend(body.bytes);
    out.bytes.extend([5, 3, 0, 0, 1, 2, 3, 0, 0, 0, 0]);
    let count = samples.len().div_ceil(block as usize * channels);
    for (number, frame) in samples.chunks(block as usize * channels).enumerate() {
        let start = out.bytes.len();
        let (last, told) = (number + 1 == count, number == 0 || random.one_in(4));
        out.put(0xA0FF, 16);
        out.put(u32::from(last) | u32::from(told) << 1, 3);
        out.put(number as u32, 21);
        if last {
            out.put((frame.len() / channels) as u32 - 1, 14);
            out.put(0, 2);
        }
        if told {
            info(&mut out, &stream, size);
            out.put(0, 6);
        }
        out.close(start);
        let start = out.bytes.len();
        let channels = (0..channels).map(|c| frame.iter().skip(c).step_by(channels).copied().collect()).collect();
        let (unit, stretch) = units(rate);
        Frame { unit, stretch, bits, random: &mut random, out: &mut out }.encode(channels, codec == 4);
        out.close(start);
    }
    out.bytes
}

struct Frame<'a> {
    unit: usize,
    stretch: usize,
    bits: u32,
    random: &'a mut Random,
    out: &'a mut Out,
}

/// How a channel was changed before it is coded.
#[derive(Clone, Copy)]
struct Change {
    empty: u32,
    order: u32,
}

/// Bits to write: a value, whether it has a sign, and its width.
type Later = Vec<(i32, bool, u32)>;

impl Frame<'_> {
    fn encode(&mut self, mut channels: Vec<Vec<i32>>, many: bool) {
        if channels[0].len() < PLAIN {
            for &sample in channels.iter().flatten() {
                self.out.signed(sample, self.bits);
            }
            return;
        }
        let changes: Vec<Change> = channels.iter_mut().map(|c| self.change(c)).collect();
        let count = channels.len();
        if !many {
            let later = if count == 2 { self.between([0, 1], None, &mut channels) } else { Vec::new() };
            for (channel, change) in channels.iter().zip(changes) {
                self.channel(channel, change);
            }
            self.write(later);
            return;
        }
        let planned = self.random.below(5) > 0;
        self.out.put(u32::from(planned), 1);
        if !planned {
            channels.iter().zip(changes).for_each(|(channel, change)| self.channel(channel, change));
            return;
        }
        // Channels in any order, some with another one.
        let mut left: Vec<usize> = (0..count).collect();
        let mut known: Vec<usize> = Vec::new();
        let mut plan = Vec::new();
        while !left.is_empty() {
            let own = left.swap_remove(self.random.below(left.len()));
            let mut with = None;
            if !left.is_empty() && self.random.one_in(2) {
                with = Some((1, left.swap_remove(self.random.below(left.len()))));
            } else if !known.is_empty() && self.random.below(4) > 0 {
                let kinds = if channels[0].len() > 256 { 3 } else { 2 };
                with = Some(([0, 2, 3][self.random.below(kinds)], known[self.random.below(known.len())]));
            }
            known.extend(with.filter(|w| w.0 == 1).map(|w| w.1));
            known.push(own);
            plan.push((own, with));
        }
        // What is undone last is done first.
        let mut later: Vec<Later> = Vec::new();
        for &(own, with) in plan.iter().rev() {
            later.push(match with {
                Some((kind, with)) => self.between([with, own], Some([1, 3, 4, 6][kind]), &mut channels),
                None => Vec::new(),
            });
        }
        self.out.put(plan.len() as u32 - 1, 4);
        for &(own, with) in &plan {
            self.out.put(own as u32, 4);
            self.out.put(u32::from(with.is_some()), 1);
            if let Some((kind, with)) = with {
                self.out.put(kind as u32, 2);
                self.out.put(with as u32, 4);
            }
        }
        for ((own, with), later) in plan.into_iter().zip(later.into_iter().rev()) {
            if let Some((1, with)) = with {
                self.channel(&channels[with], changes[with]);
            }
            self.channel(&channels[own], changes[own]);
            self.write(later);
        }
    }

    fn write(&mut self, later: Later) {
        for (value, signed, width) in later {
            if signed {
                self.out.signed(value, width);
            } else {
                self.out.put(value as u32, width);
            }
        }
    }

    /// Takes the empty bits out of a channel and differences it.
    fn change(&mut self, samples: &mut [i32]) -> Change {
        let used = samples.iter().fold(0, |all, s| all | s);
        let empty = used.trailing_zeros().min(self.bits - 1).min(16);
        samples.iter_mut().for_each(|s| *s >>= empty);
        let order = self.random.below(4) as u32;
        difference(samples, order);
        Change { empty, order }
    }

    /// Makes one channel smaller by what the other has of it.
    fn between(&mut self, pair: [usize; 2], kind: Option<u32>, channels: &mut [Vec<i32>]) -> Later {
        let mut later = Later::new();
        let kind = kind.unwrap_or_else(|| {
            // (A frame of two channels says it here.)
            let kind = self.random.below(if channels[0].len() > 256 { 8 } else { 6 }) as u32;
            later.extend([(0, false, 1), (kind as i32, false, 3)]);
            kind
        });
        let [one, two] = channels.get_disjoint_mut(pair).unwrap();
        let (one, two) = (&mut one[1..], &mut two[1..]);
        match kind {
            0 => {}
            1 => two.iter_mut().zip(one).for_each(|(b, a)| *b -= *a),
            2 => one.iter_mut().zip(two).for_each(|(a, b)| *a = *b - *a),
            3 => {
                for (a, b) in one.iter_mut().zip(two) {
                    *b -= *a;
                    *a += *b >> 1;
                }
            }
            4 | 5 => {
                let (part, whole) = if kind == 4 { (two, one) } else { (one, two) };
                let shift = self.random.below(4) as u32;
                let factor = self.random.signed(10);
                small(&mut later, shift);
                later.push((factor, true, 10));
                for (a, b) in part.iter_mut().zip(whole) {
                    *a = (((factor.wrapping_mul(*b >> shift)).wrapping_add(128) >> 8) << shift) - *a;
                }
            }
            _ => {
                let (part, whole) = if kind == 6 { (two, one) } else { (one, two) };
                let shift = self.random.below(5) as u32 + self.bits / 24 * 6;
                let long = self.random.one_in(2);
                let order = 8 << u32::from(long);
                let sums = [self.random.one_in(2), self.random.one_in(2)];
                small(&mut later, shift);
                later.extend([long, sums[0], sums[1]].map(|b| (i32::from(b), false, 1)));
                let mut weights = Vec::new();
                for _ in 0..order / 4 {
                    let less = self.random.below(8) as u32;
                    later.push((less as i32, false, 3));
                    for _ in 0..4 {
                        weights.push(self.random.signed(14 - less) >> 3);
                        later.push((weights[weights.len() - 1], true, 14 - less));
                    }
                }
                let half = order / 2;
                let end = part.len() - (half - 1);
                for i in 0..part.len() {
                    if (half..end).contains(&i) {
                        let near = weights
                            .iter()
                            .zip(&whole[i - half..])
                            .fold(1i32 << 9, |sum, (&w, &b)| sum.wrapping_add(w * i32::from((b >> shift) as i16)));
                        part[i] = ((near >> 10).clamp(-8192, 8191) << shift) - part[i];
                    } else if sums[usize::from(i >= end)] {
                        part[i] -= whole[i];
                    }
                }
            }
        }
        later
    }

    fn channel(&mut self, samples: &[i32], change: Change) {
        self.out.small(change.empty);
        self.out.signed(samples[0], self.bits - change.empty);
        self.out.put(change.order, 2);
        let mut ends = Vec::new();
        for _ in 0..self.random.below(8) {
            let end = 1 + self.stretch * (1 + self.random.below(63));
            if end < samples.len() {
                ends.push(end);
            }
        }
        ends.sort();
        ends.dedup();
        self.out.put(ends.len() as u32, 3);
        ends.iter().for_each(|end| self.out.put((end / self.stretch) as u32, 6));
        ends.push(samples.len());
        let (mut at, mut before) = (1, 0);
        for end in ends {
            self.stretch(&samples[..end], at, before);
            (before, at) = (end - at, end);
        }
    }

    fn stretch(&mut self, samples: &[i32], at: usize, before: usize) {
        const ORDERS: [usize; 15] = [4, 8, 12, 16, 24, 32, 48, 64, 80, 96, 128, 160, 192, 224, 256];
        let code = self.random.below(15);
        let order = ORDERS[code];
        let again = before >= order && self.random.one_in(2);
        if self.random.one_in(4) || (!again && at + order > samples.len()) {
            self.out.put(0, 1);
            return self.residuals(&samples[at..]);
        }
        self.out.put(1, 1);
        self.out.put(code as u32, 4);
        if before > 0 {
            self.out.put(u32::from(again), 1);
        }
        let from = if again { at - order } else { at };
        if !again {
            let times = self.random.below(3) as u32;
            self.out.put(times, 2);
            let mut start = samples[at..at + order].to_vec();
            difference(&mut start, times);
            self.residuals(&start);
        }
        let filter = self.filter(order);
        let seen: Vec<i16> = samples[from..].iter().map(|&s| (s >> filter.shift) as i16).collect();
        let left: Vec<i32> = samples[from + order..]
            .iter()
            .zip(seen.windows(order))
            .map(|(&sample, seen)| filter.near(seen).wrapping_sub(sample))
            .collect();
        self.residuals(&left);
    }

    fn filter(&mut self, order: usize) -> Filter {
        let shift = self.random.below(4) as u32 + self.bits / 24 * 7;
        let fine = self.random.below(2) as u32;
        let width = 6 + fine;
        self.out.small(shift);
        self.out.put(fine, 1);
        let less = self.random.below(8) as u32;
        self.out.put(u32::from(less > 0), 1);
        if less > 0 {
            self.out.put(less - 1, 3);
        }
        // Something like what a real one has: most from the last sample.
        let mut parts = vec![self.random.below(120) as i32 - 500, self.random.below(300) as i32 - 100];
        parts.iter().for_each(|&p| self.out.signed(p, 10));
        let finer = self.random.below(2) as u32;
        for i in 2..4 {
            let part = self.random.signed(width) >> 2;
            self.out.signed(part, width);
            parts.push(part << (10 - width));
            if i == 3 && order > 4 {
                self.out.put(finer, 1);
            }
        }
        let mut own = 0;
        for i in 4..order {
            if i % 4 == 0 {
                let less = self.random.below(4) as u32;
                self.out.put(less, 2);
                own = width - finer - less;
            }
            let part = self.random.signed(own) >> (own / 2);
            self.out.signed(part, own);
            parts.push(part << (10 - width));
        }
        let point = 10 - less;
        Filter { weights: weights(&parts, point), point, shift }
    }

    fn residuals(&mut self, values: &[i32]) {
        // The code whose usual size is the values', or one near it.
        let mut choose = |values: &[i32]| {
            let sum: u64 = values.iter().map(|v| u64::from(v.unsigned_abs())).sum();
            if sum == 0 && self.random.below(3) > 0 {
                return 0;
            }
            let size = 64 - (sum / values.len().max(1) as u64).leading_zeros() as usize;
            (2 * size + self.random.below(5)).saturating_sub(1).clamp(1, 50)
        };
        let (mut pieces, rest) = (values.len() / self.unit, values.len() % self.unit);
        if rest >= self.unit / 2 {
            pieces += 1;
        }
        if !(2..=128).contains(&pieces) {
            let code = choose(values);
            self.out.put(0, 1);
            self.out.put(code as u32, 6);
            return self.coded(code, values);
        }
        let (whole, last) = values.split_at((pieces - 1) * self.unit);
        let parts: Vec<&[i32]> = whole.chunks(self.unit).chain([last]).collect();
        let codes: Vec<usize> = parts.iter().map(|p| choose(p)).collect();
        self.out.put(1, 1);
        self.out.put(codes[0] as u32, 6);
        for pair in codes.windows(2) {
            let step = pair[1] as i32 - pair[0] as i32;
            match step {
                0 => self.out.zeros(0, 6),
                -1 => self.out.zeros(1, 6),
                1 => self.out.zeros(2, 6),
                -4..=4 => {
                    self.out.zeros(step.unsigned_abs() + 1, 6);
                    self.out.put(u32::from(step < 0), 1);
                }
                _ => {
                    self.out.zeros(6, 6);
                    self.out.put(pair[1] as u32, 6);
                }
            }
        }
        for (part, code) in parts.into_iter().zip(codes) {
            self.coded(code, part);
        }
    }

    fn coded(&mut self, code: usize, values: &[i32]) {
        if code == 0 {
            return assert!(values.iter().all(|&v| v == 0));
        }
        let Code { bits, escape, step, long, bias } = CODES[code - 1];
        let half = 1 << bits;
        for &value in values {
            let x = (value << 1 ^ value >> 31) as u32;
            if x < half {
                self.out.put(x, bits);
                if x >= escape {
                    self.out.put(0, 1);
                }
                continue;
            }
            let above = x + escape;
            let times = above.saturating_sub(long) / step;
            let kept = if above < long { above } else { above - times * step };
            self.out.put(kept - half, bits);
            self.out.put(1, 1);
            if above < long {
                continue;
            }
            self.out.zeros(times.min(9), 9);
            if times >= 9 {
                assert_eq!(9 * step - escape, bias);
                let more = times - 9;
                let width = if more == 0 { 0 } else { (32 - (more - 1).leading_zeros()).max(1) };
                self.out.put(width.min(7), 3);
                if width >= 7 {
                    self.out.put(width - 7, 5);
                }
                if width > 0 {
                    self.out.put(more - 1, width);
                }
            }
        }
    }
}

/// What `add_up` undoes.
fn difference(samples: &mut [i32], order: u32) {
    for step in 1..=order as usize {
        for i in (step..samples.len()).rev() {
            samples[i] = samples[i].wrapping_sub(samples[i - 1]);
        }
    }
}

fn small(later: &mut Later, value: u32) {
    later.push((i32::from(value > 0), false, 1));
    if value > 0 {
        later.push((value as i32 - 1, false, 4));
    }
}

fn decoded(file: &[u8]) -> Vec<i32> {
    let mut stream = Stream::open(Box::new(Cursor::new(file.to_vec())), || None).unwrap();
    let mut samples = vec![0; stream.info().frames as usize * stream.info().channels];
    let got = stream.read_i32(&mut samples).unwrap();
    samples.truncate(got * stream.info().channels);
    samples
}

/// Music, noise, silence and samples with empty bits, of any loudness.
fn recorded(random: &mut Random, bits: u32, channels: usize, frames: usize) -> Vec<i32> {
    let (kind, quiet) = (random.below(4), random.below(bits as usize - 1) as u32);
    let empty = if random.one_in(4) { random.below(bits as usize / 2) as u32 } else { 0 };
    let mut last = vec![(0i64, 0i64); channels];
    (0..frames * channels)
        .map(|i| {
            let (value, speed) = &mut last[i % channels];
            let noise = i64::from(random.signed(bits)) >> quiet;
            let most = 1i64 << (bits - 1);
            *speed = (*speed * 63 + noise / 8) / 64 - *value / 512;
            *value = (*value + *speed).clamp(-most, most - 1);
            let sample = match kind {
                0 => noise,
                1 if i / channels % 5000 < 1500 => 0,
                2 if i % channels > 0 => *value / 4 * 3 + noise / 64,
                _ => *value,
            };
            (sample.clamp(-most, most - 1) as i32) >> empty << empty
        })
        .collect()
}

/// (Bits, channels, frames, rate, a frame's length)
fn any(random: &mut Random) -> (Vec<i32>, u32, usize, u32, u32) {
    let (bits, channels) = ([8, 16, 24][random.below(3)], 1 + random.below(6));
    let rate = [44_100, 48_000, 96_000, 22_050, 8000, 32_000][random.below(6)];
    let size = random.below(10) as u32;
    // (Some lengths are longer than a quarter of a second at some rates.)
    let long = [0, 0, 0, 0, 4096, 8192, 16384, 512, 1024, 2048][size as usize];
    let size = if long > rate >> 2 || rate >> 2 > 16384 { 7 } else { size };
    let frames = if random.one_in(8) { 1 + random.below(40) } else { 1 + random.below(20_000) };
    (recorded(random, bits, channels, frames), bits, channels, rate, size)
}

#[test]
fn everything_that_the_format_has_comes_back() {
    let mut random = Random(41);
    for round in 0..150 {
        let (samples, bits, channels, rate, size) = any(&mut random);
        let file = encode(&samples, rate, bits, channels, size, round + 1);
        let left: Vec<i32> = samples.iter().map(|s| s << (32 - bits)).collect();
        assert!(decoded(&file) == left, "round {round}: {bits} bits, {channels} channels, {rate} Hz, length {size}");
    }
}

/// Makes the files of `tests/data` again; and with SONKORE_TAK_FILES, a
/// thousand of any kind there, each with its samples beside it, to compare
/// with another decoder (`tools/lossless-matrix.py`).
#[test]
#[ignore = "writes files"]
fn make_files() {
    for recording in recordings::RECORDINGS.iter().filter(|r| r.name.ends_with(".tak")) {
        let shift = 32 - recording.bits;
        let samples: Vec<i32> = recording.samples().iter().map(|s| s >> shift).collect();
        let file = encode(&samples, recordings::RATE, recording.bits, recording.channels, 4, 5);
        std::fs::write(recording.path(), file).unwrap();
    }
    let Some(folder) = std::env::var_os("SONKORE_TAK_FILES") else { return };
    let mut random = Random(77);
    for round in 0..1000 {
        let (samples, bits, channels, rate, size) = any(&mut random);
        let path = std::path::Path::new(&folder).join(format!("{round}-{bits}-{channels}.tak"));
        std::fs::write(&path, encode(&samples, rate, bits, channels, size, round + 1)).unwrap();
        let width = bits as usize / 8;
        let bytes = samples.iter().flat_map(|&s| {
            let s = if width == 1 { s + 128 } else { s };
            s.to_le_bytes().into_iter().take(width)
        });
        std::fs::write(path.with_extension("pcm"), bytes.collect::<Vec<u8>>()).unwrap();
    }
}
