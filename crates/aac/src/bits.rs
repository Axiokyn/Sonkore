//! Bits read from the highest of each byte down.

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

    pub fn len(&self) -> usize {
        self.data.len() * 8
    }

    /// Bits left; none once past the end.
    pub fn left(&self) -> usize {
        self.len().saturating_sub(self.pos())
    }

    /// More was read than there was.
    #[inline]
    pub fn over(&self) -> bool {
        self.pos() > self.len()
    }

    /// Goes to a place counted from the start.
    pub fn seek(&mut self, pos: usize) {
        self.next = pos / 8;
        self.held = 0;
        self.count = 0;
        self.skip((pos % 8) as u32);
    }

    pub fn align(&mut self) {
        let over = self.pos() % 8;
        if over != 0 {
            self.skip(8 - over as u32);
        }
    }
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
}
