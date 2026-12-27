//! Writing DTS Express, for which there is no encoder at hand: frames with
//! all that the format has, whose numbers are drawn within what sounds at a
//! reasonable level.

use super::Dice;
use super::write::{Asset, Bits, Part, any, substream};

#[path = "../../src/tables/lbr.rs"]
mod numbers;

use super::books;

type Book = [(u8, u8)];

/// The bits of a chunk, which go from the lowest of each byte up.
#[derive(Default)]
struct Chunk(Bits);

impl Chunk {
    fn number(&mut self, n: u32, value: u32) {
        (0..n).for_each(|i| {
            self.0.put(1, value >> i & 1);
        });
    }

    /// A value: with its code, or written out after the code for that.
    fn value(&mut self, book: &Book, value: u32) {
        if book.iter().any(|&(v, _)| u32::from(v) == value + 1) {
            self.0.symbol(book, value as usize + 1);
            return;
        }
        self.0.symbol(book, 0);
        self.number(3, 7);
        self.number(8, value);
    }

    /// Any value, the ones with short codes more often. `out`: at times one
    /// is written out.
    fn any(&mut self, book: &Book, dice: &mut Dice, out: Option<u32>) -> u32 {
        if let Some(value) = out.filter(|_| dice.below(20) == 0) {
            self.value(book, value);
            return value;
        }
        let symbol = Some(any(book, dice)).filter(|&s| s > 0).unwrap_or(usize::from(book[0].0.max(book[1].0)));
        self.0.symbol(book, symbol);
        symbol as u32 - 1
    }

    fn bytes(mut self) -> Vec<u8> {
        self.0.align(8);
        self.0.data.iter().map(|b| b.reverse_bits()).collect()
    }

    /// Its bytes, and some more so that the reader does not take it for cut.
    fn finish(self) -> Vec<u8> {
        let mut data = self.bytes();
        data.extend([0; 4]);
        data
    }
}

/// A stream.
#[derive(Clone, Copy)]
pub struct Express {
    /// Code of its rate, and of the part of it that is coded: 5 all, 2 half,
    /// 4 a quarter.
    pub rate: u8,
    pub limit: u8,
    /// Pairs of loudspeakers: 1 the front one, 2 left and right, 4 the back
    /// ones, 8 the bass.
    pub mask: u16,
    /// With a mix for two channels.
    pub mixed: bool,
    pub bit_rate: u32,
}

/// What the header means.
struct Shape {
    /// Of the channels, all of them and the ones to write.
    all: usize,
    channels: usize,
    range: u32,
    subbands: usize,
    rate: u32,
    coarse_from: usize,
    mono: std::ops::Range<usize>,
}

impl Express {
    fn shape(&self) -> Shape {
        const RATES: [(u32, u32); 13] = [
            (8000, 0),
            (16000, 1),
            (32000, 2),
            (0, 0),
            (0, 0),
            (22050, 1),
            (44100, 2),
            (0, 0),
            (0, 0),
            (0, 0),
            (12000, 0),
            (24000, 1),
            (48000, 2),
        ];
        let (rate, range) = RATES[usize::from(self.rate)];
        let halved = [(5, 0), (2, 1), (4, 2)].iter().find(|l| l.0 == self.limit).unwrap().1;
        let (rate, range) = (rate >> halved, range - halved);
        let subbands = 8 << range;
        let mask = self.mask & 7;
        let all = (mask.count_ones() + (mask & 6).count_ones()) as usize;
        let each = self.bit_rate as usize / (all + 2);
        let up_to = |hertz: usize| (subbands * hertz / (rate as usize / 2)).min(subbands);
        let coarse_from = up_to(if each >= 44000 {
            24000
        } else if each >= 25000 {
            18000
        } else {
            16000
        });
        Shape {
            all: all + 2 * usize::from(self.mixed),
            channels: if self.mixed { 2 } else { all },
            range,
            subbands,
            rate,
            coarse_from,
            mono: up_to(2000)..up_to(14000),
        }
    }

