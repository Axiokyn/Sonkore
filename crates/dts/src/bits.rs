//! Bits read from the highest of each byte down, and the checksum that covers
//! them.

/// Reads past the end as zeros and remembers it: whoever parses asks
/// [`over`](Bits::over) before believing what it read.
#[derive(Clone)]
pub struct Bits<'a> {
    data: &'a [u8],
    /// The next byte to load.
    next: usize,
    /// Loaded bits, the next one highest; zeros below them.
    held: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Bits { data, next: 0, held: 0, count: 0 }
    }

    /// Holds at least 56 bits.
    #[inline(always)]
    fn load(&mut self) {
        if let Some(bytes) = self.data.get(self.next..).and_then(|d| d.first_chunk::<8>()) {
            let whole = (64 - self.count) >> 3;
            // A shift by 64 would be out of range: with nothing free there is
            // nothing to load.
            if whole > 0 {
                let new = u64::from_be_bytes(*bytes) >> self.count;
                self.next += whole as usize;
                self.count += whole * 8;
                self.held |= new & (u64::MAX << (64 - self.count));
            }
        } else {
            self.load_last();
        }
    }

    #[cold]
    fn load_last(&mut self) {
        while self.count <= 56 {
            let byte = self.data.get(self.next).copied().unwrap_or(0);
            self.held |= u64::from(byte) << (56 - self.count);
            self.next += 1;
            self.count += 8;
        }
    }

    /// The next 32 bits, without taking them.
    #[inline(always)]
    pub fn peek(&mut self) -> u32 {
        if self.count < 32 {
            self.load();
        }
        (self.held >> 32) as u32
    }

    /// Takes `n` bits (up to 32) seen with [`peek`](Bits::peek).
    #[inline(always)]
    pub fn skip(&mut self, n: u32) {
        if self.count < n {
            self.load();
        }
        self.held <<= n;
        self.count -= n;
    }

    /// The next `n` bits, up to 32.
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = self.peek() >> (32 - n);
        self.skip(n);
        value
    }

    #[inline(always)]
    pub fn bit(&mut self) -> bool {
        self.get(1) != 0
    }

    /// Bits taken so far.
    #[inline]
    pub fn pos(&self) -> usize {
        self.next * 8 - self.count as usize
    }

    /// The next `n` bits, 1 to 32, as a number with its sign.
    #[inline(always)]
    pub fn signed(&mut self, n: u32) -> i32 {
        let value = self.peek() as i32 >> (32 - n);
        self.skip(n);
        value
    }

    /// The zeros before the next one, which is taken too. Stops at the end.
    #[inline(always)]
    pub fn zeros(&mut self) -> u32 {
        let mut zeros = 0;
        loop {
            let next = self.peek();
            if next != 0 {
                let n = next.leading_zeros();
                self.skip(n + 1);
                return zeros + n;
            }
            zeros += 32;
            self.skip(32);
            if self.over() {
                return zeros;
            }
        }
    }

    /// Skips any number of bits.
    pub fn pass(&mut self, n: usize) {
        self.seek(self.pos().saturating_add(n));
    }

    pub fn len(&self) -> usize {
        self.data.len() * 8
    }

    /// Whether the bytes between two places counted in bits end with the
    /// checksum of the ones before.
    pub fn sound(&self, from: usize, to: usize) -> bool {
        (from | to) % 8 == 0 && self.data.get(from / 8..to / 8).is_some_and(|data| data.len() >= 2 && crc(data) == 0)
    }

    /// More was read than there was.
    #[inline]
    pub fn over(&self) -> bool {
        self.pos() > self.len()
    }

    /// Goes on to a place counted from the start; false if it was passed, or
    /// is beyond the end.
    #[must_use]
    pub fn reach(&mut self, pos: usize) -> bool {
        let ahead = self.pos() <= pos && pos <= self.len();
        if ahead {
            self.seek(pos);
        }
        ahead
    }

    /// Goes to a place counted from the start.
    pub fn seek(&mut self, pos: usize) {
        self.next = pos / 8;
        self.held = 0;
        self.count = 0;
        self.skip((pos % 8) as u32);
    }
}

/// CRC-CCITT: 0 over data with its checksum at the end.
pub fn crc(data: &[u8]) -> u16 {
    static TABLE: [u16; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut v = (i as u16) << 8;
            let mut bit = 0;
            while bit < 8 {
                v = v << 1 ^ if v & 0x8000 != 0 { 0x1021 } else { 0 };
                bit += 1;
            }
            table[i] = v;
            i += 1;
        }
        table
    };
    data.iter().fold(0xffff, |crc, &b| crc << 8 ^ TABLE[usize::from((crc >> 8) as u8 ^ b)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_was_written() {
        let data: Vec<u8> = (0..97u32).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
        let at = |i: usize| data.get(i / 8).map_or(0, |b| u32::from(b >> (7 - i % 8) & 1));
        let mut bits = Bits::new(&data);
        let (mut pos, mut n) = (0, 1);
        while pos < data.len() * 8 + 100 {
            let expected = (0..n).fold(0, |v, i| v << 1 | at(pos + i));
            assert_eq!(bits.get(n as u32), expected, "{n} bits at {pos}");
            pos += n;
            assert_eq!(bits.pos(), pos);
            assert_eq!(bits.over(), pos > data.len() * 8);
            n = n * 7 % 32 + 1;
        }
        for pos in [0, 5, 64, 71, 200] {
            bits.seek(pos);
            assert_eq!(bits.get(9), (0..9).fold(0, |v, i| v << 1 | at(pos + i)));
        }
    }

    #[test]
    fn counts_zeros_and_signs() {
        let mut bits = Bits::new(&[0b0001_1011, 0, 0, 0, 0, 0b0000_0100, 0]);
        assert_eq!(bits.zeros(), 3);
        assert_eq!(bits.signed(3), -3);
        assert_eq!(bits.zeros(), 0);
        assert_eq!(bits.zeros(), 37);
        assert_eq!(bits.pos(), 46);
        bits.zeros();
        assert!(bits.over());
        assert!(!bits.reach(8));
    }

    #[test]
    fn checksum() {
        // The usual check value of this variant.
        assert_eq!(crc(b"123456789"), 0x29b1);
        let mut data = b"123456789".to_vec();
        data.extend(0x29b1u16.to_be_bytes());
        let bits = Bits::new(&data);
        assert!(bits.sound(0, 88));
        assert!(!bits.sound(8, 88) && !bits.sound(0, 96) && !bits.sound(4, 88));
    }
}
