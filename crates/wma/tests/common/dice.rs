// Not all who take this file use all of it.
#![allow(dead_code)]

/// Chance that is the same each time (xorshift).
pub struct Dice(pub u64);

impl Dice {
    pub fn roll(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % count
    }

    /// Changes a bit, among the first ones.
    pub fn flip(&mut self, data: &mut [u8], bits: usize) {
        let at = self.roll(bits.min(8 * data.len()));
        data[at / 8] ^= 128 >> (at % 8);
    }
}
