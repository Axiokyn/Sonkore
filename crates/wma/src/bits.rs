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

    /// Whether all that is left are zeros.
    pub fn zeros(&self) -> bool {
        let mut rest = self.clone();
        while rest.left() > 0 {
            if rest.get(32) != 0 {
                return false;
            }
        }
        true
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

/// Bits kept from one packet for the next. They stay where they were within
/// their bytes, for what is aligned to them.
#[derive(Default)]
pub struct Store {
    data: Vec<u8>,
    len: usize,
    /// Bits of the first byte that are not of what is kept.
    before: usize,
}

impl Store {
    /// Empties it, for what comes at the bit `at` of a packet.
    pub fn start(&mut self, at: usize) {
        self.data.clear();
        self.before = at % 8;
        self.len = self.before;
        if self.before > 0 {
            self.data.push(0);
        }
    }

    /// How many bits there are.
    pub fn len(&self) -> usize {
        self.len - self.before
    }

    /// Takes `n` bits from `bits` and puts them at the end.
    pub fn append(&mut self, bits: &mut Bits, mut n: usize) {
        while n > 0 {
            let free = 8 * self.data.len() - self.len;
            if free > 0 {
                let part = free.min(n);
                let value = bits.get(part as u32) << (free - part);
                if let Some(last) = self.data.last_mut() {
                    *last |= value as u8;
                }
                self.len += part;
                n -= part;
            } else if n >= 32 {
                self.data.extend_from_slice(&bits.get(32).to_be_bytes());
                self.len += 32;
                n -= 32;
            } else {
                self.data.push(0);
            }
        }
    }

    pub fn read(&self) -> Bits<'_> {
        let mut bits = Bits::new(&self.data);
        bits.skip(self.before as u32);
        bits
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

    #[test]
    fn keeps_bits() {
        let data: Vec<u8> = (0..200u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let mut store = Store::default();
        let mut from = Bits::new(&data);
        from.skip(13);
        store.start(from.pos());
        let mut n = 1;
        while store.len() + n < 1500 {
            store.append(&mut from, n);
            n = n * 11 % 67;
        }
        let (mut kept, mut from) = (store.read(), Bits::new(&data));
        from.skip(13);
        assert_eq!(kept.pos() % 8, from.pos() % 8);
        (0..store.len()).for_each(|_| assert_eq!(kept.bit(), from.bit()));
        assert!(kept.left() < 8);
    }
}
