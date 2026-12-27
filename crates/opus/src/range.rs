//! The range decoder (RFC 6716, section 4.1): symbols from the front of the
//! packet, plain bits from its back, and how much of it is used up.
//!
//! Reading past the end gives zeros, as the format wants: whoever decodes asks
//! [`Range::tell`] whether what was read existed.

pub struct Range<'a> {
    bytes: &'a [u8],
    front: usize,
    back: usize,
    /// Bits taken from the back that nobody has asked for yet.
    spare: u32,
    spares: u32,
    /// Bits used by both ends, counting whole bytes.
    used: u32,
    size: u32,
    /// How far the code is from the top of the interval.
    value: u32,
    last: u32,
}

const TOP: u32 = 1 << 31;
const BOTTOM: u32 = TOP >> 8;

/// Bits needed to write a number.
pub fn bits_of(n: u32) -> u32 {
    32 - n.leading_zeros()
}

impl<'a> Range<'a> {
    pub fn new(bytes: &'a [u8]) -> Range<'a> {
        let mut range = Range { bytes, front: 0, back: 0, spare: 0, spares: 0, used: 9, size: 128, value: 0, last: 0 };
        range.last = range.front_byte();
        range.value = 127 - (range.last >> 1);
        range.normalise();
        range
    }

    fn front_byte(&mut self) -> u32 {
        let byte = self.bytes.get(self.front).copied().unwrap_or(0);
        self.front += 1;
        byte as u32
    }

    fn back_byte(&mut self) -> u32 {
        self.back += 1;
        let at = self.bytes.len().checked_sub(self.back);
        at.and_then(|i| self.bytes.get(i)).copied().unwrap_or(0) as u32
    }

    fn normalise(&mut self) {
        while self.size <= BOTTOM {
            self.used += 8;
            self.size <<= 8;
            let high = self.last;
            self.last = self.front_byte();
            let byte = ((high << 8 | self.last) >> 1) & 255;
            self.value = ((self.value << 8) + (255 - byte)) & (TOP - 1);
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Leaves the last bytes to somebody else.
    pub fn shorten(&mut self, by: usize) {
        self.bytes = &self.bytes[..self.bytes.len() - by];
    }

    /// State of the decoder: equal to the encoder's if all was read right.
    pub fn size(&self) -> u32 {
        self.size
    }

    /// Bits used so far, rounded up.
    pub fn tell(&self) -> i32 {
        self.used as i32 - bits_of(self.size) as i32
    }

    /// The same in eighths of a bit.
    pub fn tell_eighths(&self) -> i32 {
        let mut log = bits_of(self.size);
        let mut r = self.size >> (log - 16);
        for _ in 0..3 {
            r = (r * r) >> 15;
            let bit = r >> 16;
            log = log << 1 | bit;
            r >>= bit;
        }
        (self.used << 3) as i32 - log as i32
    }

    /// Takes all the rest as read.
    pub fn use_up(&mut self) {
        self.used = (self.bytes.len() as u32 * 8).wrapping_add(bits_of(self.size));
    }

    /// Where the next symbol lies in a total of `total`: `take` must follow.
    pub fn place(&mut self, total: u32) -> u32 {
        total - (self.value / (self.size / total) + 1).min(total)
    }

    /// Takes the symbol that covers from `low` to `high` of `total`.
    pub fn take(&mut self, low: u32, high: u32, total: u32) {
        let unit = self.size / total;
        let above = unit * (total - high);
        self.value = self.value.wrapping_sub(above);
        self.size = if low > 0 { unit * (high - low) } else { self.size - above };
        self.normalise();
    }

    /// A bit that is one with a probability of 1 in 2^`log`.
    pub fn bit(&mut self, log: u32) -> bool {
        let one = self.size >> log;
        let is = self.value < one;
        if is {
            self.size = one;
        } else {
            self.value -= one;
            self.size -= one;
        }
        self.normalise();
        is
    }

    /// A symbol from a table of what is left of 2^`log` after each one, which
    /// must end in zero.
    pub fn symbol(&mut self, left: &[u8], log: u32) -> usize {
        let unit = self.size >> log;
        let mut above = self.size;
        for (i, &l) in left.iter().enumerate() {
            let below = unit * l as u32;
            if self.value >= below {
                self.value -= below;
                self.size = above - below;
                self.normalise();
                return i;
            }
            above = below;
        }
        debug_assert!(false, "a table without its final zero");
        0
    }

    /// The same from a table in 1/256.
    pub fn pick(&mut self, left: &[u8]) -> usize {
        self.symbol(left, 8)
    }

    /// A number below `total` (at least 2), all just as likely.
    pub fn uniform(&mut self, total: u32) -> u32 {
        let most = total - 1;
        let bits = bits_of(most);
        if bits <= 8 {
            let s = self.place(total);
            self.take(s, s + 1, total);
            return s;
        }
        let low = bits - 8;
        let high = (most >> low) + 1;
        let s = self.place(high);
        self.take(s, s + 1, high);
        (s << low | self.bits(low)).min(most)
    }

    /// Plain bits from the back of the packet, 25 at most.
    pub fn bits(&mut self, count: u32) -> u32 {
        if self.spares < count {
            while self.spares <= 24 {
                self.spare |= self.back_byte() << self.spares;
                self.spares += 8;
            }
        }
        let bits = self.spare & ((1 << count) - 1);
        self.spare >>= count;
        self.spares -= count;
        self.used += count;
        bits
    }

    /// A step of the coarse energy: zero has a probability of `zero` in 32768
    /// and each step further, `decay` in 32768 of the one before.
    pub fn laplace(&mut self, zero: u32, decay: u32) -> i32 {
        const TOTAL: u32 = 32768;
        let at = self.place(TOTAL);
        if at < zero {
            self.take(0, zero, TOTAL);
            return 0;
        }
        // Every step has one in 32768 at least, 16 to each side.
        let mut value = 1;
        let mut low = zero;
        let mut width = ((TOTAL - 32 - zero) * (16384 - decay) >> 15) + 1;
        while width > 1 && at >= low + 2 * width {
            width *= 2;
            low += width;
            width = ((width - 2) * decay >> 15) + 1;
            value += 1;
        }
        if width <= 1 {
            let steps = (at - low) / 2;
            value += steps as i32;
            low += 2 * steps;
        }
        if at < low + width {
            value = -value;
        } else {
            low += width;
        }
        self.take(low, (low + width).min(TOTAL), TOTAL);
        value
    }
}
