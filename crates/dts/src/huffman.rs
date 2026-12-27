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
    /// From (value, length) pairs in the order of their codes.
    pub fn in_order(codes: &[(u8, u8)]) -> Book {
        const FIRST: u32 = 9;
        let mut next = 0u64;
        // Value, length and code.
        let codes: Vec<(u32, u32, u32)> = codes
            .iter()
            .map(|&(value, len)| {
                let len = u32::from(len);
                let code = (next >> (32 - len)) as u32;
                next += 1 << (32 - len);
                (u32::from(value), len, code)
            })
            .collect();
        let mut table = vec![0u32; 1 << FIRST];
        // How many more bits the codes that share each beginning need.
        let mut deeper = vec![0u32; 1 << FIRST];
        for (_, len, code) in codes.iter().filter(|c| c.1 > FIRST) {
            let start = &mut deeper[(code >> (len - FIRST)) as usize];
            *start = (*start).max(len - FIRST);
        }
        for (start, &more) in deeper.iter().enumerate().filter(|(_, more)| **more > 0) {
            table[start] = (table.len() as u32) << 8 | 128 | more;
            table.resize(table.len() + (1 << more), 0);
        }
        for (value, len, code) in codes {
            let (from, free) = if len <= FIRST {
                ((code << (FIRST - len)) as usize, FIRST - len)
            } else {
                let start = (code >> (len - FIRST)) as usize;
                let (at, more) = ((table[start] >> 8) as usize, deeper[start]);
                let rest = code & ((1 << (len - FIRST)) - 1);
                (at + (rest << (more + FIRST - len)) as usize, more + FIRST - len)
            };
            table[from..from + (1 << free)].fill(value << 8 | len);
        }
        assert!(table.iter().all(|&e| e != 0), "a complete codebook");
        Book { first: FIRST, table }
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
