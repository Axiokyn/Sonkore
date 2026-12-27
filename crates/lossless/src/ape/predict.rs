//! The predictors of files since 3.93: adaptive filters of 16 to 1280 taps,
//! by level, then one of a few taps that also hears the other channel.
//!
//! The encoder did its sums in 32 bits that go around, and so must these:
//! they are done in 64 and cut ([`Depth::cut`]).

/// The width of the sums, by the samples': 32 bits up to 24, else 64.
pub trait Depth {
    /// Of the filters' history and weights.
    type Tap: Copy + Default;
    const WIDE: bool;

    /// The history times the weights, which then learn `delta` against the
    /// sign of `input`.
    fn learn<const N: usize>(
        history: &[Self::Tap; N],
        weights: &mut [Self::Tap; N],
        delta: &[Self::Tap; N],
        input: i64,
    ) -> i64;
    fn tap(value: i32) -> Self::Tap;
    fn halve(tap: &mut Self::Tap);

    /// What the encoder's integers kept of a sum.
    #[inline(always)]
    fn cut(value: i64) -> i64 {
        if Self::WIDE { value } else { i64::from(value as i32) }
    }
}

/// Samples up to 24 bits.
pub struct Narrow;
/// Samples of 32 bits.
pub struct Wide;

/// One pass over a filter: `$sum` of history and weights, and `$learn` for
/// each weight and its delta.
macro_rules! pass {
    ($history:ident, $weights:ident, $delta:ident, $zero:expr, $sum:expr, $learn:expr) => {{
        let mut total = $zero;
        for ((weight, &past), &delta) in $weights.iter_mut().zip($history).zip($delta) {
            total = $sum(total, past, *weight);
            *weight = $learn(*weight, delta);
        }
        i64::from(total)
    }};
}

impl Depth for Narrow {
    type Tap = i16;
    const WIDE: bool = false;

    #[inline(always)]
    fn learn<const N: usize>(history: &[i16; N], weights: &mut [i16; N], delta: &[i16; N], input: i64) -> i64 {
        let sum = |total: i32, a: i16, b: i16| total.wrapping_add(i32::from(a) * i32::from(b));
        match input {
            0 => pass!(history, weights, delta, 0i32, sum, |w: i16, _| w),
            ..0 => pass!(history, weights, delta, 0i32, sum, i16::wrapping_add),
            _ => pass!(history, weights, delta, 0i32, sum, i16::wrapping_sub),
        }
    }

    #[inline(always)]
    fn tap(value: i32) -> i16 {
        value as i16
    }

    #[inline(always)]
    fn halve(tap: &mut i16) {
        *tap >>= 1;
    }
}

/// [`Narrow`] with AVX2, three times as fast: only for a processor that has
/// it.
#[cfg(target_arch = "x86_64")]
pub struct Avx2;

#[cfg(target_arch = "x86_64")]
impl Depth for Avx2 {
    type Tap = i16;
    const WIDE: bool = false;

    #[inline(always)]
    fn learn<const N: usize>(history: &[i16; N], weights: &mut [i16; N], delta: &[i16; N], input: i64) -> i64 {
        // SAFETY: who chooses this `Depth` has checked for AVX2.
        unsafe { learn_avx2(history, weights, delta, input.signum() as i16) }
    }

    #[inline(always)]
    fn tap(value: i32) -> i16 {
        value as i16
    }

    #[inline(always)]
    fn halve(tap: &mut i16) {
        *tap >>= 1;
    }
}

