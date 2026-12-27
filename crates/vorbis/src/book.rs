//! Codebooks: Huffman codes, whose entries may stand for vectors.

use crate::bits::{Bits, length};
use crate::{Error, invalid};

/// How many bits are looked up at once; the few longer codes are searched.
const ROOT: u32 = 10;

/// What a stream may claim between all its books: entries, and numbers in
/// the vectors. The largest setup of libvorbis has 20,000 and 90,000.
pub struct Allowance {
    pub entries: usize,
    pub values: usize,
}

impl Allowance {
    pub fn new() -> Allowance {
        Allowance { entries: 1 << 20, values: 1 << 22 }
    }
}

fn spend(allowance: &mut usize, amount: usize) -> Result<(), Error> {
    *allowance = allowance.checked_sub(amount).ok_or(Error::Unsupported("codebooks larger than any encoder makes"))?;
    Ok(())
}

pub struct Book {
    pub dimensions: usize,
    pub entries: usize,
    /// By the next bits: entry << 6 | length, or 0 if the code is longer.
    root: Vec<u32>,
    /// The longer codes, from the highest bit of the word and in order, with
    /// the same as above.
    long: Vec<(u32, u32)>,
    lookup: Option<Lookup>,
    /// The vectors, one after the other, once `unpack` was called.
    values: Vec<f64>,
}

/// How the entries say their vectors.
struct Lookup {
    /// Each number of each vector is in the list, or the vectors are all the
    /// combinations of those in it.
    explicit: bool,
    minimum: f64,
    delta: f64,
    /// Each number is added to the one before.
    sequence: bool,
    list: Vec<u16>,
}

impl Book {
    pub fn parse(bits: &mut Bits, allowance: &mut Allowance) -> Result<Book, Error> {
        if bits.need(24)? != 0x564342 {
            return invalid("a codebook without its mark");
        }
        let dimensions = bits.need(16)? as usize;
        let entries = bits.need(24)? as usize;
        // The reference decoder has the same limit.
        if length(dimensions) + length(entries) > 24 {
            return invalid("a codebook too large");
        }
        spend(&mut allowance.entries, entries)?;
        let lengths = lengths(bits, entries)?;
        let (root, long) = codes(&lengths)?;
        let kind = bits.need(4)?;
        let lookup = match kind {
            0 => None,
            1 | 2 => {
                let minimum = unpack_float(bits.need(32)?);
                let delta = unpack_float(bits.need(32)?);
                let size = bits.need(4)? + 1;
                let sequence = bits.flag()?;
                let count = if kind == 2 { entries * dimensions } else { combined(entries, dimensions) };
                if bits.left() < count * size as usize {
                    return invalid("a header cut short");
                }
                let list = (0..count).map(|_| Ok(bits.need(size)? as u16)).collect::<Result<_, Error>>()?;
                Some(Lookup { explicit: kind == 2, minimum, delta, sequence, list })
            }
            _ => return invalid("a kind of codebook that doesn't exist"),
        };
        Ok(Book { dimensions, entries, root, long, lookup, values: Vec::new() })
    }

    /// Prepares `vector`; for the books that are used that way.
    pub fn unpack(&mut self, allowance: &mut Allowance) -> Result<(), Error> {
        let Some(lookup) = &self.lookup else { return invalid("a codebook without vectors") };
        if self.dimensions == 0 {
            return invalid("a codebook without vectors");
        }
        if !self.values.is_empty() {
            return Ok(());
        }
        spend(&mut allowance.values, self.entries * self.dimensions)?;
        self.values.reserve_exact(self.entries * self.dimensions);
        for entry in 0..self.entries {
            let (mut last, mut rest) = (0.0, entry);
            for i in 0..self.dimensions {
                let place = if lookup.explicit {
                    entry * self.dimensions + i
                } else {
                    let place = rest % lookup.list.len();
                    rest /= lookup.list.len();
                    place
                };
                let value = f64::from(lookup.list[place]) * lookup.delta + lookup.minimum + last;
                if lookup.sequence {
                    last = value;
                }
                self.values.push(value);
            }
        }
        Ok(())
    }

    /// The next entry; None if the packet ends before.
    #[inline(always)]
    pub fn read(&self, bits: &mut Bits) -> Option<usize> {
        let word = bits.peek();
        let mut found = self.root[word as usize & (self.root.len() - 1)];
        if found == 0 {
            found = self.search(word as u32)?;
        }
        bits.skip(found & 63)?;
        Some((found >> 6) as usize)
    }

    #[inline(never)]
    fn search(&self, word: u32) -> Option<u32> {
        let word = word.reverse_bits();
        let after = self.long.partition_point(|&(code, _)| code <= word);
        Some(self.long.get(after.checked_sub(1)?)?.1)
    }

    /// The next entry's vector.
    #[inline(always)]
    pub fn vector(&self, bits: &mut Bits) -> Option<&[f64]> {
        let entry = self.read(bits)?;
        self.values.get(entry * self.dimensions..)?.get(..self.dimensions)
    }
}

/// The length of each entry's code; 0 if it has none.
fn lengths(bits: &mut Bits, entries: usize) -> Result<Vec<u8>, Error> {
    if bits.flag()? {
        let mut lengths = Vec::with_capacity(entries);
        let mut now = bits.need(5)? + 1;
        while lengths.len() < entries {
            let left = entries - lengths.len();
            let count = bits.need(length(left))? as usize;
            if count > left || now > 32 {
                return invalid("a codebook with too many codes");
            }
            lengths.resize(lengths.len() + count, now as u8);
            now += 1;
        }
        return Ok(lengths);
    }
    let sparse = bits.flag()?;
    if bits.left() < entries * if sparse { 1 } else { 5 } {
        return invalid("a header cut short");
    }
    let mut next = || Ok(if sparse && !bits.flag()? { 0 } else { bits.need(5)? as u8 + 1 });
    (0..entries).map(|_| next()).collect()
}

