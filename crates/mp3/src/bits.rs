//! Bits read from the highest of each byte down.

pub struct Bits<'a> {
    data: &'a [u8],
    /// The next bit. It may go past the end, where there are zeros: whoever
    /// reads compares it with where the data has to end.
    pub pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, pos: 0 }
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

    /// Whether more was read than there is.
    pub fn past_the_end(&self) -> bool {
        self.pos > 8 * self.data.len()
    }
}

/// The checksum of a frame: polynomial 0x8005 from the highest bit, starting
/// from ones, over the last two bytes of the header and the first `bits` of
/// what follows the checksum.
pub fn crc16(header: [u8; 2], data: &[u8], bits: usize) -> u16 {
    let mut crc = 0xFFFF;
    let mut add = |byte: u8, count: usize| {
        for bit in (8 - count..8).rev() {
            let one = crc >> 15 ^ u16::from(byte >> bit & 1);
            crc = crc << 1 ^ if one != 0 { 0x8005 } else { 0 };
        }
    };
    header.iter().for_each(|&byte| add(byte, 8));
    let whole = (bits / 8).min(data.len());
    data[..whole].iter().for_each(|&byte| add(byte, 8));
    if let Some(&last) = data.get(whole) {
        add(last, bits % 8);
    }
    crc
}
