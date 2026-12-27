//! From one number of bands to another (tables 8.46 to 8.48 of 8.6.4, as in
//! FFmpeg's `aacps.c`, LGPL-2.1+). Any of them works for the phases too,
//! which have the first bands only: the rest are zeros.

use super::data::BANDS;

/// For each of the 34 bands, the one of the 20 that it takes, or the two whose
/// mean it does.
#[rustfmt::skip]
const FROM_20: [(usize, usize); BANDS] = [
    (0, 0), (0, 1), (1, 1), (2, 2), (2, 3), (3, 3), (4, 4), (4, 4), (5, 5), (5, 5), (6, 6), (7, 7), (8, 8), (8, 8),
    (9, 9), (9, 9), (10, 10), (11, 11), (12, 12), (13, 13), (14, 14), (14, 14), (15, 15), (15, 15), (16, 16),
    (16, 16), (17, 17), (17, 17), (18, 18), (18, 18), (18, 18), (18, 18), (19, 19), (19, 19),
];

/// And of the 10.
#[rustfmt::skip]
const FROM_10: [usize; BANDS] = [
    0, 0, 0, 1, 1, 1, 2, 2, 2, 2, 3, 3, 4, 4, 4, 4, 5, 5, 6, 6, 7, 7, 7, 7, 8, 8, 8, 8, 9, 9, 9, 9, 9, 9,
];

/// 34 bands out of 20.
pub fn widen(x: &[f64; BANDS]) -> [f64; BANDS] {
    FROM_20.map(|(a, b)| (x[a] + x[b]) / 2.0)
}

/// 20 bands out of 34.
#[rustfmt::skip]
pub fn narrow(x: &[f64; BANDS]) -> [f64; BANDS] {
    let mut y = [0.0; BANDS];
    y[..20].copy_from_slice(&[
        (2.0 * x[0] + x[1]) / 3.0, (x[1] + 2.0 * x[2]) / 3.0, (2.0 * x[3] + x[4]) / 3.0, (x[4] + 2.0 * x[5]) / 3.0,
        (x[6] + x[7]) / 2.0, (x[8] + x[9]) / 2.0, x[10], x[11], (x[12] + x[13]) / 2.0, (x[14] + x[15]) / 2.0,
        x[16], x[17], x[18], x[19], (x[20] + x[21]) / 2.0, (x[22] + x[23]) / 2.0, (x[24] + x[25]) / 2.0,
        (x[26] + x[27]) / 2.0, (x[28] + x[29] + x[30] + x[31]) / 4.0, (x[32] + x[33]) / 2.0,
    ]);
    y
}

/// Values that came in `count` bands (10, 20 or 34; 5, 11 or 17 of a phase),
/// in 34 or in 20. Of a mean, the whole part.
pub fn spread(values: &[i32; BANDS], count: usize, many: bool) -> [i32; BANDS] {
    let whole = |mean: fn(&[f64; BANDS]) -> [f64; BANDS]| mean(&values.map(f64::from)).map(|x| x as i32);
    match (count, many) {
        (5 | 10, true) => FROM_10.map(|from| values[from]),
        (11 | 20, true) => whole(widen),
        (5 | 10, false) => std::array::from_fn(|band| if band < 20 { values[band / 2] } else { 0 }),
        (17 | 34, false) => whole(narrow),
        _ => *values,
    }
}

/// The last values, when what comes next leans on them in another number of
/// bands.
pub fn recount(values: &mut [i32; BANDS], old: usize, new: usize) {
    if old == new || old == 0 {
        return;
    }
    *values = spread(values, old, matches!(new, 17 | 34));
    if matches!(new, 5 | 10) {
        *values = std::array::from_fn(|band| if band < 10 { values[2 * band] } else { 0 });
    }
}