/// [`Depth::learn`], 16 taps at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn learn_avx2<const N: usize>(history: &[i16; N], weights: &mut [i16; N], delta: &[i16; N], sign: i16) -> i64 {
    use std::arch::x86_64::*;
    const { assert!(N.is_multiple_of(16)) };
    let sign = _mm256_set1_epi16(sign);
    let mut total = _mm256_setzero_si256();
    for i in (0..N).step_by(16) {
        // SAFETY: i + 16 <= N, the length of the three.
        let (past, delta, at) = unsafe {
            let at = weights.as_mut_ptr().add(i).cast::<__m256i>();
            (_mm256_loadu_si256(history.as_ptr().add(i).cast()), _mm256_loadu_si256(delta.as_ptr().add(i).cast()), at)
        };
        // SAFETY: the same.
        let weight = unsafe { _mm256_loadu_si256(at) };
        total = _mm256_add_epi32(total, _mm256_madd_epi16(past, weight));
        let weight = _mm256_sub_epi16(weight, _mm256_sign_epi16(delta, sign));
        // SAFETY: the same.
        unsafe { _mm256_storeu_si256(at, weight) };
    }
    let half = _mm_add_epi32(_mm256_castsi256_si128(total), _mm256_extracti128_si256::<1>(total));
    let half = _mm_hadd_epi32(half, half);
    i64::from(_mm_cvtsi128_si32(_mm_hadd_epi32(half, half)))
}

impl Depth for Wide {
    type Tap = i32;
    const WIDE: bool = true;

    #[inline(always)]
    fn learn<const N: usize>(history: &[i32; N], weights: &mut [i32; N], delta: &[i32; N], input: i64) -> i64 {
        // (Only the sum is of 64 bits, not the products.)
        let sum = |total: i64, a: i32, b: i32| total.wrapping_add(i64::from(a.wrapping_mul(b)));
        match input {
            0 => pass!(history, weights, delta, 0i64, sum, |w: i32, _| w),
            ..0 => pass!(history, weights, delta, 0i64, sum, i32::wrapping_add),
            _ => pass!(history, weights, delta, 0i64, sum, i32::wrapping_sub),
        }
    }

    #[inline(always)]
    fn tap(value: i32) -> i32 {
        value
    }

    #[inline(always)]
    fn halve(tap: &mut i32) {
        *tap >>= 1;
    }
}

/// An adaptive filter: what it predicts from the last samples is added to
/// the next one, and its weights follow the signs.
struct Filter<D: Depth> {
    order: usize,
    shift: u32,
    /// Before 3.98 the weights learned in another way.
    old: bool,
    /// See `Job::interim`.
    interim: bool,
    weights: Vec<D::Tap>,
    /// The last samples (16 bits of them) and how much each teaches, ending
    /// before `at`; moved back to the start when they reach the end.
    history: Vec<D::Tap>,
    delta: Vec<D::Tap>,
    at: usize,
    /// How loud it has been.
    average: i64,
}

/// Samples kept past a filter's order before moving them back.
const ROOM: usize = 1024;

impl<D: Depth> Filter<D> {
    fn new(order: usize, shift: u32, old: bool, interim: bool) -> Self {
        let empty = || vec![D::Tap::default(); order + ROOM];
        let weights = vec![D::Tap::default(); order];
        Filter { order, shift, old, interim, weights, history: empty(), delta: empty(), at: order, average: 0 }
    }

    /// Undoes the filter in all of `values`.
    #[inline(always)]
    fn run(&mut self, values: &mut [i64]) {
        // (Knowing how many taps there are makes it twice as fast.)
        match self.order {
            16 => self.pass::<16>(values),
            32 => self.pass::<32>(values),
            64 => self.pass::<64>(values),
            256 => self.pass::<256>(values),
            _ => self.pass::<1280>(values),
        }
    }

    #[inline(always)]
    fn pass<const N: usize>(&mut self, values: &mut [i64]) {
        for value in values {
            *value = self.sample::<N>(*value);
        }
    }

