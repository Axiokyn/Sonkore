//! What a frame's bits say: a range coder whose symbols share the size of the
//! value with bits written as they are (since 3.90), Rice codes before.

/// Bits read from the highest of each byte down.
pub struct HighBits<'a> {
    data: &'a [u8],
    /// The next bit.
    at: usize,
}

impl<'a> HighBits<'a> {
    pub fn new(data: &'a [u8], at: usize) -> Self {
        HighBits { data, at }
    }

    /// The next bits, at least 57, in the top ones; past the end, zeros.
    #[inline(always)]
    fn peek(&self) -> u64 {
        let rest = self.data.get(self.at / 8..).unwrap_or_default();
        let bytes = rest
            .first_chunk::<8>()
            .copied()
            .unwrap_or_else(|| std::array::from_fn(|i| rest.get(i).copied().unwrap_or(0)));
        u64::from_be_bytes(bytes) << (self.at % 8)
    }

    /// The next `n` bits (up to 32).
    #[inline(always)]
    pub fn get(&mut self, n: u32) -> u32 {
        let value = (self.peek() >> 32) as u32;
        self.at += n as usize;
        if n == 0 { 0 } else { value >> (32 - n) }
    }

    /// Counts zeros up to a one, which is read too; None at the end.
    #[inline(always)]
    fn zeros(&mut self) -> Option<u32> {
        let mut total = 0;
        loop {
            let zeros = self.peek().leading_zeros().min(57);
            if zeros < 57 {
                self.at += zeros as usize + 1;
                return Some(total + zeros);
            }
            self.at += 57;
            total += 57;
            if self.at / 8 >= self.data.len() {
                return None;
            }
        }
    }

    /// A Rice code with parameter `k` (up to 31).
    pub fn rice(&mut self, k: u32) -> Option<u32> {
        Some(self.zeros()? << k | self.get(k))
    }

    /// The next whole byte.
    pub fn byte(&self) -> usize {
        self.at.div_ceil(8)
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    pub fn go_to_byte(&mut self, byte: usize) {
        self.at = byte * 8;
    }

    /// The values of a channel in files before 3.86: the parameter follows
    /// the sum of the last 64.
    pub fn oldest(&mut self, out: &mut [i32]) -> Option<()> {
        let low = |k: u32| if k == 0 { 0 } else { 1u32 << (k + 6) };
        // (The bit length: 0 for 0.)
        let length = |x: u32| 32 - x.leading_zeros();
        let (mut sum, mut k) = (0u32, 10);
        for i in 0..out.len() {
            let value = self.rice(k)?;
            out[i] = value as i32;
            sum = sum.wrapping_add(value);
            if i < 64 {
                match i {
                    0..=3 => {}
                    4 => k = length(sum / 10),
                    _ => k = length(sum / (i as u32 + 1) / 2),
                }
                if i == 63 {
                    k = length(sum >> 7);
                }
                if k > 25 {
                    return None;
                }
                continue;
            }
            sum = sum.wrapping_sub(out[i - 64] as u32);
            while sum < low(k) {
                k -= 1;
            }
            while k < 25 && sum >= low(k + 1) {
                k += 1;
            }
        }
        out.iter_mut().for_each(|v| *v = signed(i64::from(*v)) as i32);
        Some(())
    }

    /// The values of a channel in files from 3.86 to 3.89.
    pub fn rices(&mut self, version: u16, out: &mut [i32]) -> Option<()> {
        let mut state = State::new();
        for out in out {
            let mut over = self.zeros()?;
            if version > 3880 {
                state.k += over / 16 * 4;
                over %= 16;
            }
            state.k = state.k.min(31);
            let value = over << state.k | self.get(state.k);
            state.sum = state.sum.wrapping_add(value).wrapping_sub(state.sum.wrapping_add(8) >> 4);
            state.follow();
            *out = signed(i64::from(value)) as i32;
        }
        Some(())
    }
}

/// Codes count 0, 1, -1, 2, -2...
#[inline(always)]
fn signed(code: i64) -> i64 {
    if code & 1 != 0 { (code >> 1) + 1 } else { -(code >> 1) }
}

/// What the coder expects of a channel's next value, from the last ones.
pub struct State {
    k: u32,
    sum: u32,
}

impl State {
    pub fn new() -> State {
        State { k: 10, sum: 16 << 10 }
    }

