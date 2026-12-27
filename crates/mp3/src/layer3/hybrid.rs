//! From the frequencies of a granule to 18 samples of each of the 32 bands.

use super::Block;
use crate::synthesis::{fourth_kind, product};
use std::f64::consts::PI;
use std::sync::LazyLock;

/// What each granule leaves for the next one to add, by band.
pub type Overlap = [[f64; 18]; 32];

struct Tables {
    /// For each kind of block, its window over the two halves of the
    /// transform, with the signs that unfold it.
    windows: [[[f64; 18]; 2]; 4],
    short_window: [f64; 12],
    long: [[f64; 18]; 18],
    short: [[f64; 6]; 6],
    /// The butterflies that undo what neighbouring bands leak into each other.
    alias: [[f64; 2]; 8],
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let slope = |i: usize, len: f64| (PI / len * (i as f64 + 0.5)).sin();
    let window = |block: Block, i: usize| match (block, i) {
        (Block::Start, 18..=23) | (Block::Stop, 12..=17) => 1.0,
        (Block::Start, 24..=29) => slope(i - 18, 12.0),
        (Block::Stop, 6..=11) => slope(i - 6, 12.0),
        (Block::Start, 30..) | (Block::Stop, ..=5) => 0.0,
        _ => slope(i, 36.0),
    };
    // Only the first quarter keeps its sign.
    let sign = |i: usize, quarter: usize| if i < quarter { 1.0 } else { -1.0 };
    Tables {
        windows: [Block::Long, Block::Start, Block::Short, Block::Stop]
            .map(|block| [0, 18].map(|half| std::array::from_fn(|i| window(block, half + i) * sign(half + i, 9)))),
        short_window: std::array::from_fn(|i| slope(i, 12.0) * sign(i, 3)),
        long: fourth_kind(),
        short: fourth_kind(),
        alias: [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037f64].map(|c| {
            let norm = (1.0 + c * c).sqrt();
            [1.0 / norm, c / norm]
        }),
    }
});

/// `long`: how many bands are long blocks whatever `block` says (in a mixed
/// one). `used`: the frequencies from there up are zero.
pub fn run(x: &mut [f64; 576], used: usize, block: Block, long: usize, overlap: &mut Overlap, rows: &mut [[f64; 32]]) {
    let tables = &*TABLES;
    // Bands that have something; one more, because of the leaks.
    let bands = if used == 0 { 0 } else { (used.div_ceil(18) + 1).min(32) };
    let joined = if block == Block::Short { long } else { bands };
    for border in 1..joined.min(bands) {
        for (i, [cs, ca]) in tables.alias.iter().enumerate() {
            let (below, above) = (18 * border - 1 - i, 18 * border + i);
            (x[below], x[above]) = (x[below] * cs - x[above] * ca, x[above] * cs + x[below] * ca);
        }
    }
    for (band, (x, overlap)) in x.as_chunks::<18>().0.iter().zip(overlap).enumerate() {
        let (now, next) = if band >= bands {
            ([0.0; 18], [0.0; 18])
        } else if block == Block::Short && band >= long {
            short(x, tables)
        } else {
            let y = product(x, &tables.long);
            let [first, second] = &tables.windows[if band < long { Block::Long } else { block } as usize];
            let mut halves = ([0.0; 18], [0.0; 18]);
            for i in 0..9 {
                halves.0[i] = y[9 + i] * first[i];
                halves.0[9 + i] = y[17 - i] * first[9 + i];
                halves.1[i] = y[8 - i] * second[i];
                halves.1[9 + i] = y[i] * second[9 + i];
            }
            halves
        };
        // The odd bands come out with their frequencies upside down.
        let turn = if band % 2 == 1 { -1.0 } else { 1.0 };
        for (i, row) in rows.iter_mut().enumerate() {
            let sum = now[i] + overlap[i];
            row[band] = if i % 2 == 1 { sum * turn } else { sum };
        }
        *overlap = next;
    }
}

/// Three small transforms one after the other, in the middle of the block.
fn short(x: &[f64; 18], tables: &Tables) -> ([f64; 18], [f64; 18]) {
    let mut whole = [0.0; 36];
    for window in 0..3 {
        let y = product(&std::array::from_fn(|k| x[3 * k + window]), &tables.short);
        let out = &mut whole[6 + 6 * window..][..12];
        for (i, w) in tables.short_window.iter().enumerate() {
            out[i] += w * match i {
                ..3 => y[3 + i],
                3..9 => y[8 - i],
                _ => y[i - 9],
            };
        }
    }
    (std::array::from_fn(|i| whole[i]), std::array::from_fn(|i| whole[18 + i]))
}
