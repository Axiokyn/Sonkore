use crate::{Error, invalid};

/// Reads a packet from the lowest bit of each byte.
pub struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, pos: 0 }
    }

    /// At least the next 57 bits, the first one lowest, with zeros after the end.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        let at = self.pos / 8;
        let word = match self.data.get(at..).and_then(|rest| rest.first_chunk::<8>()) {
            Some(bytes) => u64::from_le_bytes(*bytes),
            None => self.tail(at),
        };
        word >> (self.pos % 8)
    }

    #[cold]
    fn tail(&self, at: usize) -> u64 {
        let mut last = [0; 8];
        let rest = self.data.get(at..).unwrap_or_default();
        last[..rest.len()].copy_from_slice(rest);
        u64::from_le_bytes(last)
    }

    /// Goes on by `count` bits; None, and to the end, if there aren't so many.
    #[inline(always)]
    pub fn skip(&mut self, count: u32) -> Option<()> {
        self.pos += count as usize;
        let end = 8 * self.data.len();
        if self.pos > end {
            self.pos = end;
            return None;
        }
        Some(())
    }

    /// Up to 32 bits; None if the packet ends before.
    #[inline(always)]
    pub fn get(&mut self, count: u32) -> Option<u32> {
        let word = self.peek() & ((1 << count) - 1);
        self.skip(count)?;
        Some(word as u32)
    }

    pub fn left(&self) -> usize {
        8 * self.data.len() - self.pos
    }

    /// As `get`, in a header, where nothing can be missing.
    pub fn need(&mut self, count: u32) -> Result<u32, Error> {
        self.get(count).map_or_else(|| invalid("a header cut short"), Ok)
    }

    pub fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.need(1)? != 0)
    }
}

/// How many bits the number has, up to its highest one.
pub fn length(n: usize) -> u32 {
    usize::BITS - n.leading_zeros()
}