    #[inline(always)]
    fn sample<const N: usize>(&mut self, input: i64) -> i64 {
        if self.at == self.history.len() {
            self.history.copy_within(ROOM.., 0);
            self.delta.copy_within(ROOM.., 0);
            self.at = self.order;
        }
        let at = self.at;
        let history = self.history[..at].last_chunk::<N>().expect("room for the order");
        let delta = self.delta[..at].last_chunk::<N>().expect("room for the order");
        let weights = self.weights.first_chunk_mut::<N>().expect("a weight for each");
        let sum = D::learn(history, weights, delta, input);
        let half = 1 << (self.shift - 1);
        let sum = if self.interim { sum + half } else { D::cut(sum.wrapping_add(half)) };
        let output = D::cut(input.wrapping_add(sum >> self.shift));
        let size = D::cut(output.wrapping_abs());
        let recent = &mut self.delta[at - 8..=at];
        if self.old {
            let teach = if output == 0 { 0 } else { (output >> 28 & 8) - 4 };
            recent[8] = D::tap(teach as i32);
            D::halve(&mut recent[4]);
            D::halve(&mut recent[0]);
        } else {
            let average = self.average;
            let teach = if size > D::cut(average.wrapping_mul(3)) {
                (output >> 25 & 64) - 32
            } else if size > D::cut(average.wrapping_mul(4)) / 3 {
                (output >> 26 & 32) - 16
            } else if size > 0 {
                (output >> 27 & 16) - 8
            } else {
                0
            };
            recent[8] = D::tap(teach as i32);
            self.average = average.wrapping_add(size.wrapping_sub(average) / 16);
            D::halve(&mut recent[7]);
            D::halve(&mut recent[6]);
            D::halve(&mut recent[0]);
        }
        self.history[at] = D::tap(output.clamp(-0x8000, 0x7FFF) as i32);
        self.at += 1;
        output
    }
}

/// The filters of a level, in the order in which they are undone.
fn filters<D: Depth>(level: u16, old: bool, interim: bool) -> Vec<Filter<D>> {
    let orders: &[(usize, u32)] = match level {
        2000 => &[(16, 11)],
        3000 => &[(64, 11)],
        4000 => &[(32, 10), (256, 13)],
        5000 => &[(16, 11), (256, 13), (1280, 15)],
        _ => &[],
    };
    orders.iter().map(|&(order, shift)| Filter::new(order, shift, old, interim)).collect()
}

/// 1 for what is negative, -1 for the rest: as a weight learns it. (Bit 31,
/// also of the sums of 64 bits.)
#[inline(always)]
fn against(value: i64) -> i64 {
    (value >> 30 & 2) - 1
}

/// A filter that gives back most of the sample before: 31/32 of it.
#[inline(always)]
fn near<D: Depth>(last: i32) -> i64 {
    D::cut(i64::from(last) * 31) >> 5
}

/// Since 3.95.
pub struct Predictor<D: Depth> {
    filters: Vec<Filter<D>>,
    interim: bool,
    /// The last sample before [`near`], then how the last ones changed; and
    /// which way each teaches its weight.
    own: [i64; 4],
    own_signs: [i64; 4],
    own_weights: [i64; 4],
    /// The same of the other channel.
    other: [i64; 5],
    other_signs: [i64; 5],
    other_weights: [i64; 5],
    current: i64,
    last: i32,
    last_other: i32,
}

/// Puts `value` first and its change since the last time second.
#[inline(always)]
fn push<D: Depth, const N: usize>(values: &mut [i64; N], signs: &mut [i64; N], value: i64) {
    let change = D::cut(value.wrapping_sub(values[0]));
    values.copy_within(1..N - 1, 2);
    signs.copy_within(1..N - 1, 2);
    (values[0], values[1]) = (value, change);
    for i in 0..2 {
        signs[i] = if values[i] == 0 { 0 } else { against(values[i]) };
    }
}

#[inline(always)]
fn total<const N: usize>(values: &[i64; N], weights: &[i64; N]) -> i64 {
    (0..N).fold(0, |total: i64, i| total.wrapping_add(values[i].wrapping_mul(weights[i])))
}

