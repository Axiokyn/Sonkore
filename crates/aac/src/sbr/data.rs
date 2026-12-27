//! What a packet says of each channel's high band (4.4.2.8): how its time is
//! divided, and the levels of the signal and of its noise. Follows FFmpeg's
//! `aacsbr_template.c` (LGPL-2.1+), with the 960 frames it leaves out.

use std::sync::LazyLock;

use super::bands::{Bands, Header};
use super::tables;
use crate::bits::Bits;
use crate::huffman::Book;

/// Envelopes in a frame at most, and bands of noise.
pub const ENVELOPES: usize = 5;
pub const NOISES: usize = 5;

/// How the frame is divided.
#[derive(Clone, Copy)]
pub struct Grid {
    pub count: usize,
    /// Where each envelope starts and the last ends, in pairs of slots.
    pub edges: [usize; ENVELOPES + 1],
    /// Which ones have the narrow bands.
    pub narrow: [bool; ENVELOPES],
    /// Where the second noise floor starts, if there are two.
    pub middle: Option<usize>,
    /// The envelope of a sudden sound; the count itself is the first of the
    /// next frame.
    pub sudden: Option<usize>,
    pub coarse: bool,
}

impl Grid {
    const NEW: Grid = Grid {
        count: 1,
        edges: [0; ENVELOPES + 1],
        narrow: [false; ENVELOPES],
        middle: None,
        sudden: None,
        coarse: false,
    };

    /// `slots`: pairs of them in a frame, 16 or 15.
    fn read(bits: &mut Bits, slots: usize, coarse: bool) -> Option<Grid> {
        let mut grid = Grid { coarse, ..Grid::NEW };
        let class = bits.get(2);
        let (from_start, from_end) = (class & 2 != 0, class & 1 != 0);
        let mut pointer = 0;
        if class == 0 {
            grid.count = 1 << bits.get(2);
            if grid.count > ENVELOPES {
                return None;
            }
            if grid.count == 1 {
                grid.coarse = false;
            }
            let step = (slots + grid.count / 2) / grid.count;
            for i in 0..grid.count {
                grid.edges[i] = i * step;
            }
            grid.edges[grid.count] = slots;
            grid.narrow = [bits.bit(); ENVELOPES];
        } else {
            let start = if from_start { bits.get(2) as usize } else { 0 };
            let end = slots + if from_end { bits.get(2) as usize } else { 0 };
            let first = if from_start { bits.get(2) as usize } else { 0 };
            let last = if from_end { bits.get(2) as usize } else { 0 };
            grid.count = first + last + 1;
            if grid.count > ENVELOPES {
                return None;
            }
            grid.edges[0] = start;
            for i in 0..first {
                grid.edges[i + 1] = grid.edges[i] + 2 * bits.get(2) as usize + 2;
            }
            grid.edges[grid.count] = end;
            for i in (grid.count - last..grid.count).rev() {
                grid.edges[i] = grid.edges[i + 1].checked_sub(2 * bits.get(2) as usize + 2)?;
            }
            pointer = bits.get(usize::BITS - grid.count.leading_zeros()) as usize;
            if pointer > grid.count + 1 {
                return None;
            }
            for i in 0..grid.count {
                // Counted from the end when the end is what moves.
                let i = if from_start { i } else { grid.count - 1 - i };
                grid.narrow[i] = bits.bit();
            }
        }
        if !grid.edges[..=grid.count].is_sorted_by(|a, b| a < b) {
            return None;
        }
        if grid.count > 1 {
            let at = match (class, pointer) {
                (0, _) => grid.count / 2,
                (2, 0) => 1,
                (2, 1) => grid.count - 1,
                (2, _) => pointer - 1,
                _ => grid.count - pointer.saturating_sub(1).max(1),
            };
            grid.middle = Some(grid.edges[at]);
        }
        grid.sudden = match (class, pointer) {
            (1 | 3, 1..) => Some(grid.count + 1 - pointer),
            (2, 2..) => Some(pointer - 1),
            _ => None,
        };
        Some(grid)
    }

    fn noises(&self) -> usize {
        1 + usize::from(self.middle.is_some())
    }

    pub fn end(&self) -> usize {
        self.edges[self.count]
    }
}

type Levels = [i32; 64];

/// What is known of a channel's high band.
pub struct Voice {
    pub grid: Grid,
    /// Where the last frame ended, past its own slots.
    pub before: usize,
    /// The last frame's sudden sound is in the first envelope of this.
    pub sudden_before: bool,
    /// Levels as they come, each row an envelope; the first one is the last
    /// of the frame before.
    envelope: [Levels; ENVELOPES + 1],
    /// Whether that one has narrow bands.
    narrow_before: bool,
    noise: [[i32; NOISES]; 3],
    /// How much of the tones of the low band to take away, now and before.
    pub flatten: [[usize; NOISES]; 2],
    /// Narrow bands with an added tone.
    pub tones: [bool; 64],
    by_time: ([bool; ENVELOPES], [bool; 2]),
}

