//! The packets of stream version 8: several frames each, of which only the
//! first one says everything whole.

use std::sync::LazyLock;

use crate::bits::Bits;
use crate::book::Book;
use crate::tables::{BANDS_8, HIGH_8, ONES_8, PRECISION_8, SAMPLES_8, SCALE_8, SHARING_8, THREES_8, TWOS_8};
use crate::{Band, Config, Noise, Steps};

struct Books {
    bands: Book,
    ones: Book,
    high: Book,
    sharing: [Book; 2],
    scale: [Book; 2],
    precision: [Book; 2],
    threes: [Book; 2],
    twos: [Book; 2],
    samples: [[Book; 4]; 2],
}

static BOOKS: LazyLock<Books> = LazyLock::new(|| Books {
    bands: Book::of(&BANDS_8),
    ones: Book::of(&ONES_8),
    high: Book::of(&HIGH_8),
    sharing: SHARING_8.each_ref().map(Book::of),
    scale: SCALE_8.each_ref().map(Book::of),
    precision: PRECISION_8.each_ref().map(Book::of),
    threes: THREES_8.each_ref().map(Book::of),
    twos: TWOS_8.each_ref().map(Book::of),
    samples: SAMPLES_8.each_ref().map(|four| four.each_ref().map(Book::of)),
});

/// `CHOICES[k][n]`: in how many ways k things of n can be chosen.
pub static CHOICES: LazyLock<[[u32; 33]; 17]> = LazyLock::new(|| {
    let mut c = [[0; 33]; 17];
    c[0] = [1; 33];
    for k in 1..17 {
        for n in 1..33 {
            c[k][n] = c[k][n - 1] + c[k - 1][n - 1];
        }
    }
    c
});

/// What a frame of a packet needs from the one before it.
#[derive(Default)]
pub struct State {
    /// How many bands it had; none before the first frame.
    bands: Option<usize>,
    /// Each band's last scale, or none if it has not had any in this packet.
    scales: [[Option<i32>; 32]; 2],
}

/// Which `count` of the lowest `size` bits are ones.
fn mask(bits: &mut Bits, size: u32, count: u32) -> u32 {
    if count == 0 || count >= size {
        return if count == 0 { 0 } else { !0 };
    }
    // (The fewer of the two are said: the ones or the zeros.)
    let few = count.min(size - count);
    let mut left = few as usize;
    let mut code = bits.one_of(CHOICES[left][size as usize]);
    let mut mask = 0;
    let mut n = size;
    while left > 0 && n > 0 {
        n -= 1;
        let below = CHOICES[left][n as usize];
        if code >= below {
            mask |= 1 << n;
            code -= below;
            left -= 1;
        }
    }
    if 2 * count > size { !mask } else { mask }
}