    /// The component, with chunks of these kinds. `first`: with the header.
    fn frame(&self, first: bool, summed: bool, chunks: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut data = vec![0x0a, 0x80, 0x19, 0x21, if first { 2 } else { 1 }];
        if first {
            data.push(self.rate);
            data.extend(self.mask.to_le_bytes());
            data.extend(0x0800u16.to_le_bytes());
            data.push(self.limit << 2 | u8::from(self.mask & 8 != 0) << 1 | u8::from(self.mixed) << 5);
            data.push((self.bit_rate >> 16 & 15) as u8 * 17);
            data.extend((self.bit_rate as u16).to_le_bytes());
            data.extend((self.bit_rate as u16).to_le_bytes());
        }
        let mut inside = Vec::new();
        for (kind, chunk) in chunks {
            head(&mut inside, *kind, chunk.len());
            inside.extend_from_slice(chunk);
        }
        let start = data.len();
        head(&mut data, if summed { 4 } else { 6 }, inside.len() + if summed { 2 } else { 0 });
        if summed {
            let sum = data[start..].iter().chain(&inside).fold(0u16, |sum, &b| sum.wrapping_add(b.into()));
            data.extend(sum.to_be_bytes());
        }
        data.extend(inside);
        data
    }

    fn chunks(&self, dice: &mut Dice, cut: bool) -> Vec<(u8, Vec<u8>)> {
        let shape = &self.shape();
        let mut chunks = Vec::new();
        if self.mask & 8 != 0 {
            chunks.push((0x0a, bass(dice)));
        }
        match dice.below(4) {
            0 => {
                let mut chunk = Chunk::default();
                scales(&mut chunk, dice);
                (0..5).for_each(|group| tones(&mut chunk, dice, shape, group));
                chunks.push((0x16, chunk.finish()));
            }
            1 => {
                let mut chunk = Chunk::default();
                scales(&mut chunk, dice);
                chunks.push((0x0e, chunk.finish()));
                for group in 0..5 {
                    let mut chunk = Chunk::default();
                    tones(&mut chunk, dice, shape, group);
                    chunks.push((0x15 - group as u8, chunk.finish()));
                }
            }
            _ => {}
        }
        for pair in 0..shape.channels.div_ceil(2) {
            // A last channel alone is written as such.
            let two = pair * 2 + 1 < shape.channels;
            let written = residual(dice, shape, two);
            for (kind, mut chunk) in [0x30, 0x40, 0x50, 0x60].into_iter().zip(written) {
                if cut && dice.below(20) == 0 {
                    chunk.truncate(dice.below(chunk.len() * 3 / 2).min(chunk.len()));
                }
                chunks.push((kind + pair as u8, chunk));
            }
        }
        chunks
    }

    /// Frames in their substreams, one after the other. `cut`: some lack part
    /// of their chunks, as encoders do when they run out of bits.
    pub fn stream(&self, dice: &mut Dice, frames: usize, cut: bool) -> Vec<u8> {
        let asset = Asset { rate: self.rate.into(), resolution: 24, channels: 2, mask: 0, duration: 8, sync: None };
        let mut data = Vec::new();
        for i in 0..frames {
            let first = i % 8 == 0;
            let frame = self.frame(first, i % 3 > 0, &self.chunks(dice, cut && i % 3 > 0));
            data.extend(substream(&asset, first, &[(Part::Lbr, &frame)]));
        }
        data
    }
}

fn head(data: &mut Vec<u8>, kind: u8, len: usize) {
    if len < 256 {
        data.extend([kind, len as u8]);
    } else {
        data.push(kind | 0x80);
        data.extend((len as u16).to_be_bytes());
    }
}

/// 64 samples of any of the two precisions.
fn bass(dice: &mut Dice) -> Vec<u8> {
    let mut chunk = Chunk::default();
    let (first, wide) = if dice.below(2) == 0 { (24, 6) } else { (16, 4) };
    chunk.number(first, dice.next() as u32 & ((1 << first) - 1));
    chunk.number(8, 20 + dice.below(60) as u32);
    (0..64).for_each(|_| chunk.number(wide, dice.below(1 << wide) as u32));
    chunk.bytes()
}

fn scales(chunk: &mut Chunk, dice: &mut Dice) {
    (0..6).for_each(|_| chunk.number(6, 26 + dice.below(8) as u32));
}