    #[inline(always)]
    fn follow(&mut self) {
        // (Where each parameter starts: 0 past the last.)
        let start = |k: u32| if (1..=27).contains(&k) { 1u32 << (k + 4) } else { 0 };
        if self.sum < start(self.k) {
            self.k -= 1;
        } else if start(self.k + 1) != 0 && self.sum >= start(self.k + 1) {
            self.k += 1;
        }
    }
}

/// How often each symbol comes, added up: until 3.98 and since 3.99.
const OLD_SYMBOLS: [u16; 22] = [
    0, 14824, 28224, 39348, 47855, 53994, 58171, 60926, 62682, 63786, 64463, 64878, 65126, 65276, 65365, 65419, 65450,
    65469, 65480, 65487, 65491, 65493,
];
const NEW_SYMBOLS: [u16; 22] = [
    0, 19578, 36160, 48417, 56323, 60899, 63265, 64435, 64971, 65232, 65351, 65416, 65447, 65466, 65476, 65482, 65485,
    65488, 65490, 65491, 65492, 65493,
];
/// The one that says that the size comes apart.
const LAST_SYMBOL: u32 = 63;

struct Symbols {
    /// Where each starts; past the listed ones they are 1 wide.
    starts: [u32; 65],
    /// The first symbol that each 16 values can be.
    first: [u8; 4096],
}

const fn symbols(list: [u16; 22]) -> Symbols {
    let mut s = Symbols { starts: [0; 65], first: [0; 4096] };
    let mut i = 0;
    while i < 65 {
        s.starts[i] = if i < 22 { list[i] as u32 } else { 65493 + (i as u32 - 21) };
        i += 1;
    }
    let (mut i, mut symbol) = (0, 0);
    while i < 4096 {
        while s.starts[symbol + 1] <= i as u32 * 16 {
            symbol += 1;
        }
        s.first[i] = symbol as u8;
        i += 1;
    }
    s
}

static OLD: Symbols = symbols(OLD_SYMBOLS);
static NEW: Symbols = symbols(NEW_SYMBOLS);

/// The range is kept above this.
const BOTTOM: u32 = 1 << 23;

pub struct Range<'a> {
    data: &'a [u8],
    /// The next byte.
    at: usize,
    low: u32,
    range: u32,
    buffer: u32,
}

impl<'a> Range<'a> {
    pub fn new(data: &'a [u8], at: usize) -> Self {
        Range { data, at, low: 0, range: 0, buffer: 0 }
    }

    #[inline(always)]
    fn byte(&mut self) -> u32 {
        let byte = self.data.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        u32::from(byte)
    }

    pub fn start(&mut self) {
        self.at += 1; // (the encoder's first byte says nothing)
        self.buffer = self.byte();
        self.low = self.buffer >> 1;
        self.range = 1 << 7;
    }

    /// Ends a channel and returns where the next one starts (before 3.93).
    pub fn end(&mut self) -> usize {
        while self.range <= BOTTOM {
            self.at += 1;
            self.range <<= 8;
        }
        self.at - 2
    }

    #[inline(always)]
    fn fill(&mut self) {
        // (Never 0: it is above `BOTTOM` before it is divided, by 2^17 at most.)
        while self.range <= BOTTOM {
            self.buffer = self.buffer << 8 | self.byte();
            self.low = self.low << 8 | (self.buffer >> 1 & 0xFF);
            self.range <<= 8;
        }
    }

    /// A number under `parts` (up to 2^17), all as likely.
    #[inline(always)]
    fn number(&mut self, parts: u32) -> u32 {
        self.fill();
        self.range /= parts;
        let number = self.low / self.range;
        self.low %= self.range;
        number
    }

    /// `bits` (up to 17) written as they are.
    #[inline(always)]
    fn plain(&mut self, bits: u32) -> u32 {
        self.fill();
        self.range >>= bits;
        let number = self.low / self.range;
        self.low %= self.range;
        number
    }

    #[inline(always)]
    fn symbol(&mut self, symbols: &Symbols) -> Option<u32> {
        self.fill();
        self.range >>= 16;
        let at = self.low / self.range;
        let mut symbol = usize::from(*symbols.first.get((at / 16) as usize)?);
        while symbols.starts[symbol + 1] <= at {
            symbol += 1;
        }
        let (from, to) = (symbols.starts[symbol], symbols.starts[symbol + 1]);
        self.low -= self.range * from;
        self.range *= to - from;
        Some(symbol as u32)
    }

    /// The next value of a channel.
    #[inline(always)]
    pub fn value(&mut self, version: u16, state: &mut State) -> Option<i64> {
        let value = if version >= 3990 { self.new_value(state)? } else { self.old_value(version, state)? };
        state.sum = state.sum.wrapping_add(((value + 1) / 2) as u32).wrapping_sub(state.sum.wrapping_add(16) >> 5);
        Some(signed(value))
    }

    #[inline(always)]
    fn new_value(&mut self, state: &State) -> Option<i64> {
        let mut pivot = (state.sum / 32).max(1);
        // How many times the pivot, and the rest.
        let mut over = self.symbol(&NEW)?;
        while over == LAST_SYMBOL {
            over = self.plain(16) << 16 | self.plain(16);
            if over != 1 {
                break;
            }
            // (1 says: again, for the pivot was far too small.)
            pivot = 1 << 15;
            over = self.symbol(&NEW)?;
        }
        let rest = if pivot >> 16 != 0 {
            let shift = 16 - pivot.leading_zeros();
            let high = self.number((pivot >> shift) + 1);
            (high << shift).wrapping_add(self.plain(shift))
        } else {
            self.number(pivot)
        };
        Some(i64::from(rest) + i64::from(over) * i64::from(pivot))
    }

    #[inline(always)]
    fn old_value(&mut self, version: u16, state: &mut State) -> Option<i64> {
        // (The sum moved the parameter after the last value; doing it before
        // this one is the same.)
        state.follow();
        let mut over = self.symbol(&OLD)?;
        let k = if over == LAST_SYMBOL {
            over = 0;
            self.plain(5)
        } else {
            state.k.saturating_sub(1)
        };
        let rest = if k <= 16 {
            self.plain(k)
        } else if version < 3910 {
            if k > 23 {
                return None; // (nothing would be left of the range)
            }
            self.plain(k)
        } else {
            self.plain(16) | self.plain(k - 16) << 16
        };
        Some(i64::from(rest) + (i64::from(over) << k))
    }
}
