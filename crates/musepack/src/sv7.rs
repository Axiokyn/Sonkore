//! The frames of stream version 7: one after another with no whole bytes
//! between them, each with its length.

use std::sync::LazyLock;

use crate::bits::Bits;
use crate::book::Book;
use crate::tables::{PRECISION_7, SAMPLES_7, SCALE_7, SHARING_7};
use crate::{Band, Config, Error, Noise, Result, Steps};

/// A frame without its length: `len` bits of `data`, from bit `skip` on. (The
/// file's bytes have to be put in order first: they go in fours, the last one
/// first.)
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub skip: usize,
    pub len: usize,
}

impl Frame<'_> {
    pub(crate) fn bits(&self) -> Bits<'_> {
        Bits::new(self.data, self.skip)
    }

    pub(crate) fn end(&self) -> usize {
        self.skip + self.len
    }
}

/// The last scale of each band, from which the next frame counts its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scales([[i32; 32]; 2]);

impl Scales {
    /// What they are after a frame, without decoding it.
    pub fn follow(&mut self, config: &Config, frame: &Frame) {
        let mut bits = frame.bits();
        let mut after = *self;
        if side(&mut bits, config, &mut after, &mut [Band::default(); 32]).is_ok() && bits.pos <= frame.end() {
            *self = after;
        }
    }
}

struct Books {
    sharing: Book,
    scale: Book,
    precision: Book,
    samples: [[Book; 2]; 7],
}

static BOOKS: LazyLock<Books> = LazyLock::new(|| Books {
    sharing: Book::in_order(SHARING_7),
    scale: Book::in_order(SCALE_7),
    precision: Book::in_order(PRECISION_7),
    samples: SAMPLES_7.map(|pair| pair.map(Book::in_order)),
});

/// What comes before the samples. Returns how many bands there are.
pub fn side(bits: &mut Bits, config: &Config, scales: &mut Scales, bands: &mut [Band; 32]) -> Result<usize> {
    let books = &*BOOKS;
    let mut count = 0;
    let mut below = [0; 2];
    for (i, band) in bands[..config.bands].iter_mut().enumerate() {
        *band = Band::default();
        for (precision, below) in band.precision.iter_mut().zip(&mut below) {
            let change = if i == 0 { 4 } else { books.precision.read(bits) };
            *precision = if change == 4 { bits.get(4) as i32 } else { *below + change };
            if !(-1..=17).contains(precision) {
                return Err(Error("a precision that does not exist"));
            }
            *below = *precision;
        }
        if band.precision != [0; 2] {
            count = i + 1;
            band.mid_side = config.mid_side && bits.bit();
        }
    }
    let bands = &mut bands[..count];
    for band in &mut *bands {
        for ch in (0..2).filter(|&ch| band.precision[ch] != 0) {
            band.sharing[ch] = books.sharing.read(bits) as u8;
        }
    }
    let mut next = |before: i32| match books.scale.read(bits) {
        8 => bits.get(6) as i32,
        change => before + change,
    };
    for (i, band) in bands.iter_mut().enumerate() {
        for ch in (0..2).filter(|&ch| band.precision[ch] != 0) {
            let first = next(scales.0[ch][i]);
            let second = if band.sharing[ch] & 2 == 0 { next(first) } else { first };
            let third = if band.sharing[ch] & 1 == 0 { next(second) } else { second };
            band.scales[ch] = [first, second, third];
            scales.0[ch][i] = third;
        }
    }
    Ok(count)
}

pub fn samples(bits: &mut Bits, bands: &[Band], steps: &mut [Steps; 32], noise: &mut Noise) {
    let books = &BOOKS.samples;
    for (band, steps) in bands.iter().zip(steps) {
        for (&precision, steps) in band.precision.iter().zip(steps) {
            match precision {
                0 => {}
                -1 => steps.iter_mut().for_each(|s| *s = noise.next()),
                1 => {
                    let book = &books[0][bits.get(1) as usize];
                    for three in steps.chunks_exact_mut(3) {
                        let v = book.read(bits);
                        three.copy_from_slice(&[v % 3, v / 3 % 3, v / 9].map(|v| f64::from(v - 1)));
                    }
                }
                2 => {
                    let book = &books[1][bits.get(1) as usize];
                    for two in steps.chunks_exact_mut(2) {
                        let v = book.read(bits);
                        two.copy_from_slice(&[v % 5, v / 5].map(|v| f64::from(v - 2)));
                    }
                }
                3..=7 => {
                    let book = &books[precision as usize - 1][bits.get(1) as usize];
                    steps.iter_mut().for_each(|s| *s = f64::from(book.read(bits)));
                }
                _ => {
                    let len = precision as u32 - 1;
                    let zero = (1 << (len - 1)) - 1;
                    steps.iter_mut().for_each(|s| *s = f64::from(bits.get(len) as i32 - zero));
                }
            }
        }
    }
}
