//! The bass channel: 64 samples a frame, each coded by how it differs from
//! the last one, and a filter that takes them to the rate of the others.

use super::DAMAGED;
use super::read::Reader;
use crate::Error;
use crate::tables::lbr::{LFE_DELTA_16, LFE_DELTA_24, LFE_IIR, LFE_STEP_16, LFE_STEP_24};

const COUNT: usize = 64;

pub struct Bass {
    samples: [f64; COUNT],
    past: [[f64; 2]; 5],
}

impl Bass {
    pub fn new() -> Bass {
        Bass { samples: [0.0; COUNT], past: [[0.0; 2]; 5] }
    }

    pub fn reset(&mut self) {
        self.past = [[0.0; 2]; 5];
    }

    /// The precision goes by the length of the chunk.
    pub fn read(&mut self, chunk: &[u8], wanted: bool) -> Result<(), Error> {
        self.samples.fill(0.0);
        if chunk.is_empty() || !wanted {
            return Ok(());
        }
        let bits = &mut Reader::new(chunk);
        match chunk.len() {
            52.. => self.read_steps(bits, 24, 6, &LFE_STEP_24, &LFE_DELTA_24),
            35.. => self.read_steps(bits, 16, 4, &LFE_STEP_16, &LFE_DELTA_16),
            _ => Err(DAMAGED),
        }
    }

    /// `first`: bits of the first sample; `wide`: of the codes.
    fn read_steps(
        &mut self,
        bits: &mut Reader,
        first: u32,
        wide: u32,
        steps: &[f64],
        next: &[i8],
    ) -> Result<(), Error> {
        let start = bits.get(first);
        let top = 1 << (first - 1);
        let mut value = f64::from(start & (top - 1)) / f64::from(top - 1);
        if start & top != 0 {
            value = -value;
        }
        let mut index = bits.get(8) as usize;
        if index >= steps.len() {
            return Err(DAMAGED);
        }
        // The highest bit of a code is the sign and the others the size, in
        // steps and fractions of one, plus half of the last fraction.
        let sign = 1 << (wide - 1);
        let whole = f64::from(sign / 2);
        for x in &mut self.samples {
            let code = bits.get(wide);
            let size = code & (sign - 1);
            let delta = steps[index] * (f64::from(size) + 0.5) / whole;
            value = if code & sign != 0 { (value - delta).max(-3.0) } else { (value + delta).min(3.0) };
            index = index.saturating_add_signed(next[size as usize].into()).min(steps.len() - 1);
            *x = value;
        }
        Ok(())
    }

    /// `up`: frames of sound for each sample.
    pub fn render(&mut self, up: usize, out: &mut [f64]) {
        let gain = up as f64 * 0.0000078265894;
        for (out, &x) in out.chunks_exact_mut(up).zip(&self.samples) {
            let mut x = x * gain;
            for out in out {
                for (past, by) in self.past.iter_mut().zip(&LFE_IIR) {
                    let y = past[0] * by[0] + past[1] * by[1] + x;
                    x = past[0] * by[2] + past[1] * by[3] + y;
                    *past = [past[1], y];
                }
                *out = x;
                x = 0.0;
            }
        }
    }
}
