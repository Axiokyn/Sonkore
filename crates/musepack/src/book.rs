//! Codes of variable length.

use crate::bits::Bits;
use crate::tables::Codes;

/// A complete codebook, looked up by the next bits: a first table for the
/// short codes, which are nearly all that come, and others hanging from it.
pub struct Book {
    /// For a code: its length (low 8 bits) and its value. For the start of
    /// longer ones: how many bits the second table takes, plus 128, and where
    /// it is.
    table: Vec<i32>,
}

const FIRST: u32 = 9;

impl Book {
    /// From (value, length) pairs in the order of their codes.
    pub fn new(codes: impl Iterator<Item = (i16, u8)> + Clone) -> Book {
        let mut next = 0u32;
        let codes = codes.map(|(value, len)| (i32::from(value), u32::from(len)));
        // Each one's place among the 65536 values of the next 16 bits.
        let placed: Vec<(i32, u32, u32)> = codes
            .map(|(value, len)| {
                let at = next;
                next += 1 << (16 - len);
                (value, len, at)
            })
            .collect();
        assert!(next == 1 << 16, "a complete codebook");
        let mut table = vec![0i32; 1 << FIRST];
        // How many more bits the codes that share each beginning need.
        let mut deeper = vec![0u32; 1 << FIRST];
        for &(_, len, at) in placed.iter().filter(|code| code.1 > FIRST) {
            let start = &mut deeper[(at >> (16 - FIRST)) as usize];
            *start = (*start).max(len - FIRST);
        }
        for (start, &more) in deeper.iter().enumerate().filter(|(_, more)| **more > 0) {
            table[start] = (table.len() as i32) << 8 | 128 | more as i32;
            table.resize(table.len() + (1 << more), 0);
        }
        for (value, len, at) in placed {
            let start = (at >> (16 - FIRST)) as usize;
            let (from, free) = if len <= FIRST {
                (start, FIRST - len)
            } else {
                let more = deeper[start];
                let rest = (at & ((1 << (16 - FIRST)) - 1)) >> (16 - FIRST - more);
                ((table[start] >> 8) as usize + rest as usize, more + FIRST - len)
            };
            table[from..from + (1 << free)].fill(value << 8 | len as i32);
        }
        Book { table }
    }

    pub fn in_order(codes: &[(i8, u8)]) -> Book {
        Book::new(codes.iter().map(|&(value, len)| (i16::from(value), len)))
    }

    pub fn of(codes: &Codes) -> Book {
        let lengths = (1..=16u8).rev().flat_map(|len| {
            let count = codes.counts[usize::from(len) - 1];
            (0..count).map(move |_| len)
        });
        Book::new(codes.values.iter().copied().zip(lengths))
    }

    #[inline(always)]
    pub fn read(&self, bits: &mut Bits) -> i32 {
        let next = bits.peek();
        let mut entry = self.table[(next >> (64 - FIRST)) as usize];
        if entry & 128 != 0 {
            let more = (entry & 127) as u32;
            let rest = next << FIRST >> (64 - more);
            entry = self.table[(entry >> 8) as usize + rest as usize];
        }
        bits.pos += (entry & 127) as usize;
        entry >> 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::*;

    /// Every code of every book gives back its value, whatever follows it.
    #[test]
    fn every_code_is_read() {
        let mut books: Vec<Vec<(i16, u8)>> = [SHARING_7, SCALE_7, PRECISION_7]
            .into_iter()
            .chain(SAMPLES_7.into_iter().flatten())
            .map(|codes| codes.iter().map(|&(value, len)| (i16::from(value), len)).collect())
            .collect();
        let eight = [BANDS_8, ONES_8, HIGH_8]
            .into_iter()
            .chain([SHARING_8, SCALE_8, PRECISION_8, THREES_8, TWOS_8].into_iter().flatten())
            .chain(SAMPLES_8.into_iter().flatten());
        for codes in eight {
            assert_eq!(codes.counts.iter().map(|&n| usize::from(n)).sum::<usize>(), codes.values.len());
            let lengths = (1..=16u8).rev().flat_map(|len| vec![len; codes.counts[usize::from(len) - 1].into()]);
            books.push(codes.values.iter().copied().zip(lengths).collect());
        }
        assert_eq!(books.len(), 3 + 14 + 3 + 10 + 8);
        for codes in books {
            let book = Book::new(codes.iter().copied());
            let mut at = 0u32;
            for (value, len) in codes {
                let end = at + (1 << (16 - len));
                for code in [at, end - 1] {
                    let data = (code as u16).to_be_bytes();
                    let mut bits = Bits::new(&data, 0);
                    assert_eq!((book.read(&mut bits), bits.pos), (i32::from(value), usize::from(len)));
                }
                at = end;
            }
        }
    }
}
