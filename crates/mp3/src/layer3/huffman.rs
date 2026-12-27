use super::tables::*;
use crate::bits::Bits;
use std::sync::LazyLock;

/// Bits that the first step of a table looks at.
const ROOT: u32 = 9;

/// A table to find codes in: the entry of the next `ROOT` bits says the pair
/// in its low byte and the code's length in the next one, or for longer codes
/// where the table of their other bits is (`FURTHER` | bits << 16 | place).
pub struct Table {
    entries: Vec<u32>,
}

const FURTHER: u32 = 1 << 31;

impl Table {
    /// From the codes' lengths in the order of the codes, which are complete:
    /// any bits at all are some code.
    fn new(lengths: &[u8], values: &[u8]) -> Table {
        assert_eq!(lengths.len(), values.len());
        let mut entries = vec![0; 1 << ROOT];
        // The code, from the highest bit of 32 down.
        let mut code = 0u64;
        let mut i = 0;
        while i < lengths.len() {
            let root = (code >> (32 - ROOT)) as usize;
            // Those that share the first bits, if they are longer than them.
            let mut end = code;
            let mut last = i;
            while last < lengths.len() && (end >> (32 - ROOT)) as usize == root {
                end += 1 << (32 - lengths[last]);
                last += 1;
            }
            let longest = u32::from(*lengths[i..last].iter().max().unwrap());
            let (start, bits) = if longest <= ROOT {
                (0, ROOT)
            } else {
                let start = entries.len();
                entries[root] = FURTHER | (longest - ROOT) << 16 | start as u32;
                entries.resize(start + (1 << (longest - ROOT)), 0);
                (start, longest)
            };
            for (&length, &value) in lengths[i..last].iter().zip(&values[i..last]) {
                let at =
                    (code >> (32 - bits)) as usize & if start == 0 { usize::MAX } else { (1 << (bits - ROOT)) - 1 };
                let many = 1 << (bits - u32::from(length));
                entries[start + at..][..many].fill(u32::from(length) << 8 | u32::from(value));
                code += 1 << (32 - length);
            }
            i = last;
        }
        assert_eq!(code, 1 << 32, "a complete set of codes");
        Table { entries }
    }

    /// The value and the length of the code these bits start with.
    #[inline(always)]
    pub fn find(&self, word: u64) -> (u32, u32) {
        let mut entry = self.entries[(word >> (64 - ROOT)) as usize];
        if entry & FURTHER != 0 {
            let bits = entry >> 16 & 0xFF;
            entry = self.entries[(entry & 0xFFFF) as usize + (word << ROOT >> (64 - bits)) as usize];
        }
        (entry & 0xFF, entry >> 8)
    }
}

pub struct Tables {
    pairs: [Table; 15],
    pub quads: [Table; 2],
}

pub static TABLES: LazyLock<Tables> = LazyLock::new(|| Tables {
    pairs: [
        Table::new(&LENGTHS_1, &PAIRS_1),
        Table::new(&LENGTHS_2, &PAIRS_2),
        Table::new(&LENGTHS_3, &PAIRS_3),
        Table::new(&LENGTHS_5, &PAIRS_5),
        Table::new(&LENGTHS_6, &PAIRS_6),
        Table::new(&LENGTHS_7, &PAIRS_7),
        Table::new(&LENGTHS_8, &PAIRS_8),
        Table::new(&LENGTHS_9, &PAIRS_9),
        Table::new(&LENGTHS_10, &PAIRS_10),
        Table::new(&LENGTHS_11, &PAIRS_11),
        Table::new(&LENGTHS_12, &PAIRS_12),
        Table::new(&LENGTHS_13, &PAIRS_13),
        Table::new(&LENGTHS_15, &PAIRS_15),
        Table::new(&LENGTHS_16, &PAIRS_16),
        Table::new(&LENGTHS_24, &PAIRS_24),
    ],
    // The second one is four bits that are the ones that aren't there.
    quads: [
        Table::new(&LENGTHS_QUADS, &QUADS),
        Table::new(&[4; 16], &std::array::from_fn::<u8, 16, _>(|i| 15 - i as u8)),
    ],
});

impl Tables {
    /// Table `number` of the standard and how many more bits the value 15 has
    /// in it; None for the two that don't exist and for 0, where all is zero.
    pub fn pairs(&self, number: usize) -> Option<(&Table, u32)> {
        const MORE: [u8; 16] = [1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11, 13];
        let (place, more) = match number {
            1..=3 => (number - 1, 0),
            5..=13 => (number - 2, 0),
            15 => (12, 0),
            16..=23 => (13, MORE[number - 16]),
            24..=31 => (14, MORE[number - 16]),
            _ => return None,
        };
        Some((&self.pairs[place], u32::from(more)))
    }
}

/// n^(4/3), up to the largest value that a code and its more bits can say.
static POWERS: LazyLock<Vec<f64>> =
    LazyLock::new(|| (0..15 + (1 << 13)).map(|n| f64::from(n).powf(4.0 / 3.0)).collect());

/// Where the frequencies of a granule change of table.
pub struct Regions {
    pub ends: [usize; 3],
    pub tables: [usize; 3],
    pub quads: usize,
}

/// Reads the frequencies, up to bit `end`, as sign·|n|^(4/3). Returns how
/// many there are up to the last one that isn't zero; all the others are set
/// to zero. None if the data is damaged.
pub fn read(bits: &mut Bits, end: usize, regions: &Regions, out: &mut [f64; 576]) -> Option<usize> {
    let powers = &POWERS[..];
    let tables = &*TABLES;
    let signed = |n: usize, word: u64| f64::from_bits(powers[n].to_bits() | word & 1 << 63);
    let mut at = 0;
    let mut used = 0;
    for (&until, &number) in regions.ends.iter().zip(&regions.tables) {
        if at >= until {
            continue;
        }
        let Some((table, more)) = tables.pairs(number) else {
            if number != 0 {
                return None;
            }
            out[at..until].fill(0.0);
            at = until;
            continue;
        };
        for pair in out[at..until].chunks_exact_mut(2) {
            if bits.pos >= end {
                // Some encoders end early instead of saying that there is less.
                pair.fill(0.0);
                continue;
            }
            // At most 19 + 2·(13 + 1) bits, of the 57 there are.
            let word = bits.peek();
            let (value, mut length) = table.find(word);
            for (out, n) in pair.iter_mut().zip([value >> 4, value & 15]) {
                let mut n = n as usize;
                if n == 0 {
                    *out = 0.0;
                    continue;
                }
                if n == 15 && more > 0 {
                    n += (word << length >> (64 - more)) as usize;
                    length += more;
                }
                *out = signed(n, word << length);
                length += 1;
            }
            bits.pos += length as usize;
            if value != 0 {
                used = at + 2;
            }
            at += 2;
        }
        at = until;
    }
    if bits.pos > end {
        return None;
    }
    while at <= 572 && bits.pos < end {
        let word = bits.peek();
        let (value, mut length) = tables.quads[regions.quads].find(word);
        let mut quad = [0.0; 4];
        for (i, out) in quad.iter_mut().enumerate() {
            if value & 8 >> i != 0 {
                *out = signed(1, word << length);
                length += 1;
            }
        }
        bits.pos += length as usize;
        if bits.pos > end {
            // Filling bits that some encoders count as if they were sound.
            break;
        }
        out[at..at + 4].copy_from_slice(&quad);
        at += 4;
        if value != 0 {
            used = at;
        }
    }
    out[at..].fill(0.0);
    Some(used)
}
