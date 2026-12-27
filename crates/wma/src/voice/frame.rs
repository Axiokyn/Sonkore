//! What the bits of a superframe say: three frames of 160 samples each, before
//! any sound is made of them.

use super::lines::{Coding, Lines};
use crate::Error;
use crate::bits::Bits;

/// Samples of a frame.
pub const FRAME: usize = 160;
/// Samples of the half of a frame.
const HALF: i32 = FRAME as i32 / 2;

const DAMAGED: Error = Error::Invalid("WMA Voice with a frame that cannot be");

/// How a frame follows the pitch of the voice.
#[derive(Clone, Copy, PartialEq)]
pub enum Pitch {
    /// It has none.
    None,
    /// One for the whole frame, that is reached little by little.
    Sliding,
    /// One for each block.
    Steps,
}

/// What is heard besides the pitch.
#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    /// A little noise.
    Silence,
    Noise,
    /// Pulses close to each other that come back with the pitch.
    Window,
    /// Five pulses, some of them double.
    Pulses(u8),
}

#[derive(Clone, Copy)]
pub struct Kind {
    /// How many blocks it is divided in, as a power of two.
    pub parts: u32,
    pub pitch: Pitch,
    pub source: Source,
}

const fn kind(parts: u32, pitch: Pitch, source: Source) -> Kind {
    Kind { parts, pitch, source }
}

static KINDS: [Kind; 17] = [
    kind(0, Pitch::None, Source::Silence),
    kind(1, Pitch::None, Source::Noise),
    kind(1, Pitch::Sliding, Source::Window),
    kind(1, Pitch::Sliding, Source::Pulses(2)),
    kind(1, Pitch::Sliding, Source::Pulses(5)),
    kind(2, Pitch::Sliding, Source::Pulses(0)),
    kind(2, Pitch::Sliding, Source::Pulses(2)),
    kind(2, Pitch::Sliding, Source::Pulses(5)),
    kind(1, Pitch::Steps, Source::Pulses(0)),
    kind(1, Pitch::Steps, Source::Pulses(2)),
    kind(1, Pitch::Steps, Source::Pulses(5)),
    kind(2, Pitch::Steps, Source::Pulses(0)),
    kind(2, Pitch::Steps, Source::Pulses(2)),
    kind(2, Pitch::Steps, Source::Pulses(5)),
    kind(3, Pitch::Steps, Source::Pulses(0)),
    kind(3, Pitch::Steps, Source::Pulses(2)),
    kind(3, Pitch::Steps, Source::Pulses(5)),
];

#[derive(Clone, Copy, Default)]
pub struct Pulse {
    pub at: u8,
    pub negative: bool,
    /// It comes again each time the pitch does.
    pub repeats: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Block {
    /// In quarters of a sample.
    pub pitch: i32,
    /// Which gain it has.
    pub gain: u8,
    /// Where its noise starts.
    pub noise: u8,
    pub pulses: [Pulse; 10],
    pub count: usize,
}

impl Block {
    fn add(&mut self, at: i32, negative: bool, repeats: bool) {
        self.pulses[self.count] = Pulse { at: at as u8, negative, repeats };
        self.count += 1;
    }
}

#[derive(Clone, Copy)]
pub struct Frame {
    pub kind: Kind,
    /// Which gain a silence has.
    pub gain: u8,
    /// The pitch before the first sample and what it moves in each one, times
    /// 65536, when it slides.
    pub start: i32,
    pub step: i32,
    pub blocks: [Block; 8],
}

impl Frame {
    pub fn blocks(&self) -> &[Block] {
        &self.blocks[..1 << self.kind.parts]
    }
}

pub struct Superframe {
    /// How many of its 480 samples are to be heard.
    pub samples: usize,
    pub lines: [Lines; 3],
    pub frames: [Frame; 3],
}

/// The limits of the pitch, which come from the rate.
#[derive(Clone, Copy)]
pub struct Pitches {
    pub least: i32,
    /// One more than the most.
    pub most: i32,
    bits: u32,
    /// Where the blocks' scale goes from quarters to halves, from there to
    /// whole samples, and where it ends.
    scale: [i32; 4],
    block_bits: u32,
    block_range: i32,
    /// Half of what the pitch can change from block to block.
    change: i32,
    change_bits: u32,
}

/// The bits that numbers up to `n`, without it, take.
fn width(n: i32) -> u32 {
    (n - 1).checked_ilog2().map_or(0, |log| log + 1)
}

impl Pitches {
    pub fn new(rate: u32) -> Result<Pitches, Error> {
        // Below, the shortest pitch would be shorter than the window that reads
        // around it; above, the pitch does not fit in the bits that it has.
        if !(4000..=22050).contains(&rate) {
            return Err(Error::Unsupported("WMA Voice at a rate that it does not have"));
        }
        let rate = (rate << 8) as i32;
        let (least, most) = ((rate / 400 + 50) >> 8, ((i64::from(rate) * 37 / 2000 + 50) >> 8) as i32);
        let range = most - least;
        let scale = [least, (range * 25) >> 6, (range * 44) >> 6, most - 1];
        let change = (range >> 3) & !15;
        if change <= 0 {
            return Err(Error::Unsupported("WMA Voice at a rate that it does not have"));
        }
        let block_range = scale[2] + scale[3] + 1 + 2 * (scale[1] - 2 * least);
        Ok(Pitches {
            least,
            most,
            bits: width(range),
            scale,
            block_bits: width(block_range),
            block_range,
            change,
            change_bits: 1 + width(change),
        })
    }

