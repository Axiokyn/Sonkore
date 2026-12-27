//! Frames of what no encoder here writes: layer I, intensity stereo, mixed
//! blocks, wrong checksums. Their sound is noise made of random numbers, but
//! all that they say is within the rules.

use super::signal::random;

/// Bits one after the other, the highest first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn put(&mut self, value: u64, count: usize) {
        for i in (0..count).rev() {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i & 1) as u8) << (7 - self.len % 8);
            self.len += 1;
        }
    }
}

pub struct Dice(pub u64);

impl Dice {
    /// Less than `count`.
    pub fn roll(&mut self, count: usize) -> usize {
        (random(&mut self.0) % count as u64) as usize
    }

    fn within(&mut self, from: usize, to: usize) -> u64 {
        (from + self.roll(to - from + 1)) as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// All the blocks alike or not, in left and right.
    Plain,
    /// One or both ways of sharing between the channels.
    Joint,
    Mono,
}

/// The header: the version (0: 1, 1: 2, 2: 2.5) and the indexes of the rates.
fn header(version: usize, layer: usize, bits: usize, rate: usize, kind: Kind, extension: u64, crc: bool) -> Bits {
    let mut out = Bits::default();
    out.put(0x7FF, 11);
    out.put([3, 2, 0][version], 2);
    out.put(4 - layer as u64, 2);
    out.put(u64::from(!crc), 1);
    out.put(bits as u64, 4);
    out.put(rate as u64, 2);
    out.put(0, 2);
    let mode = match kind {
        Kind::Plain => 0,
        Kind::Joint => 1,
        Kind::Mono => 3,
    };
    out.put(mode, 2);
    out.put(extension, 2);
    out.put(0, 4);
    out
}

/// A frame of layer I, MPEG 1 at 44100 Hz, with `len` bytes.
pub fn layer1(dice: &mut Dice, kind: Kind) -> Vec<u8> {
    // 384 kbit/s.
    let (index, len) = (12, 12 * 384_000 / 44100 * 4);
    let extension = dice.roll(4);
    let bound = if kind == Kind::Joint { 4 + 4 * extension } else { 32 };
    let channels = if kind == Kind::Mono { 1 } else { 2 };
    let mut out = header(0, 1, index, 0, kind, extension as u64, false);
    // How many bits each sample has: none, or 2 to 15.
    let mut left = 8 * len - 32 - 4 * 32 * channels;
    let mut sizes = [[0; 2]; 32];
    for (band, sizes) in sizes.iter_mut().enumerate() {
        let shared = band >= bound;
        for ch in 0..if shared { 1 } else { channels } {
            let code = dice.roll(if band < 8 { 15 } else { 5 });
            let size = if code > 0 { code + 1 } else { 0 };
            let cost = 12 * size + 6 * channels;
            if cost > left {
                continue;
            }
            left -= if size > 0 { cost } else { 0 };
            sizes[ch] = size;
        }
        for &size in &sizes[..if shared { 1 } else { channels }] {
            out.put(size.saturating_sub(1) as u64, 4);
        }
        if shared {
            sizes[1] = sizes[0];
        }
    }
    let used = |sizes: &[usize; 2]| (0..channels).filter(|&ch| sizes[ch] > 0).count();
    for _ in 0..sizes.iter().map(used).sum() {
        out.put(dice.within(16, 62), 6);
    }
    for _ in 0..12 {
        for (band, sizes) in sizes.iter().enumerate() {
            for &size in &sizes[..if band >= bound { 1 } else { channels }] {
                // All ones isn't a sample.
                out.put(if size > 0 { dice.within(0, (1 << size) - 2) } else { 0 }, size);
            }
        }
    }
    assert!(out.bytes.len() <= len);
    out.bytes.resize(len, 0);
    out.bytes
}

/// Frames of layer III with blocks of all kinds, in an order that the
/// windows allow.
pub struct Layer3 {
    pub version: usize,
    pub rate: usize,
    pub kind: Kind,
    pub crc: bool,
    pub block: usize,
    pub mixed: bool,
}

impl Layer3 {
    pub fn new(version: usize, rate: usize, kind: Kind) -> Layer3 {
        Layer3 { version, rate, kind, crc: false, block: 0, mixed: false }
    }

    /// The next frame, whose bits are all its own. The positions of
    /// intensity are within those that have only one reading, and never in
    /// the last band alone.
    pub fn frame(&mut self, dice: &mut Dice) -> Vec<u8> {
        layer3(self, dice)
    }