struct Books {
    /// By fine or coarse, by level or balance: along time and frequency.
    envelope: [[(Book, Book); 2]; 2],
    /// Along time, by level or balance.
    noise: [Book; 2],
}

static BOOKS: LazyLock<Books> = LazyLock::new(|| {
    let book = |codes: Codes| Book::in_order(codes.0);
    let pair = |time: Codes, frequency: Codes| (book(time), book(frequency));
    use tables::*;
    Books {
        envelope: [
            [pair(ENV_TIME_15, ENV_FREQ_15), pair(BAL_TIME_15, BAL_FREQ_15)],
            [pair(ENV_TIME_30, ENV_FREQ_30), pair(BAL_TIME_30, BAL_FREQ_30)],
        ],
        noise: [book(NOISE_TIME), book(NOISE_BAL_TIME)],
    }
});

/// What the values of each codebook are moved by: in the same order.
const MOVED: [[(i8, i8); 2]; 2] = [
    [(tables::ENV_TIME_15.1, tables::ENV_FREQ_15.1), (tables::BAL_TIME_15.1, tables::BAL_FREQ_15.1)],
    [(tables::ENV_TIME_30.1, tables::ENV_FREQ_30.1), (tables::BAL_TIME_30.1, tables::BAL_FREQ_30.1)],
];

const MOVED_NOISE: [i8; 2] = [tables::NOISE_TIME.1, tables::NOISE_BAL_TIME.1];

/// In steps of 3 dB, 18 dB over a full wave in a single band: levels past it
/// are of a damaged packet.
const LOUDEST: i32 = 41;
/// The noise counts down from the signal, so this is none. The standard says
/// 30 at most, but an official stream has 31.
const QUIETEST: i32 = 63;

impl Voice {
    pub fn new() -> Voice {
        Voice {
            grid: Grid::NEW,
            before: 0,
            sudden_before: false,
            envelope: [[0; 64]; ENVELOPES + 1],
            narrow_before: false,
            noise: [[0; NOISES]; 3],
            flatten: [[0; NOISES]; 2],
            tones: [false; 64],
            by_time: ([false; ENVELOPES], [false; 2]),
        }
    }

    /// The frame before had no high band.
    pub fn quiet(&mut self) {
        self.grid.count = 1;
        self.grid.edges[1] = 0;
        self.grid.sudden = None;
    }

    fn take(&mut self, grid: Grid) {
        self.before = self.grid.end();
        self.sudden_before = self.grid.sudden == Some(self.grid.count);
        self.narrow_before = self.grid.narrow[self.grid.count - 1];
        self.grid = grid;
    }

    fn read_ways(&mut self, bits: &mut Bits) {
        self.by_time.0[..self.grid.count].iter_mut().for_each(|b| *b = bits.bit());
        self.by_time.1[..self.grid.noises()].iter_mut().for_each(|b| *b = bits.bit());
    }

    fn read_flatten(&mut self, bits: &mut Bits, bands: &Bands) {
        self.flatten[1] = self.flatten[0];
        self.flatten[0][..bands.noise.len() - 1].iter_mut().for_each(|f| *f = bits.get(2) as usize);
    }

    /// The first levels are told from those of the frame before.
    fn leans(&self) -> bool {
        self.by_time.0[0] || self.by_time.1[0]
    }

    /// `balance`: these are not levels but how they are shared by a pair.
    /// False if one is not possible; it is read to the end all the same.
    fn read_envelope(&mut self, bits: &mut Bits, bands: &Bands, balance: bool) -> bool {
        let (coarse, balance) = (usize::from(self.grid.coarse), usize::from(balance));
        let step = 1 + balance as i32;
        let (time, frequency) = &BOOKS.envelope[coarse][balance];
        let moved = MOVED[coarse][balance];
        let odd = (bands.envelope[1].len() - 1) % 2;
        let most = if coarse == 1 { LOUDEST } else { 2 * LOUDEST };
        let mut fine = true;
        let mut narrow_before = self.narrow_before;
        for (i, &by_time) in self.by_time.0[..self.grid.count].iter().enumerate() {
            let narrow = self.grid.narrow[i];
            let count = bands.envelope[usize::from(narrow)].len() - 1;
            let (last, now) = self.envelope.split_at_mut(i + 1);
            let (last, now) = (&last[i], &mut now[0]);
            if by_time {
                for (band, level) in now[..count].iter_mut().enumerate() {
                    // The band of the last one that has this one's start.
                    let same = match (narrow_before, narrow) {
                        (false, true) => (band + odd) / 2,
                        (true, false) => (2 * band).saturating_sub(odd),
                        _ => band,
                    };
                    *level = last[same] + step * (time.read(bits) as i32 + i32::from(moved.0));
                }
            } else {
                let mut level = step * bits.get(7 - coarse as u32 - balance as u32) as i32;
                now[0] = level;
                for y in &mut now[1..count] {
                    level += step * (frequency.read(bits) as i32 + i32::from(moved.1));
                    *y = level;
                }
            }
            for level in &mut now[..count] {
                fine &= (0..=most).contains(level);
                *level = (*level).clamp(0, most);
            }
            narrow_before = narrow;
        }
        self.envelope[0] = self.envelope[self.grid.count];
        fine
    }