    /// From the scale of the blocks, finer for the shortest pitches, to
    /// quarters of a sample.
    fn quarters(&self, mut pitch: i32) -> i32 {
        let [first, second, third, last] = self.scale;
        if pitch < (second - first) * 4 {
            return first * 4 + pitch;
        }
        pitch -= (second - first) * 4;
        if pitch < (third - second) * 2 {
            return second * 4 + pitch * 2;
        }
        pitch -= (third - second) * 2;
        (third + pitch).min(last) * 4
    }
}

/// Reads superframes, and keeps what one needs from the one before.
#[derive(Clone)]
pub struct Reader {
    coding: Coding,
    pitches: Pitches,
    /// Which kind each code of a frame stands for.
    kinds: [Option<u8>; 25],
    /// The lines and the pitch of the last frame.
    lines: Lines,
    pitch: i32,
    pitched: bool,
}

impl Reader {
    /// `kinds` has for each kind of frame how long its code is.
    pub fn new(coding: Coding, pitches: Pitches, kinds: &[u8]) -> Result<Reader, Error> {
        let mut bits = Bits::new(kinds);
        let (mut places, mut counts) = ([None; 25], [0; 8]);
        for kind in 0..KINDS.len() {
            let size = bits.get(3) as usize;
            if counts[size] > 3 {
                return Err(Error::Invalid("WMA Voice with impossible codes"));
            }
            places[size * 3 + counts[size]] = Some(kind as u8);
            counts[size] += 1;
        }
        Ok(Reader { lines: coding.flat(), coding, pitches, kinds: places, pitch: 40, pitched: false })
    }

    pub fn reset(&mut self) {
        (self.lines, self.pitch, self.pitched) = (self.coding.flat(), 40, false);
    }

    /// `together`: the lines of the three frames come at once.
    pub fn read(&mut self, bits: &mut Bits, together: bool) -> Result<Superframe, Error> {
        if !bits.bit() {
            return Err(Error::Unsupported("music inside of WMA Voice"));
        }
        let samples = if bits.bit() { bits.get(12) as usize } else { 3 * FRAME };
        if samples > 3 * FRAME {
            return Err(DAMAGED);
        }
        let mut lines = if together { self.coding.three(bits, &self.lines) } else { [self.lines; 3] };
        let empty = Frame { kind: KINDS[0], gain: 0, start: 0, step: 0, blocks: [Block::default(); 8] };
        let mut frames = [empty; 3];
        for (lines, frame) in lines.iter_mut().zip(&mut frames) {
            if !together {
                *lines = self.coding.one(bits);
            }
            self.frame(bits, frame)?;
            if bits.over() {
                return Err(DAMAGED);
            }
        }
        // Numbers for nobody.
        if bits.bit() {
            for _ in 0..=bits.get(4) {
                bits.skip(10);
            }
        }
        if bits.over() {
            return Err(DAMAGED);
        }
        self.lines = lines[2];
        Ok(Superframe { samples, lines, frames })
    }