fn tones(chunk: &mut Chunk, dice: &mut Dice, shape: &Shape, group: usize) {
    let fine = 5 - group as u32;
    let wide = shape.all.next_power_of_two().ilog2();
    let book = books::TONE_GROUP[group];
    let mut part = 0;
    while part < 1 << group {
        let mut frequency = 1u32;
        for _ in 0..dice.below(4) {
            // How far the next one is: a number and some bits more.
            let code = 2 + dice.below(26);
            let ahead = u32::from(numbers::FIRST_AMP[code]);
            let more = dice.below(1 << (code / 4)) as u32;
            if frequency + ahead + more - 2 >> fine > shape.subbands as u32 * 4 - 6 {
                break;
            }
            chunk.value(book, code as u32);
            chunk.number(code as u32 / 4, more);
            frequency += ahead + more - 1;
            chunk.number(wide, dice.below(shape.all) as u32);
            chunk.any(&books::TONE_SCALE, dice, Some(14));
            chunk.number(3, dice.below(8) as u32);
            for _ in 1..shape.all {
                let here = dice.below(2) as u32;
                chunk.number(1, here);
                if here != 0 {
                    chunk.any(&books::DAMP, dice, Some(9));
                    chunk.any(&books::PHASE, dice, Some(5));
                }
            }
        }
        let far = part % 8 == 0 && dice.below(4) == 0;
        chunk.value(book, u32::from(far));
        part += if far { 8 } else { 1 };
    }
}

/// Eight scales along the frame.
fn line(chunk: &mut Chunk, dice: &mut Dice) {
    let mut value = 18 + dice.below(12) as u32;
    chunk.value(&books::FIRST_AMP, value);
    let mut at = 0;
    while at < 7 {
        let ahead = 1 + dice.below((7 - at).min(5));
        chunk.value(&books::APPROX, ahead as u32 - 1);
        let to = (value + dice.below(9) as u32).saturating_sub(4).clamp(12, 34);
        chunk.value(&books::AMP, if to > value { 2 * (to - value) - 1 } else { 2 * (value - to) });
        value = to;
        at += ahead;
    }
}

struct Pair<'a> {
    dice: &'a mut Dice,
    shape: &'a Shape,
    two: bool,
    levels: [u8; 32],
    order: [usize; 32],
    grid_3: [u32; 2],
}

/// The four chunks of two channels, or of one.
fn residual(dice: &mut Dice, shape: &Shape, two: bool) -> [Vec<u8>; 4] {
    let mut pair = Pair { dice, shape, two, levels: [0; 32], order: [0; 32], grid_3: [0; 2] };
    let grid_1 = pair.grid_1();
    let mut fine = Chunk::default();
    pair.fine(&mut fine);
    let mut samples_1 = Chunk::default();
    pair.filters(&mut samples_1, 1);
    pair.bands(&mut samples_1, 2..4, false);
    pair.grid_2(&mut samples_1, 0..1, false);
    pair.bands(&mut samples_1, 4..6, false);
    let mut samples_2 = Chunk::default();
    pair.grid_2(&mut samples_2, 1..3, false);
    pair.bands(&mut samples_2, 6..shape.mono.end, false);
    if two {
        for band in 2..rows(&numbers::SCF_TO_GRID_1, shape) {
            if usize::from(numbers::GRID_1_TO_SCF[band]) >= shape.mono.start {
                line(&mut samples_2, pair.dice);
            }
        }
        for _ in shape.mono.start.max(4)..shape.subbands {
            samples_2.any(&books::GRID_3_AVERAGE, pair.dice, Some(17));
        }
        pair.grid_2(&mut samples_2, 0..3, true);
    }
    pair.bands(&mut samples_2, shape.mono.start..shape.subbands, true);
    [grid_1, fine.finish(), samples_1.finish(), samples_2.finish()]
}

fn rows(grid: &[u8; 32], shape: &Shape) -> usize {
    usize::from(grid[shape.subbands - 1]) + 1
}

