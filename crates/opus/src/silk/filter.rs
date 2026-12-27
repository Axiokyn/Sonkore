//! The filter that gives the voice its vowels (section 4.2.7.5): from the line
//! spectral frequencies (LSF) of the packet to its coefficients. All of it in
//! integers, as the format defines it.

use super::fixed::{inverse, mul_top, mul16, mul32, root, round, round_long};
use super::tables::{
    COSINE, LSF_FIRST_NARROW, LSF_FIRST_ODDS_NARROW, LSF_FIRST_ODDS_WIDE, LSF_FIRST_WIDE, LSF_GAP_NARROW, LSF_GAP_WIDE,
    LSF_PREDICTION_NARROW, LSF_PREDICTION_WIDE, LSF_SECOND_NARROW, LSF_SECOND_WIDE, LSF_SELECT_NARROW, LSF_SELECT_WIDE,
    ORDER_10, ORDER_16,
};

/// The most coefficients in a filter.
pub const ORDER: usize = 16;

/// LSF in 1/32768 of half the sampling rate.
pub type Lsf = [i16; ORDER];
/// Coefficients in 1/4096.
pub type Filter = [i16; ORDER];

/// The tables of the narrow bands (8 and 12 kHz) or of the wide one.
pub struct Book {
    pub order: usize,
    step: i32,
    first: &'static [u8],
    pub odds: &'static [[u8; 32]; 2],
    select: &'static [u8],
    pub second: &'static [[u8; 9]; 8],
    prediction: &'static [u8],
    gap: &'static [i16],
}

pub static NARROW: Book = Book {
    order: 10,
    step: 11796,
    first: LSF_FIRST_NARROW.as_flattened(),
    odds: &LSF_FIRST_ODDS_NARROW,
    select: LSF_SELECT_NARROW.as_flattened(),
    second: &LSF_SECOND_NARROW,
    prediction: LSF_PREDICTION_NARROW.as_flattened(),
    gap: &LSF_GAP_NARROW,
};

pub static WIDE: Book = Book {
    order: 16,
    step: 9830,
    first: LSF_FIRST_WIDE.as_flattened(),
    odds: &LSF_FIRST_ODDS_WIDE,
    select: LSF_SELECT_WIDE.as_flattened(),
    second: &LSF_SECOND_WIDE,
    prediction: LSF_PREDICTION_WIDE.as_flattened(),
    gap: &LSF_GAP_WIDE,
};

impl Book {
    /// For a vector of the first stage and one coefficient: the table its second
    /// stage is read with, and how much it follows the next coefficient.
    pub fn choice(&self, first: usize, i: usize) -> (usize, i32) {
        let pair = self.select[(first * self.order + i) / 2] >> (4 * (i & 1));
        let row = (pair & 1) as usize * (self.order - 1);
        // The last coefficient has none to follow, and no value in the table.
        let prediction = self.prediction.get(row + i).copied().unwrap_or(0);
        ((pair >> 1 & 7) as usize, prediction as i32)
    }

    /// The LSF from their indices: the first stage and then one of each.
    pub fn decode(&self, first: usize, steps: &[i8; ORDER]) -> Lsf {
        let order = self.order;
        let mut lsf = [0; ORDER];
        for (lsf, &rough) in lsf.iter_mut().zip(&self.first[first * order..][..order]) {
            *lsf = (rough as i16) << 7;
        }
        // Where frequencies are close to each other they are coded finer.
        let near = |a: i32, b: i32| (1 << 17) / (b - a).max(1);
        let mut weights = [0; ORDER];
        for (i, weight) in weights[..order].iter_mut().enumerate() {
            let below = if i > 0 { lsf[i - 1] as i32 } else { 0 };
            let above = if i + 1 < order { lsf[i + 1] as i32 } else { 1 << 15 };
            *weight = (near(below, lsf[i] as i32) + near(lsf[i] as i32, above)).min(i16::MAX as i32);
        }
        let mut rest = 0;
        for i in (0..order).rev() {
            let followed = (rest * self.choice(first, i).1) >> 8;
            let step = steps[i] as i32;
            rest = followed + mul16((step << 10) - 102 * step.signum(), self.step);
            let moved = lsf[i] as i32 + (rest << 14) / root(weights[i] << 16);
            lsf[i] = moved.clamp(0, i16::MAX as i32) as i16;
        }
        self.separate(&mut lsf[..order]);
        lsf
    }

    /// Keeps the least distance between frequencies that makes the filter
    /// stable, moving them as little as possible.
    fn separate(&self, lsf: &mut [i16]) {
        let gap = |i: usize| self.gap[i] as i32;
        let order = lsf.len();
        for _ in 0..20 {
            let spare = |i: usize| {
                let below = if i > 0 { lsf[i - 1] as i32 } else { 0 };
                let above = if i < order { lsf[i] as i32 } else { 1 << 15 };
                above - below - gap(i)
            };
            // The first of the narrowest ones.
            let Some(worst) = (0..=order).min_by_key(|&i| spare(i)) else { return };
            if spare(worst) >= 0 {
                return;
            }
            if worst == 0 {
                lsf[0] = gap(0) as i16;
            } else if worst == order {
                lsf[order - 1] = ((1 << 15) - gap(order)) as i16;
            } else {
                let half = gap(worst) >> 1;
                let least = (0..worst).map(gap).sum::<i32>() + half;
                let most = (1 << 15) - (worst + 1..=order).map(gap).sum::<i32>() - half;
                let middle = round(lsf[worst - 1] as i32 + lsf[worst] as i32, 1).clamp(least, most);
                lsf[worst - 1] = (middle - half) as i16;
                lsf[worst] = lsf[worst - 1] + gap(worst) as i16;
            }
        }
        lsf.sort_unstable();
        lsf[0] = lsf[0].max(gap(0) as i16);
        for i in 1..order {
            lsf[i] = lsf[i].max(lsf[i - 1].saturating_add(gap(i) as i16));
        }
        lsf[order - 1] = lsf[order - 1].min(((1 << 15) - gap(order)) as i16);
        for i in (0..order - 1).rev() {
            lsf[i] = lsf[i].min(lsf[i + 1] - gap(i + 1) as i16);
        }
    }
}