    fn frame(&mut self, bits: &mut Bits, frame: &mut Frame) -> Result<(), Error> {
        // Pairs of bits; 11 says that the code goes on.
        let mut code = 0;
        let code = loop {
            let two = bits.get(2) as usize;
            if two < 3 || code == 18 {
                break code + two;
            }
            code += 3;
        };
        let kind = self.kinds[code].ok_or(DAMAGED)?;
        frame.kind = KINDS[usize::from(kind)];
        let blocks = &mut frame.blocks[..1 << frame.kind.parts];
        let mut pitch = 0;
        if frame.kind.pitch == Pitch::Sliding {
            pitch = (self.pitches.least + bits.get(self.pitches.bits) as i32).min(self.pitches.most - 1);
            // It does not slide from nothing, nor from too far.
            if !self.pitched || 20 * (pitch - self.pitch).abs() > pitch + self.pitch {
                self.pitch = pitch;
            }
            let halves = 2 * blocks.len() as i32;
            for (n, block) in blocks.iter_mut().enumerate() {
                let part = 2 * n as i32 + 1;
                block.pitch =
                    ((part * pitch + (halves - part) * self.pitch + halves / 2) >> (frame.kind.parts + 1)) * 4;
            }
            frame.start = self.pitch << 16;
            frame.step = (pitch - self.pitch) * 65536 / FRAME as i32;
        }
        let mut window = None;
        match frame.kind.source {
            Source::Silence => frame.gain = bits.get(8) as u8,
            Source::Window => window = Some(Window::new(bits, [blocks[0].pitch / 4, blocks[1].pitch / 4])),
            _ => (),
        }
        let mut before = 0;
        for (n, block) in blocks.iter_mut().enumerate() {
            if frame.kind.pitch == Pitch::Steps {
                let coded = if n == 0 {
                    bits.get(self.pitches.block_bits) as i32
                } else {
                    before - self.pitches.change + bits.get(self.pitches.change_bits) as i32
                };
                // Any change has to be possible from here.
                before = coded.min(self.pitches.block_range - self.pitches.change).max(self.pitches.change);
                block.pitch = self.pitches.quarters(coded);
                pitch = block.pitch / 4;
            }
            match (frame.kind.source, &mut window) {
                (Source::Silence, _) => continue,
                (Source::Noise, _) => {
                    block.noise = bits.get(8) as u8;
                    block.gain = bits.get(6) as u8;
                    continue;
                }
                (Source::Window, Some(window)) => window.pulses(bits, n, block)?,
                (Source::Window, None) => (),
                (Source::Pulses(double), _) => {
                    let size = 5 - frame.kind.parts;
                    for track in 0..5 {
                        let negative = !bits.bit();
                        let first = bits.get(size) as i32;
                        block.add(track + 5 * first, negative, false);
                        if track < i32::from(double) {
                            let second = bits.get(size) as i32;
                            block.add(track + 5 * second, negative != (first < second), false);
                        }
                    }
                }
            }
            block.gain = bits.get(7) as u8;
        }
        self.pitch = pitch;
        self.pitched = frame.kind.pitch != Pitch::None;
        Ok(())
    }
}

/// Pulses that come back with the pitch, in a frame of two blocks.
struct Window {
    /// The place of the first one took more bits.
    long: bool,
    /// How wide the place around each pulse is: 16 or 24.
    width: i32,
    /// How many places there are in each block; none if it is not positive.
    count: [i32; 2],
    /// Where the first of each block starts.
    first: [i32; 2],
    /// Where the single pulse of the first block comes back in the second one.
    next: i32,
}

/// How many times `step` fits from `from` to `to`, rounded up.
fn times(from: i32, to: i32, step: i32) -> i32 {
    (step - 1 + to - from) / step
}

impl Window {
    fn new(bits: &mut Bits, pitch: [i32; 2]) -> Window {
        let mut code = bits.get(6) as i32;
        let long = code >= 54;
        if long {
            code += (code - 54) * 3 + bits.get(2) as i32;
        }
        // Steps of two, but for a finer stretch.
        let from = match code {
            ..=13 => 2 * code - 11,
            14 => 18,
            15 => 17,
            16..=30 => code + 3,
            _ => 2 * code - 27,
        };
        let width = if pitch[0].min(pitch[1]) > 32 { 24 } else { 16 };
        let mut at = from;
        while at < 0 {
            at += pitch[0];
        }
        let mut count = [times(at, HALF, pitch[0]), 0];
        let mut first = [at - width / 2, 0];
        at += count[0] * pitch[0];
        count[1] = times(at, 2 * HALF, pitch[1]);
        first[1] = at - HALF - width / 2;
        // The place of a pulse of before can reach into the block.
        let starts = [from < 0, from < HALF];
        for ((first, pitch), starts) in first.iter_mut().zip(pitch).zip(starts) {
            while starts && *first - pitch + width > 0 {
                *first -= pitch;
            }
        }
        Window { long, width, count, first, next: 0 }
    }