/// Reads a frame. Returns how many bands it has, or None if it makes no sense.
pub fn frame(
    bits: &mut Bits,
    config: &Config,
    state: &mut State,
    bands: &mut [Band; 32],
    steps: &mut [Steps; 32],
    noise: &mut Noise,
) -> Option<usize> {
    let books = &*BOOKS;
    let count = match state.bands {
        None => bits.one_of(config.bands as u32 + 2) as usize,
        Some(before) => (before + books.bands.read(bits) as usize) % 33,
    };
    if count > (config.bands + 1).min(32) {
        return None;
    }
    state.bands = Some(count);
    let bands = &mut bands[..count];

    let mut above = [0; 2];
    for band in bands.iter_mut().rev() {
        for (precision, above) in band.precision.iter_mut().zip(&mut above) {
            // (Modulo 17: from -1 to 15.)
            let value = *above + books.precision[usize::from(*above > 2)].read(bits);
            *precision = if value > 15 { value - 17 } else { value };
            *above = *precision;
        }
        band.mid_side = false;
    }
    if config.mid_side {
        let with_sound = bands.iter().filter(|b| b.precision != [0; 2]).count() as u32;
        let count = bits.one_of(with_sound + 1);
        let mut mask = mask(bits, with_sound, count);
        for band in bands.iter_mut().rev().filter(|b| b.precision != [0; 2]) {
            band.mid_side = mask & 1 != 0;
            mask >>= 1;
        }
    }
    for band in &mut *bands {
        band.sharing = match band.precision {
            [0, 0] => [0; 2],
            [_, 0] => [books.sharing[0].read(bits) as u8, 0],
            [0, _] => [0, books.sharing[0].read(bits) as u8],
            _ => {
                let both = books.sharing[1].read(bits) as u8;
                [both >> 2, both & 3]
            }
        };
    }
    for (i, band) in bands.iter_mut().enumerate() {
        for ch in (0..2).filter(|&ch| band.precision[ch] != 0) {
            // Scales are from -6 to 121, and go round.
            let around = |before: i32, change: i32| ((before + change - 25) & 127) - 6;
            let first = match state.scales[ch][i] {
                None => bits.get(7) as i32 - 6,
                Some(before) => {
                    let change = books.scale[1].read(bits);
                    around(before, if change == 64 { 64 + bits.get(6) as i32 } else { change })
                }
            };
            let mut next = |before: i32| {
                let change = books.scale[0].read(bits);
                around(before, if change == 31 { 64 + bits.get(6) as i32 } else { change })
            };
            let second = if band.sharing[ch] & 2 == 0 { next(first) } else { first };
            let third = if band.sharing[ch] & 1 == 0 { next(second) } else { second };
            band.scales[ch] = [first, second, third];
            state.scales[ch][i] = Some(third);
        }
    }
    for (band, steps) in bands.iter().zip(steps) {
        for (&precision, steps) in band.precision.iter().zip(steps) {
            samples(bits, books, precision, steps, noise);
        }
    }
    Some(count)
}

fn samples(bits: &mut Bits, books: &Books, precision: i32, steps: &mut [f64; 36], noise: &mut Noise) {
    match precision {
        0 => {}
        -1 => steps.iter_mut().for_each(|s| *s = noise.next()),
        1 => {
            for half in steps.chunks_exact_mut(18) {
                let count = books.ones.read(bits) as u32;
                let mask = mask(bits, 18, count);
                for (i, s) in half.iter_mut().rev().enumerate().rev() {
                    *s = if mask >> i & 1 == 0 {
                        0.0
                    } else if bits.bit() {
                        1.0
                    } else {
                        -1.0
                    };
                }
            }
        }
        2 => {
            // How loud the last ones were tells which book is next.
            let mut loud = 6;
            for three in steps.chunks_exact_mut(3) {
                let v = books.threes[usize::from(loud > 3)].read(bits);
                let v = [v % 5 - 2, v / 5 % 5 - 2, v / 25 - 2];
                three.copy_from_slice(&v.map(f64::from));
                loud = (loud >> 1) + v.iter().map(|v| v.abs()).sum::<i32>();
            }
        }
        3 | 4 => {
            let book = &books.twos[precision as usize - 3];
            for two in steps.chunks_exact_mut(2) {
                let v = book.read(bits);
                two.copy_from_slice(&[v << 28 >> 28, v >> 4].map(f64::from));
            }
        }
        5..=8 => {
            let quiet = [1, 3, 4, 8][precision as usize - 5];
            let mut loud = 2 * quiet;
            for s in steps {
                let v = books.samples[usize::from(loud > quiet)][precision as usize - 5].read(bits);
                *s = f64::from(v);
                loud = (loud >> 1) + v.abs();
            }
        }
        _ => {
            let low = precision as u32 - 9;
            let zero = (1 << (precision - 2)) - 1;
            for s in steps {
                let high = books.high.read(bits) << low;
                *s = f64::from((high | bits.get(low) as i32) - zero);
            }
        }
    }
}