    fn read_noise(&mut self, bits: &mut Bits, bands: &Bands, balance: bool) -> bool {
        let balance = usize::from(balance);
        let step = 1 + balance as i32;
        let time = &BOOKS.noise[balance];
        let frequency = &BOOKS.envelope[1][balance].1;
        let count = bands.noise.len() - 1;
        let noises = self.grid.noises();
        let mut fine = true;
        for (i, &by_time) in self.by_time.1[..noises].iter().enumerate() {
            let mut level = 0;
            for band in 0..count {
                level = if by_time {
                    self.noise[i][band] + step * (time.read(bits) as i32 + i32::from(MOVED_NOISE[balance]))
                } else if band == 0 {
                    step * bits.get(5) as i32
                } else {
                    level + step * (frequency.read(bits) as i32 + i32::from(MOVED[1][balance].1))
                };
                fine &= level >= 0;
                level = level.clamp(0, QUIETEST);
                self.noise[i + 1][band] = level;
            }
        }
        self.noise[0] = self.noise[noises];
        fine
    }

    fn read_tones(&mut self, bits: &mut Bits, bands: &Bands) {
        self.tones = [false; 64];
        if bits.bit() {
            self.tones[..bands.envelope[1].len() - 1].iter_mut().for_each(|t| *t = bits.bit());
        }
    }

    /// The energy of an envelope's band.
    pub fn energy(&self, envelope: usize, band: usize, balance: Option<&Voice>, first: bool) -> f64 {
        let step = if self.grid.coarse { 1.0 } else { 0.5 };
        let level = |v: &Voice| step * f64::from(v.envelope[envelope + 1][band]);
        match balance {
            None => (level(self) + 6.0).exp2(),
            Some(balance) => share(level(self) + 7.0, 12.0 - level(balance), first),
        }
    }

    /// And of its noise, against the signal's.
    pub fn noise(&self, floor: usize, band: usize, balance: Option<&Voice>, first: bool) -> f64 {
        let level = |v: &Voice| f64::from(v.noise[floor + 1][band]);
        match balance {
            None => (6.0 - level(self)).exp2(),
            Some(balance) => share(7.0 - level(self), 12.0 - level(balance), first),
        }
    }
}

/// What is for the first of a pair, or for the second, of what both have.
fn share(both: f64, balance: f64, first: bool) -> f64 {
    let ratio = balance.exp2();
    both.exp2() / (1.0 + ratio) * if first { 1.0 } else { ratio }
}

/// What came of reading a packet's levels.
pub enum Read {
    /// They are whole. `leans`: they are told from those before.
    Whole {
        leans: bool,
        fine: bool,
    },
    Broken,
}

/// Reads one channel, or two; and whether these are both in one (`coupled`).
pub fn read(bits: &mut Bits, header: &Header, bands: &Bands, slots: usize, voices: &mut [Voice]) -> (Read, bool) {
    let grid = |bits: &mut Bits| Grid::read(bits, slots, header.coarse);
    if bits.bit() {
        bits.skip(4 * voices.len() as u32);
    }
    let (fine, coupled) = match voices {
        [left, right] => {
            let coupled = bits.bit();
            let Some(first) = grid(bits) else { return (Read::Broken, coupled) };
            let second = if coupled { Some(first) } else { grid(bits) };
            let Some(second) = second else { return (Read::Broken, coupled) };
            left.take(first);
            right.take(second);
            left.read_ways(bits);
            right.read_ways(bits);
            left.read_flatten(bits, bands);
            let mut fine = true;
            if coupled {
                right.flatten = [left.flatten[0], right.flatten[0]];
                fine &= left.read_envelope(bits, bands, false);
                fine &= left.read_noise(bits, bands, false);
                fine &= right.read_envelope(bits, bands, true);
                fine &= right.read_noise(bits, bands, true);
            } else {
                right.read_flatten(bits, bands);
                fine &= left.read_envelope(bits, bands, false);
                fine &= right.read_envelope(bits, bands, false);
                fine &= left.read_noise(bits, bands, false);
                fine &= right.read_noise(bits, bands, false);
            }
            left.read_tones(bits, bands);
            right.read_tones(bits, bands);
            (fine, coupled)
        }
        [one] => {
            let Some(grid) = grid(bits) else { return (Read::Broken, false) };
            one.take(grid);
            one.read_ways(bits);
            one.read_flatten(bits, bands);
            let fine = one.read_envelope(bits, bands, false);
            let fine = one.read_noise(bits, bands, false) && fine;
            one.read_tones(bits, bands);
            (fine, false)
        }
        _ => return (Read::Broken, false),
    };
    (Read::Whole { leans: voices.iter().any(Voice::leans), fine }, coupled)
}