    fn pulses(&mut self, bits: &mut Bits, n: usize, block: &mut Block) -> Result<(), Error> {
        let pitch = block.pitch / 4;
        self.around(bits, n, block, pitch);
        self.between(bits, n, block, pitch)
    }

    /// The pulses around the places that come back with the pitch, or a pair
    /// anywhere if there are none.
    fn around(&self, bits: &mut Bits, n: usize, block: &mut Block, pitch: i32) {
        let value = bits.get(if self.long && n == 0 { 10 } else { 12 });
        if self.count[n] > 0 {
            let (count, size) = if self.width == 24 { (3, 3) } else { (4, 2) };
            for i in 0..count {
                let one = value >> ((count - 1 - i) * (size + 1));
                let mut at = (one & ((1 << size) - 1)) as i32 * count as i32 + i as i32 + self.first[n];
                while at < 0 {
                    at += pitch;
                }
                if at < HALF {
                    block.add(at, one >> size & 1 != 0, true);
                }
            }
        } else {
            let place = (value >> 1 & 0xFF) as i32;
            // Two pulses 1, 3, 5 or 7 samples apart.
            let (apart, second) = match place {
                ..79 => (1, place + 1),
                79..156 => (3, place - 76),
                156..231 => (5, place - 151),
                _ => (7, place - 224),
            };
            let negative = value & 0x200 != 0;
            block.add(second - apart, negative, false);
            block.add(second, negative != (value & 1 != 0), false);
        }
    }

    /// One more pulse, where the others cannot be.
    fn between(&mut self, bits: &mut Bits, n: usize, block: &mut Block, pitch: i32) -> Result<(), Error> {
        let mut at = self.first[n];
        let any = self.count[n] > 0;
        if any {
            while at + self.width < 1 {
                at += pitch;
            }
        }
        let (range, size) = match (self.count[0] > 0, n) {
            (true, 0) => (32, 5),
            (true, _) => (8, 3),
            (false, _) => (16, 4),
        };
        if self.count[0] > 0 && n == 1 && any {
            at = self.next;
        }
        let mut free = [true; HALF as usize];
        let mut from = at;
        while any && from < HALF {
            free[from.max(0) as usize..(from + self.width).min(HALF) as usize].fill(false);
            from += pitch;
        }
        // The places that are free are counted from a bit before, those before
        // the block being those one pitch later, and then from the start.
        let mut place = if any { at - range / 2 } else { 0 };
        let mut chosen = 0;
        for _ in 0..=bits.get(size) {
            chosen = loop {
                let mut at = place;
                place += 1;
                while at < 0 {
                    at += pitch;
                }
                if at >= HALF {
                    break free.iter().position(|&free| free).ok_or(DAMAGED)?;
                }
                if free[at as usize] {
                    break at as usize;
                }
            };
            free[chosen] = false;
        }
        block.add(chosen as i32, bits.bit(), true);
        self.next = (chosen as i32 - HALF).rem_euclid(pitch);
        Ok(())
    }
}
