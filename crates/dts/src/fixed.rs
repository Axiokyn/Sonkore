//! From subbands to sound, in integers: the standard's own arithmetic, whose
//! roundings the lossless residual was made against. Nothing here may be
//! worked out in a better way.
//!
//! After FFmpeg's `dcadct.c`, `synth_filter.c` and `dcadsp.c` (LGPL-2.1 or
//! later; Copyright (C) 2016 foo86 and (C) 2006, 2010, 2012 its other
//! authors).

use crate::number::{clip, mul, norm};
use crate::tables::windows_fixed;

const SPAN: usize = 16;

/// What a channel's filter remembers.
#[derive(Clone)]
struct Past {
    ring: Vec<i32>,
    at: usize,
    next: Vec<i32>,
}

/// The filterbank of 32 subbands, at their rate or at a double one.
pub struct Bank {
    bands: usize,
    pasts: Vec<Past>,
}

impl Bank {
    pub fn new(bands: usize, channels: usize) -> Bank {
        let past = Past { ring: vec![0; bands * SPAN], at: 0, next: vec![0; bands] };
        Bank { bands, pasts: vec![past; channels] }
    }

    pub fn reset(&mut self) {
        for past in &mut self.pasts {
            past.ring.fill(0);
            past.next.fill(0);
        }
    }

    pub fn reset_channel(&mut self, ch: usize) {
        self.pasts[ch].ring.fill(0);
        self.pasts[ch].next.fill(0);
    }

    /// One sample of each of the 32 subbands into as many of sound as the
    /// filterbank has.
    pub fn turn(&mut self, ch: usize, input: &[i32; 32], perfect: bool, out: &mut [i32]) {
        let (window, bits): (&[i32], u32) = match (self.bands, perfect) {
            (64, _) => (&windows_fixed::WINDOW_64, 20),
            (_, true) => (&windows_fixed::PERFECT, 21),
            (_, false) => (&windows_fixed::NON_PERFECT, 21),
        };
        let (bands, half) = (self.bands, self.bands / 2);
        let past = &mut self.pasts[ch];
        past.at = (past.at + SPAN - 1) % SPAN;
        let turned = &mut past.ring[past.at * bands..][..bands];
        if bands == 64 {
            let mut wide = [0; 64];
            wide[..32].copy_from_slice(input);
            turned.copy_from_slice(&turn_64(&wide));
        } else {
            turned.copy_from_slice(&turn_32(input));
        }
        let mut sums = [[0i64; 32]; 4];
        for (now, next) in sums[0].iter_mut().zip(&past.next[..half]) {
            *now = i64::from(*next) << bits;
        }
        for (now, next) in sums[1].iter_mut().zip(&past.next[half..]) {
            *now = i64::from(*next) << bits;
        }
        for (i, window) in window.chunks_exact(2 * bands).enumerate() {
            let turned = &past.ring[(past.at + 2 * i) % SPAN * bands..][..bands];
            let (low, high) = turned.split_at(half);
            let [a, b, c, d] = &mut sums;
            for i in 0..half {
                a[i] += i64::from(window[i]) * i64::from(low[i]);
                b[i] += i64::from(window[half + i]) * i64::from(low[half - 1 - i]);
                c[i] += i64::from(window[2 * half + i]) * i64::from(high[i]);
                d[i] += i64::from(window[3 * half + i]) * i64::from(high[half - 1 - i]);
            }
        }
        for i in 0..half {
            out[i] = clip(norm(sums[0][i], bits));
            out[half + i] = clip(norm(sums[1][i], bits));
            past.next[i] = norm(sums[2][i], bits);
            past.next[half + i] = norm(sums[3][i], bits);
        }
    }
}

/// The bass channel at the rate of the others.
pub fn raise_bass(bass: &[i32], past: usize, out: &mut [i32]) {
    for (i, out) in out.chunks_exact_mut(64).enumerate() {
        let last = &bass[past + i - 7..=past + i];
        let (first, second) = out.split_at_mut(32);
        for (out, by) in first.iter_mut().zip(windows_fixed::LFE_64.chunks_exact(8)) {
            let sum = last.iter().rev().zip(by).map(|(&x, &c)| i64::from(x) * i64::from(c)).sum();
            *out = clip(norm(sum, 23));
        }
        for (out, by) in second.iter_mut().zip(windows_fixed::LFE_64.rchunks_exact(8)) {
            let sum = last.iter().zip(by).map(|(&x, &c)| i64::from(x) * i64::from(c)).sum();
            *out = clip(norm(sum, 23));
        }
    }
}