impl<D: Depth> Predictor<D> {
    pub fn new(version: u16, level: u16, interim: bool) -> Self {
        Predictor {
            filters: filters(level, version < 3980, interim),
            interim,
            own: [0; 4],
            own_signs: [0; 4],
            own_weights: [360, 317, -109, 98],
            other: [0; 5],
            other_signs: [0; 5],
            other_weights: [0; 5],
            current: 0,
            last: 0,
            last_other: 0,
        }
    }

    /// The filters, which only hear their own channel.
    #[inline(always)]
    pub fn filter(&mut self, codes: &mut [i64]) {
        codes.iter_mut().for_each(|code| *code = D::cut(*code));
        for filter in &mut self.filters {
            filter.run(codes);
        }
    }

    /// A sample, from what [`Predictor::filter`] left and the other channel.
    #[inline(always)]
    pub fn sample(&mut self, value: i64, other: i32) -> i32 {
        push::<D, 4>(&mut self.own, &mut self.own_signs, self.current);
        let before = near::<D>(self.last_other);
        push::<D, 5>(&mut self.other, &mut self.other_signs, D::cut(i64::from(other).wrapping_sub(before)));
        self.last_other = other;

        let own = total(&self.own, &self.own_weights);
        let others = total(&self.other, &self.other_weights);
        let predicted = if self.interim {
            own.wrapping_add(others >> 1)
        } else {
            D::cut(D::cut(own).wrapping_add(D::cut(others) >> 1))
        };
        self.current = D::cut(value.wrapping_add(predicted >> 10));

        let direction = -value.signum();
        for (weight, sign) in self.own_weights.iter_mut().zip(&self.own_signs) {
            *weight += sign * direction;
        }
        for (weight, sign) in self.other_weights.iter_mut().zip(&self.other_signs) {
            *weight += sign * direction;
        }
        self.last = self.current.wrapping_add(near::<D>(self.last)) as i32;
        self.last
    }
}

/// From 3.93 to 3.94.
pub struct Predictor393 {
    filters: Vec<Filter<Narrow>>,
    history: [i32; 4],
    weights: [i32; 4],
    last: i32,
}

impl Predictor393 {
    pub fn new(level: u16) -> Self {
        Predictor393 { filters: filters(level, true, false), history: [0; 4], weights: [360, 317, -109, 98], last: 0 }
    }

    #[inline(always)]
    pub fn filter(&mut self, codes: &mut [i64]) {
        for filter in &mut self.filters {
            filter.run(codes);
        }
    }

    #[inline(always)]
    pub fn sample(&mut self, value: i32) -> i32 {
        let [a, b, c, d] = self.history;
        let parts = [a, a.wrapping_sub(b), b.wrapping_sub(c), c.wrapping_sub(d)];
        let sum = (0..4).fold(0i32, |sum, i| sum.wrapping_add(parts[i].wrapping_mul(self.weights[i])));
        let current = value.wrapping_add(sum >> 9);
        for (weight, part) in self.weights.iter_mut().zip(parts) {
            *weight -= ((part >> 30 & 2) - 1) * value.signum();
        }
        self.history = [current, a, b, c];
        self.last = current.wrapping_add(self.last.wrapping_mul(31) >> 5);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The filters give the same whatever the processor.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_changes_nothing() {
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut seed = 1u32;
        let codes: Vec<i64> = (0..6000)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Quiet, loud, nothing, and what no encoder writes.
                let value = seed as i32 >> [26, 15, 31, 0][i / 1500];
                if i / 1500 == 2 { 0 } else { i64::from(value) }
            })
            .collect();
        for (level, version) in [(2000, 3990), (3000, 3990), (4000, 3970), (5000, 3990)] {
            let (mut plain, mut fast) = (codes.clone(), codes.clone());
            Predictor::<Narrow>::new(version, level, false).filter(&mut plain);
            Predictor::<Avx2>::new(version, level, false).filter(&mut fast);
            assert!(plain == fast, "level {level}");
            assert!(plain != codes);
        }
    }
}
