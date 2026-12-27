//! Reading codes of variable length.

use crate::bits::Bits;

/// A codebook as the tables have it: which symbol each code is, and how long
/// it is, in the order of the codes.
pub struct Codes {
    pub symbols: &'static [u16],
    pub lengths: &'static [u8],
}

/// The codes of the coefficients.
pub struct Coefficients {
    /// Symbol 0 is the escape and symbol 1 the end of the block; the rest are
    /// a run of zeros and a level.
    pub codes: Codes,
    /// How many different runs each level has, from level 1 on.
    pub runs: &'static [u16],
}

/// What a code of the coefficients gives: a level (the low 10 bits) after a
/// run of zeros, or one of these.
pub const ESCAPE: u32 = 0;
pub const END: u32 = 1 << 10;

impl Coefficients {
    /// Their codebook, with the run and the level in one number.
    pub fn book(&self) -> Book {
        let mut values = vec![ESCAPE, END];
        for (level, &runs) in (1..).zip(self.runs) {
            values.extend((0..u32::from(runs)).map(|run| run << 10 | level));
        }
        Book::new(&self.codes, 10, |symbol| values[usize::from(symbol)])
    }
}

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
    /// `first`: how many bits the first table takes. `value`: what reading a
    /// symbol gives, up to 24 bits.
    pub fn new(codes: &Codes, first: u32, value: impl Fn(u16) -> u32) -> Book {
        assert_eq!(codes.symbols.len(), codes.lengths.len());
        let mut next = 0u64;
        let codes: Vec<(u32, u32, u32)> = (codes.symbols.iter().zip(codes.lengths))
            .map(|(&symbol, &len)| {
                let code = (next >> (32 - len)) as u32;
                next += 1 << (32 - len);
                (value(symbol), u32::from(len), code)
            })
            .collect();
        assert_eq!(next, 1 << 32, "a complete codebook");
        let mut table = vec![0u32; 1 << first];
        // How many more bits the codes that share each beginning need.
        let mut deeper = vec![0u32; 1 << first];
        for (_, len, code) in codes.iter().filter(|c| c.1 > first) {
            let start = &mut deeper[(code >> (len - first)) as usize];
            *start = (*start).max(len - first);
        }
        for (start, &more) in deeper.iter().enumerate().filter(|(_, more)| **more > 0) {
            table[start] = (table.len() as u32) << 8 | 128 | more;
            table.resize(table.len() + (1 << more), 0);
        }
        for (value, len, code) in codes {
            let (from, free) = if len <= first {
                ((code << (first - len)) as usize, first - len)
            } else {
                let start = (code >> (len - first)) as usize;
                let (at, more) = ((table[start] >> 8) as usize, deeper[start]);
                let rest = code & ((1 << (len - first)) - 1);
                (at + (rest << (more + first - len)) as usize, more + first - len)
            };
            table[from..from + (1 << free)].fill(value << 8 | len);
        }
        Book { first, table }
    }

    /// The value of the next code.
    #[inline(always)]
    pub fn read(&self, bits: &mut Bits) -> u32 {
        let next = bits.peek();
        let mut entry = self.table[(next >> (32 - self.first)) as usize];
        if entry & 128 != 0 {
            let more = entry & 127;
            let rest = next << self.first >> (32 - more);
            entry = self.table[(entry >> 8) as usize + rest as usize];
        }
        bits.skip(entry & 127);
        entry >> 8
    }
}