/// The filter of some LSF, tamed if it would not be stable.
pub fn from_lsf(lsf: &[i16]) -> Filter {
    let order = lsf.len();
    let half = order / 2;
    // An order that loses less precision than the plain one.
    let places: &[u8] = if order == 16 { &ORDER_16 } else { &ORDER_10 };
    let mut cosines = [0; ORDER];
    for (&f, &place) in lsf.iter().zip(places) {
        let (at, between) = ((f >> 8) as usize, (f & 255) as i32);
        let cos = COSINE[at] as i32;
        cosines[place as usize] = round((cos << 8) + (COSINE[at + 1] as i32 - cos) * between, 4);
    }
    let sums = polynomial(&cosines[..order], 0);
    let differences = polynomial(&cosines[..order], 1);
    let mut wide = [0i32; ORDER];
    for k in 0..half {
        let sum = sums[k + 1].wrapping_add(sums[k]);
        let difference = differences[k + 1].wrapping_sub(differences[k]);
        wide[k] = 0i32.wrapping_sub(difference).wrapping_sub(sum);
        wide[order - 1 - k] = difference.wrapping_sub(sum);
    }
    let wide = &mut wide[..order];

    // They must fit in 16 bits.
    let mut fits = false;
    for _ in 0..10 {
        let (mut most, mut at) = (0, 0);
        for (i, x) in wide.iter().enumerate() {
            if x.wrapping_abs() > most {
                (most, at) = (x.wrapping_abs(), i);
            }
        }
        let most = round(most, 5);
        if most <= i16::MAX as i32 {
            fits = true;
            break;
        }
        let most = most.min(163838);
        let chirp = 65470 - ((most - i16::MAX as i32) << 14) / ((most * (at as i32 + 1)) >> 2);
        expand_wide(wide, chirp);
    }
    let mut filter = [0; ORDER];
    let narrow = |wide: &[i32], filter: &mut Filter| {
        for (to, x) in filter.iter_mut().zip(wide) {
            *to = round(*x, 5).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
    };
    narrow(wide, &mut filter);
    if !fits {
        for (x, a) in wide.iter_mut().zip(&filter) {
            *x = (*a as i32) << 5;
        }
    }
    for i in 0..16 {
        if inverse_gain(&filter[..order]) >= 107374 {
            break;
        }
        expand_wide(wide, 65536 - (2 << i));
        narrow(wide, &mut filter);
    }
    filter
}

fn polynomial(cosines: &[i32], from: usize) -> [i32; ORDER / 2 + 1] {
    let mut out = [0i32; ORDER / 2 + 1];
    let times = |a: i32, b: i32| round_long(a as i64 * b as i64, 16) as i32;
    out[0] = 1 << 16;
    out[1] = -cosines[from];
    for k in 1..cosines.len() / 2 {
        let cos = cosines[2 * k + from];
        out[k + 1] = (out[k - 1] << 1).wrapping_sub(times(cos, out[k]));
        for n in (2..=k).rev() {
            out[n] = out[n].wrapping_add(out[n - 2]).wrapping_sub(times(cos, out[n - 1]));
        }
        out[1] = out[1].wrapping_sub(cos);
    }
    out
}

fn chirps(mut chirp: i32) -> impl Iterator<Item = i32> {
    let less = chirp - 65536;
    std::iter::from_fn(move || {
        let now = chirp;
        chirp = chirp.wrapping_add(round(chirp.wrapping_mul(less), 16));
        Some(now)
    })
}

/// Widens the resonances of a filter, which makes them softer.
fn expand_wide(filter: &mut [i32], chirp: i32) {
    for (a, chirp) in filter.iter_mut().zip(chirps(chirp)) {
        *a = mul32(chirp, *a);
    }
}

pub fn expand(filter: &mut Filter, chirp: i32) {
    for (a, chirp) in filter.iter_mut().zip(chirps(chirp)) {
        *a = round(chirp.wrapping_mul(*a as i32), 16) as i16;
    }
}

/// How much energy the filter takes away when it is undone, in 1/2^30: zero if
/// it is not stable.
pub fn inverse_gain(filter: &[i16]) -> i32 {
    const LIMIT: u32 = 16773022;
    if filter.iter().map(|&a| a as i32).sum::<i32>() >= 4096 {
        return 0;
    }
    let mut now = [0; ORDER];
    for (to, &a) in now.iter_mut().zip(filter) {
        *to = (a as i32) << 12;
    }
    let mut gain = 1 << 30;
    for k in (0..filter.len()).rev() {
        if now[k].unsigned_abs() > LIMIT {
            return 0;
        }
        let reflection = -(now[k] << 7);
        let kept = (1 << 30) - mul_top(reflection, reflection);
        gain = mul_top(gain, kept) << 2;
        if k == 0 {
            break;
        }
        let bits = 32 - kept.leading_zeros();
        let back = inverse(kept, bits as i32 + 30);
        let before = now;
        for n in 0..k {
            let other = round_long(before[k - n - 1] as i64 * reflection as i64, 31) as i32;
            let less = before[n].saturating_sub(other);
            let Ok(new) = i32::try_from(round_long(less as i64 * back as i64, bits)) else { return 0 };
            now[n] = new;
        }
    }
    gain
}