/// Gives each entry, in order, the lowest code of its length that is free, and
/// sorts them for `Book::read`.
fn codes(lengths: &[u8]) -> Result<(Vec<u32>, Vec<(u32, u32)>), Error> {
    let used = || lengths.iter().enumerate().filter(|&(_, &length)| length > 0);
    let bits = used().map(|(_, &length)| u32::from(length)).max().unwrap_or(0).min(ROOT);
    let mut root = vec![0; 1 << bits];
    let mut long = Vec::new();
    if let (Some((entry, &length)), None) = (used().next(), used().nth(1)) {
        // The only one takes a bit, whatever it is.
        if length != 1 {
            return invalid("a codebook whose codes leave gaps");
        }
        root.fill((entry as u32) << 6 | 1);
        return Ok((root, long));
    }
    // The free branch at each depth, if there is one, with its code from the
    // highest bit. At the start it is the whole tree.
    let mut free = [None; 33];
    free[0] = Some(0u32);
    for (entry, &length) in used() {
        let length = usize::from(length);
        let Some((depth, code)) = (0..=length).rev().find_map(|depth| Some((depth, free[depth]?))) else {
            return invalid("a codebook with too many codes");
        };
        free[depth] = None;
        // It goes down that branch to the left; what is on the right stays.
        for (below, free) in free.iter_mut().enumerate().take(length + 1).skip(depth + 1) {
            *free = Some(code | 1 << (32 - below));
        }
        let found = (entry as u32) << 6 | length as u32;
        if length as u32 <= bits {
            let first = code.reverse_bits() as usize;
            root[first..].iter_mut().step_by(1 << length).for_each(|root| *root = found);
        } else {
            long.push((code, found));
        }
    }
    if free.iter().any(Option::is_some) && used().next().is_some() {
        return invalid("a codebook whose codes leave gaps");
    }
    long.sort_unstable();
    Ok((root, long))
}

/// The most numbers whose combinations, `dimensions` at a time, aren't more
/// than the entries.
fn combined(entries: usize, dimensions: usize) -> usize {
    let fits = |n: usize| {
        let mut product = 1;
        // Beyond 24 every number but 1 is too large.
        (0..dimensions.min(25)).all(|_| {
            product *= n;
            product <= entries
        })
    };
    if entries == 0 || dimensions == 0 {
        return 0;
    }
    let mut n = (entries as f64).powf(1.0 / dimensions as f64) as usize + 1;
    while !fits(n) {
        n -= 1;
    }
    n
}

/// The format's own floating point: 21 bits of number, 10 of exponent and a sign.
fn unpack_float(word: u32) -> f64 {
    let number = f64::from(word & 0x1F_FFFF);
    let exponent = (word >> 21 & 0x3FF) as i32 - 788;
    let value = number * f64::from(exponent).exp2();
    if word >> 31 != 0 { -value } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The specification's example.
    #[test]
    fn codes_in_order() {
        let (root, long) = codes(&[2, 4, 4, 4, 4, 2, 3, 3]).unwrap();
        assert!(long.is_empty());
        let codes = ["00", "0100", "0101", "0110", "0111", "10", "110", "111"];
        for (entry, code) in codes.iter().enumerate() {
            let word = code.bytes().rev().fold(0, |word, bit| word << 1 | usize::from(bit - b'0'));
            assert_eq!(root[word], (entry as u32) << 6 | code.len() as u32);
        }
        assert!(codes_fail(&[2, 4, 4, 4, 4, 2, 3]) && codes_fail(&[1, 1, 1]) && codes_fail(&[2]));
        assert!(super::codes(&[0, 1, 0]).is_ok() && super::codes(&[0, 0]).is_ok());
    }

    fn codes_fail(lengths: &[u8]) -> bool {
        codes(lengths).is_err()
    }

    #[test]
    fn all_the_lengths() {
        // 1, 2, 3 … 31, 32, 32: a full tree, the deepest there is.
        let mut lengths: Vec<u8> = (1..=32).collect();
        lengths.push(32);
        let (root, long) = codes(&lengths).unwrap();
        let book = Book { dimensions: 1, entries: 33, root, long, lookup: None, values: Vec::new() };
        for entry in 0..33u32 {
            let ones = (1u64 << entry) - 1;
            let bytes = ones.to_le_bytes();
            let mut bits = Bits::new(&bytes);
            assert_eq!(book.read(&mut bits), Some(entry as usize));
            assert_eq!(bits.left(), 64 - (entry as usize + 1).min(32));
        }
    }

    #[test]
    fn combinations() {
        let cases =
            [(81, 4, 3), (80, 4, 2), (6561, 8, 3), (1, 5, 1), (16_777_215, 1, 16_777_215), (9, 60000, 1), (0, 3, 0)];
        for (entries, dimensions, expected) in cases {
            assert_eq!(combined(entries, dimensions), expected, "{entries} {dimensions}");
        }
    }

    #[test]
    fn floats() {
        // 1.0 as libvorbis packs it, and its half with the other sign.
        let one = 1 << 20 | (788 - 20) << 21;
        assert_eq!(unpack_float(one), 1.0);
        assert_eq!(unpack_float(1 << 20 | (788 - 21) << 21 | 1 << 31), -0.5);
    }
}