/// Doubles the rate of the bass channel in place: `sound` starts with half of
/// its length filled.
pub fn double_bass(sound: &mut [i32], last: &mut i32) {
    let half = sound.len() / 2;
    sound.copy_within(..half, half);
    let mix = |a: i32, b: i32| clip(norm(2097471 * i64::from(a) + 6291137 * i64::from(b), 23));
    for i in 0..half {
        let x = sound[half + i];
        // The place it goes to has been read already.
        sound[2 * i] = mix(x, *last);
        sound[2 * i + 1] = mix(*last, x);
        *last = x;
    }
}

/// Of each two of the input, their sum.
fn sums(input: &[i32], out: &mut [i32]) {
    for (out, x) in out.iter_mut().zip(input.chunks_exact(2)) {
        *out = x[0] + x[1];
    }
}

/// The same from one sample before.
fn sums_before(input: &[i32], out: &mut [i32]) {
    out[0] = input[0];
    for (out, x) in out[1..].iter_mut().zip(input[1..].chunks_exact(2)) {
        *out = x[0] + x[1];
    }
}

/// The even ones.
fn evens(input: &[i32], out: &mut [i32]) {
    for (out, x) in out.iter_mut().zip(input.chunks_exact(2)) {
        *out = x[0];
    }
}

/// Of each two odd ones, their sum.
fn odds(input: &[i32], out: &mut [i32]) {
    out[0] = input[1];
    for (i, out) in out.iter_mut().enumerate().skip(1) {
        *out = input[2 * i - 1] + input[2 * i + 1];
    }
}

fn clip_all(x: &mut [i32]) {
    x.iter_mut().for_each(|x| *x = clip(*x));
}

fn dct_a(input: &[i32], out: &mut [i32]) {
    #[rustfmt::skip]
    const COS: [[i32; 8]; 8] = [
        [8348215, 8027397, 7398092, 6484482, 5321677, 3954362, 2435084, 822227],
        [8027397, 5321677, 822227, -3954362, -7398092, -8348215, -6484482, -2435084],
        [7398092, 822227, -6484482, -8027397, -2435084, 5321677, 8348215, 3954362],
        [6484482, -3954362, -8027397, 822227, 8348215, 2435084, -7398092, -5321677],
        [5321677, -7398092, -2435084, 8348215, -822227, -8027397, 3954362, 6484482],
        [3954362, -8348215, 5321677, 2435084, -8027397, 6484482, 822227, -7398092],
        [2435084, -6484482, 8348215, -7398092, 3954362, 822227, -5321677, 8027397],
        [822227, -2435084, 3954362, -5321677, 6484482, -7398092, 8027397, -8348215],
    ];
    for (out, by) in out.iter_mut().zip(&COS) {
        *out = norm(input.iter().zip(by).map(|(&x, &c)| i64::from(x) * i64::from(c)).sum(), 23);
    }
}

fn dct_b(input: &[i32], out: &mut [i32]) {
    #[rustfmt::skip]
    const COS: [[i32; 7]; 8] = [
        [8227423, 7750063, 6974873, 5931642, 4660461, 3210181, 1636536],
        [6974873, 3210181, -1636536, -5931642, -8227423, -7750063, -4660461],
        [4660461, -3210181, -8227423, -5931642, 1636536, 7750063, 6974873],
        [1636536, -7750063, -4660461, 5931642, 6974873, -3210181, -8227423],
        [-1636536, -7750063, 4660461, 5931642, -6974873, -3210181, 8227423],
        [-4660461, -3210181, 8227423, -5931642, -1636536, 7750063, -6974873],
        [-6974873, 3210181, 1636536, -5931642, 8227423, -7750063, 4660461],
        [-8227423, 7750063, -6974873, 5931642, -4660461, 3210181, -1636536],
    ];
    for (out, by) in out.iter_mut().zip(&COS) {
        let rest: i64 = input[1..].iter().zip(by).map(|(&x, &c)| i64::from(x) * i64::from(c)).sum();
        *out = norm((i64::from(input[0]) << 23) + rest, 23);
    }
}

