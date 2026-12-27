//! Bits read from the highest of each byte down.

pub struct Bits<'a> {
    data: &'a [u8],
    /// The next bit. It may go past the end, where there are zeros: whoever
    /// reads compares it with where the data has to end.
    pub pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Bits<'a> {
        Bits { data, pos }
    }

    /// At least the next 57 bits, the first one highest.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        let byte = self.pos >> 3;
        let word = match self.data.get(byte..byte + 8).and_then(|d| d.first_chunk::<8>()) {
            Some(next) => u64::from_be_bytes(*next),
            None => self.peek_last(byte),
        };
        word << (self.pos & 7)
    }

    #[cold]
    fn peek_last(&self, byte: usize) -> u64 {
        let rest = self.data.get(byte..).unwrap_or(&[]);
        (0..8).fold(0, |word, i| word << 8 | u64::from(rest.get(i).copied().unwrap_or(0)))
    }

    /// The next `n` bits (up to 32).
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u32 {
        debug_assert!(n <= 32);
        // In two steps, so that no bits at all are zero and not a shift of 64.
        let value = self.peek() >> 1 >> (63 - n);
        self.pos += n as usize;
        value as u32
    }

    #[inline(always)]
    pub fn bit(&mut self) -> bool {
        self.get(1) != 0
    }

    /// One of `count` equally likely values, in as few bits as they need.
    #[inline]
    pub fn one_of(&mut self, count: u32) -> u32 {
        if count < 2 {
            return 0;
        }
        let len = 32 - (count - 1).leading_zeros();
        let short = ((1u64 << len) - u64::from(count)) as u32;
        let code = self.get(len - 1);
        if code < short { code } else { (code << 1 | self.get(1)) - short }
    }
}
