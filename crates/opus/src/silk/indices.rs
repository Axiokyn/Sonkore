//! What a frame of the speech model has in the packet: the indices of its
//! parameters (section 4.2.7) and the pulses of its excitation (4.2.7.8).

use super::filter::{Book, ORDER};
use super::tables::{
    CONTOUR, CONTOUR_10MS, CONTOUR_NARROW, CONTOUR_NARROW_10MS, GAIN_HIGH, GAIN_STEP, INTERPOLATION, LAG, LAG_STEP,
    LOW_BIT, LSF_FAR, LTP_0, LTP_1, LTP_2, LTP_SCALE, PERIODICITY, PULSES_PER_BLOCK, RATE_LEVEL, SHELL_2, SHELL_4,
    SHELL_8, SHELL_16, SHELL_START, SIGN, TYPE_ACTIVE, TYPE_QUIET, UNIFORM_4, UNIFORM_6, UNIFORM_8,
};
use crate::range::Range;

/// The most samples in a frame: 20 ms at 16 kHz.
pub const LONGEST: usize = 320;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    /// No voice at all.
    Quiet,
    Unvoiced,
    /// With a pitch.
    Voiced,
}

/// What a frame may take for known.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// Nothing: the last packet may be lost.
    Nothing,
    /// The same, but the last sound is there for sure.
    Sound,
    /// The frame before in the same packet.
    Frame,
}

#[derive(Clone)]
pub struct Indices {
    pub voice: Voice,
    /// Which of the two offsets the pulses have.
    pub offset: usize,
    pub gains: [i32; 4],
    pub lsf: usize,
    pub lsf_steps: [i8; ORDER],
    /// How far the first half of the frame is from the last filter to this one,
    /// in fourths.
    pub interpolation: i32,
    /// Pitch lag over the shortest one, and how it changes along the frame.
    pub lag: i32,
    pub contour: usize,
    pub periodicity: usize,
    pub taps: [usize; 4],
    pub scale: usize,
    pub seed: i32,
}

/// What the lag of the next frame is relative to.
#[derive(Clone, Copy)]
pub struct Before {
    pub voiced: bool,
    pub lag: i32,
}

/// The form of a frame.
#[derive(Clone, Copy)]
pub struct Form {
    /// Sampling rate in kHz.
    pub rate: usize,
    /// Subframes of 5 ms: 2 or 4.
    pub parts: usize,
}

impl Form {
    /// Samples in a subframe.
    pub fn part(&self) -> usize {
        self.rate * 5
    }

    pub fn len(&self) -> usize {
        self.parts * self.part()
    }
}

impl Indices {
    pub fn read(
        range: &mut Range,
        form: Form,
        book: &Book,
        active: bool,
        after: After,
        before: &mut Before,
    ) -> Indices {
        let kind = if active { range.pick(&TYPE_ACTIVE) + 2 } else { range.pick(&TYPE_QUIET) };
        let voice = [Voice::Quiet, Voice::Unvoiced, Voice::Voiced][kind >> 1];
        let voiced = voice == Voice::Voiced;

        let mut gains = [0; 4];
        for (i, gain) in gains[..form.parts].iter_mut().enumerate() {
            *gain = if i > 0 || after == After::Frame {
                range.pick(&GAIN_STEP)
            } else {
                let high = range.pick(&GAIN_HIGH[kind >> 1]);
                high << 3 | range.pick(&UNIFORM_8)
            } as i32;
        }

        let lsf = range.pick(&book.odds[voiced as usize]);
        let mut lsf_steps = [0; ORDER];
        for (i, step) in lsf_steps[..book.order].iter_mut().enumerate() {
            let mut index = range.pick(&book.second[book.choice(lsf, i).0]) as i8;
            match index {
                0 => index -= range.pick(&LSF_FAR) as i8,
                8 => index += range.pick(&LSF_FAR) as i8,
                _ => {}
            }
            *step = index - 4;
        }
        let interpolation = if form.parts == 4 { range.pick(&INTERPOLATION) as i32 } else { 4 };

        let (mut lag, mut contour, mut periodicity, mut taps, mut scale) = (0, 0, 0, [0; 4], 0);
        if voiced {
            let step = if after == After::Frame && before.voiced { range.pick(&LAG_STEP) as i32 } else { 0 };
            lag = if step > 0 {
                before.lag + step - 9
            } else {
                let high = (range.pick(&LAG) * (form.rate >> 1)) as i32;
                high + match form.rate {
                    8 => range.pick(&UNIFORM_4),
                    12 => range.pick(&UNIFORM_6),
                    _ => range.pick(&UNIFORM_8),
                } as i32
            };
            before.lag = lag;
            contour = range.pick(match (form.rate, form.parts) {
                (8, 4) => &CONTOUR_NARROW[..],
                (8, _) => &CONTOUR_NARROW_10MS,
                (_, 4) => &CONTOUR,
                _ => &CONTOUR_10MS,
            });
            periodicity = range.pick(&PERIODICITY);
            for taps in &mut taps[..form.parts] {
                *taps = range.pick([&LTP_0[..], &LTP_1, &LTP_2][periodicity]);
            }
            if after == After::Nothing {
                scale = range.pick(&LTP_SCALE);
            }
        }
        before.voiced = voiced;
        let seed = range.pick(&UNIFORM_4) as i32;
        let offset = kind & 1;
        Indices { voice, offset, gains, lsf, lsf_steps, interpolation, lag, contour, periodicity, taps, scale, seed }
    }
}

