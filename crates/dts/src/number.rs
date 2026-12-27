//! The arithmetic of the core's samples. They are worked out in one of two
//! ways: as the real numbers the format's formulas give, or as the 24-bit
//! integers of the standard's own arithmetic, with its roundings, which
//! Master Audio was encoded against and has to be repeated to the last bit.
//! Both have full scale at 2^23.

/// A sample of a subband.
pub trait Number: Copy + Default + std::ops::AddAssign + std::fmt::Debug + 'static {
    /// What the levels of a quantiser are worth.
    type Step: Copy;

    /// From the step of the quantiser, a scale factor and its correction, the
    /// first and the last over 2^22.
    fn step(step: u32, scale: u32, adjust: Option<u32>) -> Self::Step;
    fn quantised(level: i32, step: Self::Step) -> Self;
    /// What the table of shapes says, over 2^4.
    fn shape(level: i8, scale: u32) -> Self;
    /// A sample of the bass channel.
    fn bass(level: i32, scale: u32) -> Self;
    /// This on top of what the samples before foretell; `last` ends with the
    /// closest one. The coefficients are over 2^13.
    fn predicted(self, last: &[Self; 4], by: &[i16; 4]) -> Self;
    /// This sample taken for another channel; the scale is over 2^17.
    fn shared(self, scale: u32) -> Self;
}

impl Number for f64 {
    type Step = f64;

    #[inline]
    fn step(step: u32, scale: u32, adjust: Option<u32>) -> f64 {
        let scale = f64::from(scale) * adjust.map_or(1.0, |a| f64::from(a) / 4194304.0);
        f64::from(step) * scale / 4194304.0
    }

    #[inline(always)]
    fn quantised(level: i32, step: f64) -> f64 {
        f64::from(level) * step
    }

    #[inline(always)]
    fn shape(level: i8, scale: u32) -> f64 {
        f64::from(level) * f64::from(scale) / 16.0
    }

    #[inline(always)]
    fn bass(level: i32, scale: u32) -> f64 {
        f64::from(level) * f64::from(scale) * 0.035
    }

    #[inline(always)]
    fn predicted(self, last: &[f64; 4], by: &[i16; 4]) -> f64 {
        let sum: f64 = last.iter().rev().zip(by).map(|(&x, &c)| x * f64::from(c)).sum();
        // The encoder's loop saturates here, and has to be followed: there
        // are streams whose prediction diverges until it does.
        const FULL: f64 = 8388608.0;
        (self + (sum / 8192.0).clamp(-FULL, FULL)).clamp(-FULL, FULL)
    }

    #[inline(always)]
    fn shared(self, scale: u32) -> f64 {
        self * f64::from(scale) / 131072.0
    }
}

/// `a` over 2^`bits`, to the nearest integer.
#[inline(always)]
pub fn norm(a: i64, bits: u32) -> i32 {
    (a.wrapping_add(1 << (bits - 1)) >> bits) as i32
}

/// To the range of 24 bits.
#[inline(always)]
pub fn clip(a: i32) -> i32 {
    a.clamp(-0x80_0000, 0x7f_ffff)
}

/// `a * b` over 2^`bits`, to the nearest integer.
#[inline(always)]
pub fn mul(a: i32, b: i32, bits: u32) -> i32 {
    norm(i64::from(a) * i64::from(b), bits)
}

impl Number for i32 {
    /// With up to 23 bits, and the ones left to take off the product.
    type Step = (i64, u32);

    #[inline]
    fn step(step: u32, scale: u32, adjust: Option<u32>) -> (i64, u32) {
        let scale = match adjust {
            None => scale,
            Some(adjust) => (u64::from(scale) * u64::from(adjust) >> 22).min(0x7f_ffff) as u32,
        };
        let value = i64::from(step) * i64::from(scale);
        let shift = if value > 1 << 23 { (value >> 23).ilog2() + 1 } else { 0 };
        (value >> shift, 22u32.saturating_sub(shift))
    }

    #[inline(always)]
    fn quantised(level: i32, step: (i64, u32)) -> i32 {
        let value = i64::from(level) * step.0;
        clip(if step.1 > 0 { norm(value, step.1) } else { value as i32 })
    }

    #[inline(always)]
    fn shape(level: i8, scale: u32) -> i32 {
        clip(i32::from(level) * scale as i32 + 8 >> 4)
    }

    #[inline(always)]
    fn bass(level: i32, scale: u32) -> i32 {
        // 0.035 over 2^27.
        clip(level * mul(4697620, scale as i32, 23) >> 4)
    }

    #[inline(always)]
    fn predicted(self, last: &[i32; 4], by: &[i16; 4]) -> i32 {
        let sum = last.iter().rev().zip(by).map(|(&x, &c)| i64::from(x) * i64::from(c)).sum();
        clip(self + clip(norm(sum, 13)))
    }

    #[inline(always)]
    fn shared(self, scale: u32) -> i32 {
        clip(mul(self, scale as i32, 17))
    }
}
