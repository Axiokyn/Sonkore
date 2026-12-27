//! What the header of a WMA Pro stream decides: the lengths of the blocks,
//! and the bands that have a scale factor in each.

use sonkore_fft::Dct4;

use super::tables::{CHANGE_CODES, COEFFICIENTS, CRITICAL, FACTOR_CODES, FOUR_CODES, ONE_CODES, TWO_CODES};
use crate::Error;
use crate::header::Header;
use crate::huffman::Book;
use crate::tiles::{Coding, Shape};

/// There are never more bands.
pub const BANDS: usize = CRITICAL.len();

/// What there is for each length of block.
pub struct Size {
    pub length: usize,
    /// Where the bands start, and where the last one ends.
    pub bands: Vec<usize>,
    /// For each length of block, by how many times it is halved: which of its
    /// bands is where each of these is.
    pub same: Vec<Vec<usize>>,
    /// The window where two blocks meet, of the shorter one: its two halves,
    /// the second from its end.
    pub window: Vec<[f64; 2]>,
    pub dct: Dct4,
}

pub struct Books {
    pub factors: Book,
    pub changes: Book,
    pub coefficients: [Book; 2],
    pub four: Book,
    pub two: Book,
    pub one: Book,
}

pub struct Layout {
    pub channels: usize,
    pub bits: u32,
    pub shape: Shape,
    /// A byte with the gain that evens out the loud and the quiet, for who
    /// wants it.
    pub gains: bool,
    pub sizes: Vec<Size>,
    pub books: Books,
}

impl Layout {
    pub fn new(header: &Header) -> Result<Layout, Error> {
        let halves = header.flags >> 3 & 7;
        let frame = header.frame;
        let shortest = frame >> halves;
        if halves > 5 || shortest < 64 {
            return Err(Error::Invalid("WMA Pro with impossible blocks"));
        }
        if frame > 8192 {
            return Err(Error::Unsupported("WMA Pro with frames of 16384"));
        }
        // So many bits are enough for the number of halves.
        let coding = match halves {
            2 | 4 => Coding::WholeOrHalves(halves.ilog2()),
            _ => Coding::Halves(halves.max(1).ilog2() + 1),
        };
        let edges: Vec<Vec<usize>> = (0..=halves).map(|k| edges(frame >> k, header.rate as usize)).collect();
        let sizes = edges.iter().enumerate().map(|(k, bands)| Size::new(frame >> k, k, bands, &edges)).collect();
        Ok(Layout {
            channels: header.channels,
            bits: header.bits,
            shape: Shape { frame, shortest, coding },
            gains: header.flags & 0x80 != 0,
            sizes,
            books: Books {
                factors: Book::new(&FACTOR_CODES, 8, u32::from),
                changes: Book::new(&CHANGE_CODES, 9, u32::from),
                coefficients: [COEFFICIENTS[0].book(), COEFFICIENTS[1].book()],
                four: Book::new(&FOUR_CODES, 9, u32::from),
                two: Book::new(&TWO_CODES, 9, u32::from),
                one: Book::new(&ONE_CODES, 9, u32::from),
            },
        })
    }
}

/// Where the bands start in a block, in multiples of four, and where the last
/// one ends.
fn edges(length: usize, rate: usize) -> Vec<usize> {
    let mut edges = vec![0];
    for frequency in CRITICAL {
        let edge = (length * 2 * frequency as usize / rate + 2) / 4 * 4;
        if edge > edges[edges.len() - 1] {
            edges.push(edge);
        }
        if edge >= length {
            break;
        }
    }
    if let [_, .., last] = &mut edges[..] {
        *last = length;
    }
    edges
}

impl Size {
    fn new(length: usize, k: usize, bands: &[usize], all: &[Vec<usize>]) -> Size {
        let same = (all.iter().enumerate())
            .map(|(other, edges)| {
                let middles = bands.windows(2).map(|band| ((band[0] + band[1] - 1) << k) >> 1);
                middles.map(|middle| edges[1..].iter().take_while(|&&end| end << other < middle).count()).collect()
            })
            .collect();
        let angle = |i: usize| (i as f64 + 0.5) * std::f64::consts::FRAC_PI_2 / length as f64;
        Size {
            length,
            bands: bands.to_vec(),
            same,
            window: (0..length / 2).map(|i| [angle(i).sin(), angle(i).cos()]).collect(),
            dct: Dct4::new(length),
        }
    }
}
