//! The shape of the voice at a moment: ten or sixteen line spectral
//! frequencies, and the filter they stand for.

use std::f64::consts::PI;

use super::tables::*;
use crate::bits::Bits;

/// The most lines there are.
pub const LINES: usize = 16;
/// Angles that go up from 0 to π; unused past the number of lines.
pub type Lines = [f64; LINES];
/// The coefficients of a filter after the first, which is 1.
pub type Filter = [f64; LINES];

/// Values that come together, as the sum of a row of each of some tables.
struct Part {
    count: usize,
    /// The tables, one after another.
    data: &'static [u8],
    /// For each one the bits that say the row, the step of its values, and the
    /// lowest of them over π.
    tables: &'static [(u32, f64, f64)],
}

const TEN: &[Part] = &[Part {
    count: 10,
    data: &LINES_10,
    tables: &[
        (8, 5.2187144800e-3, -2.15522e-1),
        (6, 1.4626986422e-3, -6.1646e-2),
        (5, 9.6179549166e-4, -3.3486e-2),
        (5, 1.1325736225e-3, -5.7408e-2),
    ],
}];
const SIXTEEN: &[Part] = &[
    Part {
        count: 5,
        data: &LINES_16_LOW,
        tables: &[(8, 3.3439586280e-3, -1.27576e-1), (6, 6.9908173703e-4, -2.4292e-2)],
    },
    Part {
        count: 5,
        data: &LINES_16_MIDDLE,
        tables: &[(7, 3.3216608306e-3, -1.28094e-1), (6, 1.0334960326e-3, -3.2128e-2)],
    },
    Part { count: 6, data: &LINES_16_HIGH, tables: &[(7, 3.1899104283e-3, -1.29816e-1)] },
];
const STEPS_TEN: &[Part] = &[Part {
    count: 20,
    data: &STEPS_10,
    tables: &[(7, 2.5807601174e-3, -1.07448e-1), (6, 1.2354460219e-3, -5.2706e-2), (6, 1.1763821673e-3, -5.1634e-2)],
}];
const STEPS_SIXTEEN: &[Part] = &[
    Part { count: 10, data: &STEPS_16_LOW, tables: &[(7, 1.2232979501e-3, -5.5830e-2)] },
    Part { count: 10, data: &STEPS_16_MIDDLE, tables: &[(7, 1.4062241527e-3, -5.2908e-2)] },
    Part { count: 12, data: &STEPS_16_HIGH, tables: &[(7, 1.6114744851e-3, -5.4776e-2)] },
];

fn read<const N: usize>(bits: &mut Bits, parts: &[Part]) -> [f64; N] {
    let mut all = [0.0; N];
    let mut rest = &mut all[..];
    for part in parts {
        let (values, next) = std::mem::take(&mut rest).split_at_mut(part.count);
        let mut data = part.data;
        for &(size, step, lowest) in part.tables {
            let row = &data[bits.get(size) as usize * part.count..];
            for (value, &index) in values.iter_mut().zip(row) {
                *value += PI * lowest + step * f64::from(index);
            }
            data = &data[part.count << size..];
        }
        rest = next;
    }
    all
}

/// How a stream codes its lines.
#[derive(Clone, Copy)]
pub struct Coding {
    /// 10 or 16.
    pub count: usize,
    /// Which of two means they are apart from.
    pub mean: usize,
    /// Which of two tables goes between those of three frames.
    pub ways: usize,
}

impl Coding {
    fn mean(&self) -> &'static [f64] {
        if self.count == 10 { &MEANS_10[self.mean] } else { &MEANS_16[self.mean] }
    }

    /// Lines at even distances: those before the first ones.
    pub fn flat(&self) -> Lines {
        std::array::from_fn(|i| PI * (i + 1) as f64 / (self.count + 1) as f64)
    }

    /// The lines of a frame.
    pub fn one(&self, bits: &mut Bits) -> Lines {
        let mut lines: Lines = read(bits, if self.count == 10 { TEN } else { SIXTEEN });
        for (line, mean) in lines.iter_mut().zip(self.mean()) {
            *line += mean;
        }
        self.settle(&mut lines);
        lines
    }

    /// The lines of three frames together: those of the last one, and how far
    /// the others are from the way there from `before`.
    pub fn three(&self, bits: &mut Bits, before: &Lines) -> [Lines; 3] {
        let last: Lines = read(bits, if self.count == 10 { TEN } else { SIXTEEN });
        let way = bits.get(5) as usize;
        let steps: [f64; 2 * LINES] = read(bits, if self.count == 10 { STEPS_TEN } else { STEPS_SIXTEEN });
        let part = |frame: usize, i: usize| match (self.count, self.ways) {
            (10, 0) => WAYS_10_A[way][frame][i],
            (10, _) => WAYS_10_B[way][frame][i],
            (_, 0) => WAYS_16_A[way][frame][i],
            _ => WAYS_16_B[way][frame][i],
        };
        let mut all = [[0.0; LINES]; 3];
        for (i, mean) in self.mean().iter().enumerate() {
            let far = before[i] - mean - last[i];
            for frame in 0..2 {
                all[frame][i] = mean + (part(frame, i) * far + last[i] - steps[2 * i + frame]);
            }
            all[2][i] = last[i] + mean;
        }
        all.iter_mut().for_each(|lines| self.settle(lines));
        all
    }

    /// Puts the lines in order and keeps them apart, for the filter to be a
    /// stable one.
    fn settle(&self, lines: &mut Lines) {
        let lines = &mut lines[..self.count];
        let mut lowest = 0.0015 * PI;
        for line in &mut *lines {
            *line = line.max(lowest);
            lowest = *line + 0.0125 * PI;
        }
        if let Some(last) = lines.last_mut() {
            *last = last.min(0.9985 * PI);
        }
        lines.sort_unstable_by(f64::total_cmp);
    }

    /// The filter of the lines `part` of the way from some to others.
    pub fn filter(&self, from: &Lines, to: &Lines, part: f64) -> Filter {
        let cosines: Lines = std::array::from_fn(|i| (from[i] + part * (to[i] - from[i])).cos());
        let half = self.count / 2;
        let (even, odd) = (product(&cosines, 0, half), product(&cosines, 1, half));
        let mut filter = [0.0; LINES];
        for i in 0..half {
            let (sum, difference) = (even[i + 1] + even[i], odd[i + 1] - odd[i]);
            filter[i] = 0.5 * (sum + difference);
            filter[self.count - 1 - i] = 0.5 * (sum - difference);
        }
        filter
    }
}

/// The first half of the product of 1 - 2·cos·z + z² for every second line.
fn product(cosines: &Lines, first: usize, half: usize) -> [f64; LINES / 2 + 1] {
    let mut all = [0.0; LINES / 2 + 1];
    all[0] = 1.0;
    for i in 1..=half {
        let middle = -2.0 * cosines[first + 2 * (i - 1)];
        // The product is symmetric: what falls past its middle is what falls
        // before.
        all[i] = middle * all[i - 1] + if i > 1 { 2.0 * all[i - 2] } else { 0.0 };
        for j in (1..i).rev() {
            all[j] += middle * all[j - 1] + if j > 1 { all[j - 2] } else { 0.0 };
        }
    }
    all
}
