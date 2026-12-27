//! The envelope of type 0: the response of a filter given by its line
//! spectral pairs, over a scale of critical bands.

use crate::bits::{Bits, length};
use crate::book::{Allowance, Book};
use crate::{Error, invalid};
use std::f64::consts::PI;

pub struct Floor0 {
    order: usize,
    amplitude_bits: u32,
    /// Decibels.
    offset: f64,
    books: Vec<usize>,
    /// For each size of block, the runs of frequencies with the same value:
    /// where each one ends and the cosine of its place.
    runs: [Vec<(usize, f64)>; 2],
}

/// What a packet says of it.
#[derive(Default)]
pub struct Curve {
    /// Decibels over the offset, before the filter.
    amplitude: f64,
    cosines: Vec<f64>,
}

impl Floor0 {
    pub fn parse(
        bits: &mut Bits,
        books: &mut [Book],
        allowance: &mut Allowance,
        blocks: [usize; 2],
    ) -> Result<Floor0, Error> {
        let order = bits.need(8)? as usize;
        let rate = bits.need(16)?;
        let places = bits.need(16)?;
        let amplitude_bits = bits.need(6)?;
        let offset = f64::from(bits.need(8)?);
        let count = bits.need(4)? + 1;
        if order == 0 || rate == 0 || places == 0 {
            return invalid("an empty envelope");
        }
        let mut list = Vec::new();
        for _ in 0..count {
            let book = bits.need(8)? as usize;
            books.get_mut(book).ok_or(Error::Invalid("a codebook that isn't there"))?.unpack(allowance)?;
            list.push(book);
        }
        let runs = blocks.map(|block| runs(block / 2, f64::from(rate), places));
        Ok(Floor0 { order, amplitude_bits, offset, books: list, runs })
    }

    /// Whether the channel has sound; None if the packet ends before.
    pub fn read(&self, bits: &mut Bits, books: &[Book], curve: &mut Curve) -> Option<Result<bool, Error>> {
        let low = u64::from(bits.get(self.amplitude_bits.min(32))?);
        let high = u64::from(bits.get(self.amplitude_bits.saturating_sub(32))?);
        let amplitude = high << 32 | low;
        if amplitude == 0 {
            return Some(Ok(false));
        }
        let most = (1u64 << self.amplitude_bits) - 1;
        curve.amplitude = amplitude as f64 / most as f64 * self.offset;
        let Some(&book) = self.books.get(bits.get(length(self.books.len()))? as usize) else {
            return Some(invalid("a codebook that isn't there"));
        };
        curve.cosines.clear();
        let mut last = 0.0;
        while curve.cosines.len() < self.order {
            let vector = books[book].vector(bits)?;
            let left = self.order - curve.cosines.len();
            curve.cosines.extend(vector.iter().take(left).map(|x| (x + last).cos()));
            last += vector.last()?;
        }
        Some(Ok(true))
    }

    /// Multiplies the frequencies by it.
    pub fn apply(&self, curve: &Curve, long: bool, x: &mut [f64]) {
        let mut from = 0;
        for &(to, w) in &self.runs[usize::from(long)] {
            // Of each pair, one goes to q and the other to p.
            let (mut p, mut q) = (1.0, 1.0);
            let pairs = curve.cosines.chunks_exact(2);
            let single = pairs.remainder().first();
            for pair in pairs {
                q *= 4.0 * (pair[0] - w) * (pair[0] - w);
                p *= 4.0 * (pair[1] - w) * (pair[1] - w);
            }
            if let Some(single) = single {
                q *= (single - w) * (single - w);
                p *= 1.0 - w * w;
            } else {
                q *= (1.0 + w) / 2.0;
                p *= (1.0 - w) / 2.0;
            }
            // The specification's number, not the exact ln(10)/20.
            let gain = (0.115_129_25 * (curve.amplitude / (p + q).sqrt() - self.offset)).exp();
            x[from..to].iter_mut().for_each(|x| *x *= gain);
            from = to;
        }
    }
}

fn runs(n: usize, rate: f64, places: u32) -> Vec<(usize, f64)> {
    let bark = |hertz: f64| 13.1 * (0.00074 * hertz).atan() + 2.24 * (1.85e-8 * hertz * hertz).atan() + 1e-4 * hertz;
    let scale = f64::from(places) / bark(rate / 2.0);
    let place = |i: usize| ((bark(rate * i as f64 / (2 * n) as f64) * scale) as u32).min(places - 1);
    let mut runs = Vec::new();
    let mut from = 0;
    while from < n {
        let here = place(from);
        let to = (from + 1..n).find(|&i| place(i) != here).unwrap_or(n);
        runs.push((to, (PI * f64::from(here) / f64::from(places)).cos()));
        from = to;
    }
    runs
}