    fn next_block(&mut self, dice: &mut Dice) {
        (self.block, self.mixed) = match self.block {
            // No table says what a mixed block at 8000 Hz is.
            0 | 3 => (dice.roll(2), dice.roll(2) == 1 && (self.version, self.rate) != (2, 2)),
            _ => (2 + dice.roll(2) * usize::from(self.block == 2), self.mixed),
        };
    }
}

fn layer3(shape: &mut Layer3, dice: &mut Dice) -> Vec<u8> {
    let Layer3 { version, rate, kind, crc, .. } = *shape;
    let channels = if kind == Kind::Mono { 1 } else { 2 };
    let first = version == 0;
    let granules = if first { 2 } else { 1 };
    // 320 or 160 kbit/s.
    let hertz = [44100, 48000, 32000][rate] >> version;
    let len = if first { 144 * 320_000 / hertz } else { 72 * 160_000 / hertz };
    let extension = if kind == Kind::Joint { dice.roll(4) } else { 0 };
    let mut out = header(version, 3, 14, rate, kind, extension as u64, crc);
    let mut side = Bits::default();
    side.put(0, if first { 9 } else { 8 });
    side.put(0, if first { [5, 3][channels - 1] } else { channels });
    if first {
        for _ in 0..channels {
            side.put(dice.roll(16) as u64, 4);
        }
    }
    let side_len = match (first, channels) {
        (true, 1) => 17,
        (true, _) => 32,
        (false, 1) => 9,
        (false, _) => 17,
    };
    let start = if crc { 6 } else { 4 } + side_len;
    let room = (8 * (len - start) / (granules * channels)).min(4095);
    let mut main = Bits::default();
    for _ in 0..granules {
        // Both channels with the same blocks, as the shared ones need.
        shape.next_block(dice);
        let Layer3 { block, mixed, .. } = *shape;
        for ch in 0..channels {
            let positions = ch == 1 && extension & 1 != 0;
            let used = main.len;
            // The most a pair can take is some 47 bits, and the scale factors 144.
            let most = ((room - 200) / 47).min(if positions { 60 } else { 288 });
            let pairs = dice.roll(most + 1) * usize::from(!positions || dice.roll(4) > 0);
            let bits = room - dice.roll(100).min(room - 144 - 47 * pairs);
            let sizes = if first {
                dice.roll(16)
            } else if positions {
                let sizes = dice.roll(180);
                let counts = match (block == 2, mixed) {
                    (false, _) => [7, 7, 7],
                    (true, false) => [12, 12, 12],
                    (true, true) => [6, 15, 12],
                };
                for (count, size) in counts.into_iter().zip([sizes / 36, sizes % 36 / 6, sizes % 6]) {
                    for _ in 0..count {
                        // The highest one says that there is no position, and
                        // FFmpeg takes for that all those from 16 on.
                        main.put(dice.roll(((1 << size) - 1).clamp(1, 16)) as u64, size);
                    }
                }
                2 * sizes + dice.roll(2)
            } else {
                dice.roll(512)
            };
            // Ones are quads of zeros, or the right channel would reach the top.
            while main.len < used + bits {
                let silent = positions && main.len > used + 12 * pairs;
                main.put(if silent { 1 } else { dice.roll(2) as u64 }, 1);
            }
            let tables: [u64; 3] = std::array::from_fn(|_| {
                loop {
                    let table = dice.roll(32) as u64;
                    if table != 4 && table != 14 {
                        break table;
                    }
                }
            });
            side.put(bits as u64, 12);
            side.put(pairs as u64, 9);
            side.put(if tables.iter().any(|&t| t >= 16) { dice.within(90, 124) } else { dice.within(140, 172) }, 8);
            side.put(sizes as u64, if first { 4 } else { 9 });
            side.put(u64::from(block != 0), 1);
            if block != 0 {
                side.put(block as u64, 2);
                side.put(u64::from(mixed), 1);
                tables[..2].iter().for_each(|&t| side.put(t, 5));
                (0..3).for_each(|_| side.put(dice.roll(8) as u64, 3));
            } else {
                tables.iter().for_each(|&t| side.put(t, 5));
                side.put(dice.roll(16) as u64, 4);
                side.put(dice.roll(8) as u64, 3);
            }
            side.put(dice.roll(4) as u64, if first { 2 } else { 1 });
            side.put(dice.roll(2) as u64, 1);
        }
    }
    assert_eq!(side.bytes.len(), side_len);
    if crc {
        let sum = crc16(&[&out.bytes[2..4], &side.bytes].concat());
        out.put(u64::from(sum), 16);
    }
    out.bytes.extend(side.bytes);
    out.bytes.extend(main.bytes);
    assert!(out.bytes.len() <= len);
    out.bytes.resize(len, 0);
    out.bytes
}

pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xFFFF, |sum, &byte| {
        (0..8).rev().fold(sum, |sum: u16, i| {
            let bit = sum >> 15 ^ u16::from(byte >> i & 1);
            sum << 1 ^ if bit != 0 { 0x8005 } else { 0 }
        })
    })
}
