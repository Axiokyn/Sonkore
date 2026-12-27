//! Numbers every decoder shares, worked out once.

pub mod bands;
pub mod huffman;

use std::sync::LazyLock;

use crate::huffman::Book;

/// The largest value a coefficient can have: 4 bits and 8 more of prefix.
pub const LARGEST: usize = 8191;
/// Where a gain of 1 is in [`Tables::gains`].
pub const UNITY: i32 = 200;

pub struct Tables {
    pub spectrum: [Book; 11],
    pub scale: Book,
    /// The four values of each code of books 1 and 2 (with their sign), and 3
    /// and 4.
    pub signed_fours: Vec<[i16; 4]>,
    pub fours: Vec<[i16; 4]>,
    /// The two values of each code of books 5 and 6 (with their sign).
    pub signed_twos: Vec<[i16; 2]>,
    /// i^(4/3).
    pub powers: Vec<f64>,
    /// 2^((i - UNITY)/4).
    pub gains: Vec<f64>,
}

pub static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let digits = |i: usize, base: usize| [i / base.pow(3), i / base.pow(2) % base, i / base % base, i % base];
    Tables {
        spectrum: huffman::SPECTRUM.map(|(lens, codes)| {
            let codes = lens.iter().zip(codes).enumerate();
            Book::new(codes.map(|(i, (&len, &code))| (i as u16, u32::from(len), u32::from(code))), 9)
        }),
        scale: {
            let (lens, codes) = huffman::SCALE;
            Book::new(lens.iter().zip(codes).enumerate().map(|(i, (&len, &code))| (i as u16, u32::from(len), code)), 9)
        },
        signed_fours: (0..81).map(|i| digits(i, 3).map(|v| v as i16 - 1)).collect(),
        fours: (0..81).map(|i| digits(i, 3).map(|v| v as i16)).collect(),
        signed_twos: (0..81).map(|i| [(i / 9) as i16 - 4, (i % 9) as i16 - 4]).collect(),
        powers: (0..=LARGEST + 60).map(|i| (i as f64).cbrt() * i as f64).collect(),
        gains: (0..=2 * UNITY).map(|i| f64::exp2(f64::from(i - UNITY) / 4.0)).collect(),
    }
});
