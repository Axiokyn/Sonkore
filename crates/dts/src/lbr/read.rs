//! Reading the chunks, whose bits go from the lowest of each byte up. Here
//! the bytes come turned round.

use super::DAMAGED;
use crate::Error;
use crate::bits::Bits;
use crate::huffman::Book;

pub struct Reader<'a> {
    bits: Bits<'a>,
}

impl<'a> Reader<'a> {
    pub fn new(turned: &'a [u8]) -> Self {
        Reader { bits: Bits::new(turned) }
    }

    /// Less than 0 if more was read than there was.
    pub fn left(&self) -> isize {
        self.bits.len() as isize - self.bits.pos() as isize
    }

    /// A number, whose lowest bit comes first.
    #[inline]
    pub fn get(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.bits.get(n).reverse_bits() >> (32 - n) }
    }

    pub fn bit(&mut self) -> bool {
        self.bits.bit()
    }

    /// A value with a code. The rare ones are written out after a code for
    /// that.
    #[inline]
    pub fn code(&mut self, book: &Book) -> u32 {
        match book.read(&mut self.bits) {
            0 => {
                let n = self.get(3) + 1;
                self.get(n)
            }
            v => v as u32 - 1,
        }
    }

    /// A value with a code that has no others.
    pub fn plain_code(&mut self, book: &Book) -> usize {
        book.read(&mut self.bits)
    }

    /// Whether there are `n` bits more. If there are less the chunk ends
    /// here: encoders cut them when they run out of bits.
    pub fn enough(&mut self, n: usize) -> Result<bool, Error> {
        match usize::try_from(self.left()) {
            Err(_) => Err(DAMAGED),
            Ok(left) if left < n => {
                self.bits.pass(left);
                Ok(false)
            }
            Ok(_) => Ok(true),
        }
    }
}