/// Both halves of the input together by sums and by differences, the second
/// ones backwards, times `by`.
fn fold(by: &[i32], input: &[i32], out: &mut [i32]) {
    let half = by.len() / 2;
    let (low, high) = input.split_at(half);
    for i in 0..half {
        out[i] = mul(by[i], low[i] + high[i], 23);
        out[half + i] = mul(by[half + i], low[half - 1 - i] - high[half - 1 - i], 23);
    }
}

/// The same with only the second half of the input times `by`.
fn fold_after(by: &[i32], input: &mut [i32], out: &mut [i32]) {
    let half = by.len();
    let (low, high) = input.split_at_mut(half);
    for (x, &by) in high.iter_mut().zip(by) {
        *x = mul(by, *x, 23);
    }
    for i in 0..half {
        out[i] = low[i] + high[i];
        out[half + i] = low[half - 1 - i] - high[half - 1 - i];
    }
}

#[rustfmt::skip]
const MOD_A: [i32; 16] = [
    4199362, 4240198, 4323885, 4454708, 4639772, 4890013, 5221943, 5660703,
    -6245623, -7040975, -8158494, -9809974, -12450076, -17261920, -28585092, -85479984,
];
#[rustfmt::skip]
const MOD_B: [i32; 8] = [
    4214598, 4383036, 4755871, 5425934, 6611520, 8897610, 14448934, 42791536,
];
#[rustfmt::skip]
const MOD_C: [i32; 32] = [
    1048892, 1051425, 1056522, 1064244, 1074689, 1087987, 1104313, 1123884,
    1146975, 1173922, 1205139, 1241133, 1282529, 1330095, 1384791, 1447815,
    -1520688, -1605358, -1704360, -1821051, -1959964, -2127368, -2332183, -2587535,
    -2913561, -3342802, -3931480, -4785806, -6133390, -8566050, -14253820, -42727120,
];
#[rustfmt::skip]
const MOD_64_A: [i32; 32] = [
    4195568, 4205700, 4226086, 4256977, 4298755, 4351949, 4417251, 4495537,
    4587901, 4695690, 4820557, 4964534, 5130115, 5320382, 5539164, 5791261,
    -6082752, -6421430, -6817439, -7284203, -7839855, -8509474, -9328732, -10350140,
    -11654242, -13371208, -15725922, -19143224, -24533560, -34264200, -57015280, -170908480,
];
#[rustfmt::skip]
const MOD_64_B: [i32; 16] = [
    4199362, 4240198, 4323885, 4454708, 4639772, 4890013, 5221943, 5660703,
    6245623, 7040975, 8158494, 9809974, 12450076, 17261920, 28585092, 85479984,
];
#[rustfmt::skip]
const MOD_64_C: [i32; 64] = [
    741511, 741958, 742853, 744199, 746001, 748262, 750992, 754197,
    757888, 762077, 766777, 772003, 777772, 784105, 791021, 798546,
    806707, 815532, 825054, 835311, 846342, 858193, 870912, 884554,
    899181, 914860, 931667, 949686, 969011, 989747, 1012012, 1035941,
    -1061684, -1089412, -1119320, -1151629, -1186595, -1224511, -1265719, -1310613,
    -1359657, -1413400, -1472490, -1537703, -1609974, -1690442, -1780506, -1881904,
    -1996824, -2128058, -2279225, -2455101, -2662128, -2909200, -3208956, -3579983,
    -4050785, -4667404, -5509372, -6726913, -8641940, -12091426, -20144284, -60420720,
];

/// Loud input is worked on with two bits less.
fn room(input: &[i32]) -> u32 {
    let sum: u32 = input.iter().fold(0, |sum, x| sum.wrapping_add(x.unsigned_abs()));
    if sum as i32 > 0x40_0000 { 2 } else { 0 }
}

/// The end of both transforms. What comes out is a cosine one of type IV of
/// the input, with two signs of each four turned, over the square root of a
/// quarter of the bands: first its second half, and then the first one
/// backwards.
fn finish<const N: usize>(input: &[i32; N], room: u32) -> [i32; N] {
    let x = input.map(|x| clip(x.wrapping_shl(room)));
    let half = N / 2;
    std::array::from_fn(|i| if i < half { clip(x[i] - x[N - 1 - i]) } else { clip(x[i - half] + x[N - 1 + half - i]) })
}