/// Samples in a block of pulses.
const BLOCK: usize = 16;

/// Divides the pulses of a stretch between its halves until each has its own.
fn split(range: &mut Range, pulses: &mut [i32], sum: usize) {
    if pulses.len() == 1 {
        pulses[0] = sum as i32;
        return;
    }
    if sum == 0 {
        pulses.fill(0);
        return;
    }
    let table = match pulses.len() {
        2 => &SHELL_2,
        4 => &SHELL_4,
        8 => &SHELL_8,
        _ => &SHELL_16,
    };
    let first = range.pick(&table[SHELL_START[sum] as usize..]);
    let (a, b) = pulses.split_at_mut(pulses.len() / 2);
    split(range, a, first);
    split(range, b, sum - first);
}

/// Reads the pulses of a frame, whole numbers with their sign.
pub fn read_pulses(range: &mut Range, indices: &Indices, len: usize, pulses: &mut [i32; LONGEST]) {
    let voiced = indices.voice == Voice::Voiced;
    let rate = range.pick(&RATE_LEVEL[voiced as usize]);
    // 10 ms at 12 kHz do not fill the last block.
    let count = len.div_ceil(BLOCK);
    let mut sums = [(0, 0); LONGEST / BLOCK];
    for (sum, low_bits) in &mut sums[..count] {
        *sum = range.pick(&PULSES_PER_BLOCK[rate]);
        while *sum == 17 {
            *low_bits += 1;
            // After ten there cannot be more.
            *sum = range.pick(&PULSES_PER_BLOCK[9][(*low_bits == 10) as usize..]);
        }
    }
    for ((sum, _), pulses) in sums.iter().zip(pulses.chunks_exact_mut(BLOCK)).take(count) {
        split(range, pulses, *sum);
    }
    for ((_, low_bits), pulses) in sums.iter().zip(pulses.chunks_exact_mut(BLOCK)).take(count) {
        if *low_bits > 0 {
            for pulse in pulses {
                for _ in 0..*low_bits {
                    *pulse = *pulse << 1 | range.pick(&LOW_BIT) as i32;
                }
            }
        }
    }
    let signs = &SIGN[7 * (indices.offset + 2 * indices.voice as usize)..][..7];
    for ((sum, low_bits), pulses) in sums.iter().zip(pulses.chunks_exact_mut(BLOCK)).take(count) {
        if *sum == 0 && *low_bits == 0 {
            continue;
        }
        let table = [signs[(*sum).min(6)], 0];
        for pulse in pulses.iter_mut().filter(|pulse| **pulse > 0) {
            if range.pick(&table) == 0 {
                *pulse = -*pulse;
            }
        }
    }
}
