//! Reading codes of variable length.

use crate::bits::Bits;

/// A complete codebook, looked up by the next bits: a first table for the
/// short codes, which are nearly all that come, and others hanging from it.
pub struct Book {
    first: u32,
    /// For a code: its length (low 8 bits) and its value. For the start of
    /// longer ones: how many bits the second table takes, plus 128, and where
    /// it is.
    table: Vec<u32>,
}

impl Book {
    /// From (value, length, code) triplets.
    pub fn new(codes: impl Iterator<Item = (u16, u32, u32)> + Clone, first: u32) -> Book {
        let mut table = vec![0u32; 1 << first];
        // How many more bits the codes that share each beginning need.
        let mut deeper = vec![0u32; 1 << first];
        for (_, len, code) in codes.clone().filter(|c| c.1 > first) {
            let start = &mut deeper[(code >> (len - first)) as usize];
            *start = (*start).max(len - first);
        }
        for (start, &more) in deeper.iter().enumerate().filter(|(_, more)| **more > 0) {
            table[start] = (table.len() as u32) << 8 | 128 | more;
            table.resize(table.len() + (1 << more), 0);
        }
        for (value, len, code) in codes {
            let entry = u32::from(value) << 8 | len;
            let (from, free) = if len <= first {
                ((code << (first - len)) as usize, first - len)
            } else {
                let start = (code >> (len - first)) as usize;
                let (at, more) = ((table[start] >> 8) as usize, deeper[start]);
                let rest = code & ((1 << (len - first)) - 1);
                (at + (rest << (more + first - len)) as usize, more + first - len)
            };
            table[from..from + (1 << free)].fill(entry);
        }
        assert!(table.iter().all(|&e| e != 0), "a complete codebook");
        Book { first, table }
    }

    /// From (value, length) pairs in the order of their codes.
    pub fn in_order(codes: &[(u8, u8)]) -> Book {
        let mut next = 0u64;
        let codes: Vec<(u16, u32, u32)> = codes
            .iter()
            .map(|&(value, len)| {
                let code = (next >> (32 - len)) as u32;
                next += 1 << (32 - len);
                (u16::from(value), u32::from(len), code)
            })
            .collect();
        Book::new(codes.into_iter(), 9)
    }

    #[inline(always)]
    pub fn read(&self, bits: &mut Bits) -> usize {
        let next = bits.peek();
        let mut entry = self.table[(next >> (32 - self.first)) as usize];
        if entry & 128 != 0 {
            let more = entry & 127;
            let rest = next << self.first >> (32 - more);
            entry = self.table[(entry >> 8) as usize + rest as usize];
        }
        bits.skip(entry & 127);
        (entry >> 8) as usize
    }
}