impl Pair<'_> {
    fn grid_1(&mut self) -> Vec<u8> {
        let shape = self.shape;
        let chunk = &mut Chunk::default();
        for band in 2..rows(&numbers::SCF_TO_GRID_1, shape) {
            line(chunk, self.dice);
            if self.two && usize::from(numbers::GRID_1_TO_SCF[band]) < shape.mono.start {
                line(chunk, self.dice);
            }
        }
        for band in 4..shape.subbands {
            chunk.any(&books::GRID_3_AVERAGE, self.dice, Some(17));
            if self.two && band < shape.mono.start {
                chunk.any(&books::GRID_3_AVERAGE, self.dice, Some(17));
            }
        }
        if self.two && self.dice.below(4) > 0 {
            chunk.number(8, self.dice.below(256) as u32);
            for _ in 0..(shape.subbands - shape.mono.start).div_ceil(4) * 8 {
                chunk.any(&books::STEREO_GRID, self.dice, Some(31));
            }
            return std::mem::take(chunk).finish();
        }
        // What is about stereo does not have to come.
        std::mem::take(chunk).bytes()
    }

    fn fine(&mut self, chunk: &mut Chunk) {
        let profile = self.dice.below(256) as u32;
        chunk.number(8, profile);
        let levels: [u8; 32] = std::array::from_fn(|band| {
            let hertz = band as u32 * self.shape.rate / self.shape.subbands as u32;
            let level = 18000 / (12 * hertz / 1000 + 100 + 40 * (profile >> 6)) + 20 * (profile >> 3 & 7);
            1 + [95, 140, 180, 230].iter().filter(|&&limit| level > limit).count() as u8
        });
        self.levels = levels;
        for (place, &from) in numbers::SUBBAND_ORDER[profile as usize & 7].iter().enumerate() {
            self.levels[place] = levels[usize::from(from)];
        }
        self.filters(chunk, 2);
        self.filters(chunk, 2);
        self.bands(chunk, 0..2, false);
        for _ in 0..if self.two { 4 } else { 2 } {
            line(chunk, self.dice);
        }
    }

    /// Of one subband.
    fn filters(&mut self, chunk: &mut Chunk, halves: usize) {
        for _ in 0..halves * 8 * if self.two { 2 } else { 1 } {
            chunk.number(4, 6 + self.dice.below(5) as u32);
        }
    }

    fn grid_2(&mut self, chunk: &mut Chunk, bands: std::ops::Range<usize>, second: bool) {
        for band in bands.start..bands.end.min(rows(&numbers::SCF_TO_GRID_2, self.shape)) {
            for other in 0..if self.two { 2 } else { 1 } {
                let apart = other > 0 && usize::from(numbers::GRID_2_TO_SCF[band]) >= self.shape.mono.start;
                if apart != second {
                    continue;
                }
                for _ in 0..8 {
                    let some = self.dice.below(2);
                    chunk.number(1, some as u32);
                    (0..some * 8).for_each(|_| {
                        chunk.any(&books::GRID_2, self.dice, Some(19));
                    });
                }
            }
        }
    }

    fn grid_3(&mut self, chunk: &mut Chunk, band: usize, second: bool) {
        for other in 0..if self.two { 2 } else { 1 } {
            let apart = other > 0 && band + 4 >= self.shape.mono.start;
            if apart == second && self.grid_3[other] >> band & 1 == 0 {
                (0..8).for_each(|_| {
                    chunk.any(&books::GRID_3, self.dice, Some(9));
                });
                self.grid_3[other] |= 1 << band;
            }
        }
    }

    fn bands(&mut self, chunk: &mut Chunk, places: std::ops::Range<usize>, second: bool) {
        let mono = self.shape.mono.clone();
        for place in places {
            let mut band = place;
            if place >= 6 && second && place < mono.end {
                band = self.order[place];
            } else if place >= 6 {
                // Mostly each in its place, but not always.
                if self.dice.below(8) == 0 {
                    band = self.dice.below(self.shape.subbands);
                }
                chunk.number(self.shape.range + 3, band as u32);
                band = band.max(6);
                self.order[place] = band;
            }
            if place == 12 {
                (0..self.shape.coarse_from.saturating_sub(4)).for_each(|band| self.grid_3(chunk, band, second));
            } else if place < 12 && band >= 4 {
                self.grid_3(chunk, band - 4, second);
            }
            if self.two {
                if !second || band >= mono.end {
                    chunk.number(8, self.dice.below(256) as u32);
                }
                if second && band >= mono.start {
                    chunk.number(8, self.dice.below(256) as u32);
                }
            }
            let once = place < mono.end && band >= mono.start;
            if !once || !second {
                self.samples(chunk, place);
            }
            if self.two && (!once || second) {
                self.samples(chunk, place);
            }
        }
    }

    fn samples(&mut self, chunk: &mut Chunk, place: usize) {
        let dice = &mut *self.dice;
        let other = dice.below(2) as u32;
        chunk.number(1, other);
        let (count, wide) = match self.levels[place] {
            1 => (16, 8),
            2 if other == 0 => (26, 8),
            2 => {
                for _ in 0..128 {
                    let some = dice.below(2) as u32;
                    chunk.number(1, some);
                    chunk.number(some, dice.below(1 + some as usize) as u32);
                }
                return;
            }
            3 => (43, 7),
            4 => {
                for _ in 0..128 {
                    chunk.0.symbol(&books::RESIDUAL, dice.below(8));
                }
                return;
            }
            _ => (128, 4),
        };
        (0..count).for_each(|_| chunk.number(wide, dice.below(1 << wide) as u32));
    }
}