fn turn_32(input: &[i32; 32]) -> [i32; 32] {
    let room = room(input);
    let mut a = input.map(|x| if room > 0 { x + 2 >> 2 } else { x });
    let mut b = [0; 32];
    sums(&a, &mut b[..16]);
    sums_before(&a, &mut b[16..]);
    clip_all(&mut b);
    sums(&b[..16], &mut a[..8]);
    sums_before(&b[..16], &mut a[8..16]);
    evens(&b[16..], &mut a[16..24]);
    odds(&b[16..], &mut a[24..]);
    clip_all(&mut a);
    dct_a(&a[..8], &mut b[..8]);
    for at in [8, 16, 24] {
        dct_b(&a[at..at + 8], &mut b[at..at + 8]);
    }
    clip_all(&mut b);
    fold(&MOD_A, &b[..16], &mut a[..16]);
    fold_after(&MOD_B, &mut b[16..], &mut a[16..]);
    clip_all(&mut a);
    fold(&MOD_C, &a, &mut b);
    finish(&b, room)
}

fn turn_64(input: &[i32; 64]) -> [i32; 64] {
    let room = room(input);
    let mut a = input.map(|x| if room > 0 { x + 2 >> 2 } else { x });
    let mut b = [0; 64];
    sums(&a, &mut b[..32]);
    sums_before(&a, &mut b[32..]);
    clip_all(&mut b);
    sums(&b[..32], &mut a[..16]);
    sums_before(&b[..32], &mut a[16..32]);
    evens(&b[32..], &mut a[32..48]);
    odds(&b[32..], &mut a[48..]);
    clip_all(&mut a);
    sums(&a[..16], &mut b[..8]);
    sums_before(&a[..16], &mut b[8..16]);
    for at in [16, 32, 48] {
        evens(&a[at..at + 16], &mut b[at..at + 8]);
        odds(&a[at..at + 16], &mut b[at + 8..at + 16]);
    }
    clip_all(&mut b);
    dct_a(&b[..8], &mut a[..8]);
    for at in (8..64).step_by(8) {
        dct_b(&b[at..at + 8], &mut a[at..at + 8]);
    }
    clip_all(&mut a);
    fold(&MOD_A, &a[..16], &mut b[..16]);
    for at in [16, 32, 48] {
        fold_after(&MOD_B, &mut a[at..at + 16], &mut b[at..at + 16]);
    }
    clip_all(&mut b);
    fold(&MOD_64_A, &b[..32], &mut a[..32]);
    fold_after(&MOD_64_B, &mut b[32..], &mut a[32..]);
    clip_all(&mut a);
    fold(&MOD_64_C, &a, &mut b);
    finish(&b, room)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonkore_fft::Dct4;

    /// The integer transforms are the cosine one, but for their roundings.
    #[test]
    fn close_to_the_real_ones() {
        let mut state = 1u32;
        let mut next = |most: i32| {
            state = state.wrapping_mul(1103515245).wrapping_add(12345);
            (state >> 8) as i32 % (2 * most) - most
        };
        for loud in [1 << 10, 1 << 18, 1 << 20] {
            let input: [i32; 32] = std::array::from_fn(|_| next(loud));
            let mut wide = [0; 64];
            wide[..32].copy_from_slice(&input);
            let worst = |input: &[i32], turned: &[i32]| {
                let bands = input.len();
                let signed = |(i, &x): (usize, &i32)| f64::from(if i % 4 % 3 == 0 { x } else { -x });
                let input: Vec<f64> = input.iter().enumerate().map(signed).collect();
                let mut real = vec![0.0; bands];
                Dct4::new(bands).transform(&input, &mut real);
                let (first, second) = real.split_at(bands / 2);
                let gain = (4.0 / bands as f64).sqrt();
                second
                    .iter()
                    .chain(first.iter().rev())
                    .zip(turned)
                    .fold(0f64, |w, (r, &t)| w.max((r * gain - f64::from(t)).abs()))
            };
            let error = worst(&input, &turn_32(&input));
            assert!(error < 40.0, "32 bands, {loud}: {error}");
            let error = worst(&wide, &turn_64(&wide));
            assert!(error < 40.0, "64 bands, {loud}: {error}");
        }
    }
}
