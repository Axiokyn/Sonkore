//! Bits read from the lowest of each byte up (WavPack, TTA, TAK).

pub struct Bits<'a> {
    data: &'a [u8],
    /// Next byte to load.
    pos: usize,
    /// Loaded bits, the next one lowest. Above `count` there may be more of
    /// the right ones: loading them again changes nothing.
    held: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Bits { data, pos: 0, held: 0, count: 0 }
    }

    /// Holds at least 56 bits; past the end they are ones, which every
    /// format here takes as the end or as an error.
    #[inline(always)]
    pub fn load(&mut self) {
        if let Some(next) = self.data.get(self.pos..).and_then(|d| d.first_chunk::<8>()) {
            self.held |= u64::from_le_bytes(*next) << self.count;
            self.pos += ((63 - self.count) >> 3) as usize;
            self.count |= 56;
        } else {
            self.load_last();
        }
    }

    #[cold]
    fn load_last(&mut self) {
        while self.count <= 55 {
            let byte = self.data.get(self.pos).copied().unwrap_or(0xFF);
            self.held |= u64::from(byte) << self.count;
            self.pos += 1;
            self.count += 8;
        }
    }

    /// The loaded bits, the next one lowest.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        self.held
    }

    /// Drops `n` of the loaded bits.
    #[inline(always)]
    pub fn drop(&mut self, n: u32) {
        self.held >>= n;
        self.count -= n;
    }

    #[inline(always)]
    pub fn bit(&mut self) -> bool {
        if self.count == 0 {
            self.load();
        }
        let bit = self.held & 1 != 0;
        self.drop(1);
        bit
    }

    /// The next `n` bits (up to 32).
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.load();
        }
        let value = (self.held & ((1 << n) - 1)) as u32;
        self.drop(n);
        value
    }

    /// The next `n` bits (1 to 32), the last one being the sign.
    #[inline(always)]
    pub fn signed(&mut self, n: u32) -> i32 {
        (self.get(n) << (32 - n)) as i32 >> (32 - n)
    }

    /// Counts zeros up to a one, which is read too, or up to `most` of them.
    #[inline]
    pub fn zeros(&mut self, most: u32) -> u32 {
        self.load();
        let zeros = (self.held | 1 << most).trailing_zeros();
        self.drop((zeros + 1).min(most));
        zeros
    }

    /// How many bits were read, with those past the end.
    pub fn used(&self) -> usize {
        self.pos * 8 - self.count as usize
    }

    /// Counts ones up to a zero, which is read too; None past `limit`.
    #[inline]
    pub fn ones(&mut self, limit: u32) -> Option<u32> {
        let mut total = 0;
        loop {
            self.load();
            // (56 are certain; the ones above may not be loaded.)
            let ones = (!self.held).trailing_zeros().min(56);
            if ones < 56 {
                self.drop(ones + 1);
                total += ones;
                return (total <= limit).then_some(total);
            }
            self.drop(56);
            total += 56;
            if total > limit {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_width_reads_the_same_bits() {
        let data: Vec<u8> = (0..200u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 13) as u8).collect();
        let expected: Vec<bool> = data.iter().flat_map(|b| (0..8).map(move |i| b >> i & 1 != 0)).collect();
        for step in 1..=32 {
            let mut bits = Bits::new(&data);
            for chunk in expected.chunks_exact(step as usize) {
                let value = chunk.iter().rev().fold(0u32, |v, &b| v << 1 | u32::from(b));
                assert_eq!(bits.get(step), value, "{step} bits at a time");
            }
        }
    }

    #[test]
    fn ones_are_counted_and_the_end_is_ones() {
        let mut bits = Bits::new(&[0b0111_0110, 0xFF, 0xFF, 0b0000_0001]);
        assert_eq!(bits.ones(100), Some(0));
        assert_eq!(bits.ones(100), Some(2));
        assert_eq!(bits.ones(100), Some(3));
        assert_eq!(bits.ones(100), Some(17));
        assert_eq!(bits.get(6), 0);
        assert_eq!(bits.ones(100), None);
    }
}

/// Bits read from the highest of each byte down (FLAC, ALAC).
#[derive(Clone)]
pub struct HighBits<'a> {
    data: &'a [u8],
    /// Next byte to load.
    pos: usize,
    /// Loaded bits, the next one highest. Below `count` there may be more of
    /// the right ones: loading them again changes nothing.
    held: u64,
    count: u32,
}

impl<'a> HighBits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        HighBits { data, pos: 0, held: 0, count: 0 }
    }

    /// Holds at least 56 bits; past the end they are zeros (see `past_end`).
    #[inline(always)]
    pub fn load(&mut self) {
        if let Some(next) = self.data.get(self.pos..).and_then(|d| d.first_chunk::<8>()) {
            self.held |= u64::from_be_bytes(*next) >> self.count;
            self.pos += ((63 - self.count) >> 3) as usize;
            self.count |= 56;
        } else {
            self.load_last();
        }
    }

    #[cold]
    fn load_last(&mut self) {
        while self.count <= 55 {
            let byte = self.data.get(self.pos).copied().unwrap_or(0);
            self.held |= u64::from(byte) << (56 - self.count);
            self.pos += 1;
            self.count += 8;
        }
    }

    /// The loaded bits, the next one highest.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        self.held
    }

    /// Drops `n` of the loaded bits.
    #[inline(always)]
    pub fn drop(&mut self, n: u32) {
        self.held <<= n;
        self.count -= n;
    }

    /// The next `n` bits (up to 56).
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u64 {
        if self.count < n {
            self.load();
        }
        // (In two steps, so that none is a shift by 64.)
        let value = self.held >> 1 >> (63 - n);
        self.drop(n);
        value
    }

    /// The next `n` bits (1 to 56), the first one being the sign.
    #[inline(always)]
    pub fn signed(&mut self, n: u32) -> i64 {
        if self.count < n {
            self.load();
        }
        let value = self.held as i64 >> (64 - n);
        self.drop(n);
        value
    }

    /// Counts zeros up to a one, which is read too; None past the end.
    #[inline]
    pub fn zeros(&mut self) -> Option<u32> {
        let mut total = 0;
        loop {
            self.load();
            let zeros = self.held.leading_zeros();
            if zeros < self.count {
                self.drop(zeros + 1);
                return Some(total + zeros);
            }
            total += self.count;
            self.drop(self.count);
            if self.past_end() {
                return None;
            }
        }
    }

    pub fn skip(&mut self, n: usize) {
        let to = self.position() + n;
        (self.pos, self.held, self.count) = (to / 8, 0, 0);
        self.get((to % 8) as u32);
    }

    /// Goes on from the next whole byte.
    pub fn align(&mut self) {
        self.drop(self.count % 8);
    }

    /// Bits read.
    pub fn position(&self) -> usize {
        self.pos * 8 - self.count as usize
    }

    /// More was read than there is.
    pub fn past_end(&self) -> bool {
        self.position() > self.data.len() * 8
    }
}
