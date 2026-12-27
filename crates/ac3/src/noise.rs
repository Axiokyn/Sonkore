//! The noise that takes the place of what was too faint to be coded.

/// Started again for each syncframe from its own bytes: after a jump the noise
/// is the same as without it.
#[derive(Clone)]
pub struct Noise {
    state: u64,
    /// Silent when told so, to compare decoders apart from their noise.
    level: f64,
}

impl Noise {
    pub const NEW: Noise = Noise { state: 1, level: 1.0 };

    pub fn on(&mut self, on: bool) {
        self.level = if on { 1.0 } else { 0.0 };
    }

    pub fn start(&mut self, data: &[u8]) {
        // The end of a syncframe has its checksum, which depends on all of it.
        let (_, end) = data.as_rchunks::<8>();
        let seed = end.last().map_or(0, |b| u64::from_be_bytes(*b));
        self.state = (seed ^ 0x9e37_79b9_7f4a_7c15).max(1);
    }

    /// Evenly spread from -1 to 1.
    #[inline(always)]
    pub fn next(&mut self) -> f64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        const SCALE: f64 = 1.0 / (1u64 << 63) as f64;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d).cast_signed() as f64 * SCALE * self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_even_and_centred() {
        let mut noise = Noise::NEW;
        noise.start(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        let n = 100_000;
        let all: Vec<f64> = (0..n).map(|_| noise.next()).collect();
        let mean = |f: &dyn Fn(f64) -> f64| all.iter().map(|x| f(*x)).sum::<f64>() / f64::from(n);
        assert!(all.iter().all(|x| x.abs() <= 1.0));
        assert!(mean(&|x| x).abs() < 0.01);
        assert!((mean(&|x| x * x) - 1.0 / 3.0).abs() < 0.01);
        let next: f64 = all.windows(2).map(|w| w[0] * w[1]).sum::<f64>() / f64::from(n);
        assert!(next.abs() < 0.01);
    }
}
