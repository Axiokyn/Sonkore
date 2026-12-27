//! The bands' curves and filters that follow them up to the top of what is
//! heard, at any sample rate.
//!
//! The curves are those of the "Audio EQ Cookbook" (Robert
//! Bristow-Johnson), which every program that takes a frequency, a Q and a
//! gain means, as analog circuits would have them. A second-order section
//! cannot be one: near half the sample rate it bends towards what it is
//! there, and a shelf at 14 kHz ends some dB away from what the curve shows.
//! Here a band is one to three sections whose poles and zeros are fitted to
//! the logarithm of the curve (Levenberg-Marquardt), starting from the analog
//! ones. All stay inside the unit circle, so the phase is the least there can
//! be, like the analog one's.

use std::f64::consts::PI;

use crate::biquad::{Coeffs, FilterType, clamp, pow10};

/// The most sections a band takes.
pub const SECTIONS: usize = 3;
/// Good enough, in dB: nobody can tell.
const GOAL: f64 = 0.01;
/// The top of the fit, over the sample rate: 20 kHz at 44.1 kHz.
const TOP: f64 = 20_000.0 / 44_100.0;
/// Points of the fit: around the band, all along and, counting much less,
/// from there to half the sample rate, where nothing is heard but a peak
/// would be a nuisance to what comes after.
const AROUND: usize = 28;
const ALONG: usize = 28;
const ABOVE: usize = 8;
const POINTS: usize = AROUND + ALONG + ABOVE;
const SLIGHT: f64 = 0.03;
/// Poles and zeros (two numbers for each pair) and the gain.
const MOST: usize = 4 * SECTIONS + 1;
/// Below this the curve counts less and less, in nepers: 40 dB.
const DEEP: f64 = -4.6;

/// A band's curve: that of an analog filter, (n0 + n1 s + n2 s²) /
/// (d0 + d1 s + d2 s²), s being 1 at its frequency.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    kind: FilterType,
    freq: f64,
    /// Cuts are boosts upside down; here, the boost.
    gain_db: f64,
    cut: bool,
    n: [f64; 3],
    d: [f64; 3],
}

impl Shape {
    pub fn new(kind: FilterType, freq_hz: f64, q: f64, gain_db: f64) -> Shape {
        let freq = clamp(freq_hz, 1.0, 1e7);
        let i = 1.0 / clamp(q, 1e-4, 1e4);
        let a = pow10(gain_db.abs() / 40.0);
        let sa = a.sqrt();
        let (n, d) = match kind {
            FilterType::Peaking => ([1.0, a * i, 1.0], [1.0, i / a, 1.0]),
            FilterType::LowShelf => ([a * a, sa * a * i, a], [1.0, sa * i, a]),
            FilterType::HighShelf => ([a, sa * a * i, a * a], [a, sa * i, 1.0]),
            FilterType::LowPass => ([1.0, 0.0, 0.0], [1.0, i, 1.0]),
            FilterType::HighPass => ([0.0, 0.0, 1.0], [1.0, i, 1.0]),
            FilterType::BandPass => ([0.0, i, 0.0], [1.0, i, 1.0]),
            FilterType::Notch => ([1.0, 0.0, 1.0], [1.0, i, 1.0]),
        };
        Shape { kind, freq, gain_db: gain_db.abs(), cut: kind.has_gain() && gain_db < 0.0, n, d }
    }

    /// |H|² of the boost.
    #[inline(always)]
    fn boost(&self, hz: f64) -> f64 {
        let x = hz / self.freq;
        let size = |[c0, c1, c2]: [f64; 3]| {
            let (re, im) = (c0 - c2 * x * x, c1 * x);
            re * re + im * im
        };
        size(self.n) / size(self.d)
    }

    /// The square of the gain at `hz`.
    #[inline(always)]
    pub fn power(&self, hz: f64) -> f64 {
        let p = self.boost(hz);
        if self.cut { 1.0 / p } else { p }
    }

    /// The gain at `hz` in dB; no less than -180.
    pub fn db(&self, hz: f64) -> f64 {
        10.0 * self.power(hz).max(1e-18).log10()
    }
}

/// What a pair of zeros of the first section may be.
#[derive(Clone, Copy, PartialEq)]
enum Zeros {
    Free,
    /// Both at 0 Hz.
    High,
    /// One at 0 Hz, the other free.
    Band,
    /// On the circle, at this angle.
    Notch(f64),
}

/// The most a pole's numbers get to, and its `atanh`.
const INSIDE: f64 = 1.0 - 4e-15;
const LIMIT: f64 = 16.9;

/// 1 + p z⁻¹ + q z⁻², from two numbers without limits: always inside the
/// circle.
fn pair(u: f64, v: f64) -> (f64, f64) {
    let (k1, k2) = (u.tanh(), v.tanh());
    (k1 * (1.0 + k2), k2)
}

fn unpair(p: f64, q: f64) -> (f64, f64) {
    let inside = |k: f64| clamp(k, -INSIDE, INSIDE).atanh();
    let q = clamp(q, -INSIDE, INSIDE);
    (inside(p / (1.0 + q)), inside(q))
}

struct Fit {
    zeros: Zeros,
    sections: usize,
    /// ln of the gain; then, for each section, its zeros and its poles.
    x: [f64; MOST],
    points: [Point; POINTS],
}

#[derive(Clone, Copy, Default)]
struct Point {
    /// z⁻¹ and z⁻².
    z1: (f64, f64),
    z2: (f64, f64),
    want: f64,
    weight: f64,
}

/// ln|1 + p z⁻¹ + q z⁻²| and its slopes by p and q.
#[inline(always)]
fn size(at: &Point, p: f64, q: f64) -> (f64, f64, f64) {
    let re = 1.0 + p * at.z1.0 + q * at.z2.0;
    let im = p * at.z1.1 + q * at.z2.1;
    let n = re * re + im * im + 1e-300;
    (0.5 * n.ln(), (at.z1.0 * re + at.z1.1 * im) / n, (at.z2.0 * re + at.z2.1 * im) / n)
}

impl Fit {
    fn count(&self) -> usize {
        1 + 4 * self.sections
    }

    /// The differences from the curve at the points and, if asked, how they
    /// change with each number.
    fn differences(&self, x: &[f64; MOST], d: &mut [f64; POINTS], mut slopes: Option<&mut [[f64; MOST]; POINTS]>) {
        for (i, at) in self.points.iter().enumerate() {
            let mut sum = x[0] - at.want;
            let mut row = [0.0; MOST];
            row[0] = 1.0;
            for s in 0..self.sections {
                for (half, sign) in [(0, 1.0), (2, -1.0)] {
                    let j = 1 + 4 * s + half;
                    let (u, v) = (x[j], x[j + 1]);
                    let (k1, k2) = (u.tanh(), v.tanh());
                    if s == 0 && half == 0 {
                        match self.zeros {
                            Zeros::Free => {}
                            Zeros::High => {
                                sum += size(at, -2.0, 1.0).0;
                                continue;
                            }
                            Zeros::Notch(w) => {
                                sum += size(at, -2.0 * w.cos(), 1.0).0;
                                continue;
                            }
                            // (1 - z⁻¹)(1 - k z⁻¹)
                            Zeros::Band => {
                                let (value, by_p, by_q) = size(at, -1.0 - k1, k1);
                                sum += value;
                                row[j] = (by_q - by_p) * (1.0 - k1 * k1);
                                continue;
                            }
                        }
                    }
                    let (value, by_p, by_q) = size(at, k1 * (1.0 + k2), k2);
                    sum += sign * value;
                    row[j] = sign * by_p * (1.0 + k2) * (1.0 - k1 * k1);
                    row[j + 1] = sign * (by_p * k1 + by_q) * (1.0 - k2 * k2);
                }
            }
            d[i] = sum * at.weight;
            if let Some(slopes) = &mut slopes {
                slopes[i] = row.map(|r| r * at.weight);
            }
        }
    }

    /// Fits the numbers from `from` on, the rest staying as they are.
    /// Returns the largest difference left, in dB.
    fn solve(&mut self, from: usize, rounds: usize) -> f64 {
        let n = self.count();
        let mut d = [0.0; POINTS];
        let mut slopes = [[0.0; MOST]; POINTS];
        let mut damping = 1e-2;
        self.differences(&self.x, &mut d, Some(&mut slopes));
        let cost = |d: &[f64; POINTS]| d.iter().map(|d| d * d).sum::<f64>();
        let mut now = cost(&d);
        let free = |j: usize| j == 0 || j >= from;
        for _ in 0..rounds {
            if largest(&d) < GOAL * 0.5 {
                break;
            }
            let mut a = [[0.0; MOST]; MOST];
            let mut b = [0.0; MOST];
            for (row, d) in slopes.iter().zip(&d) {
                for j in (0..n).filter(|&j| free(j)) {
                    b[j] -= row[j] * d;
                    for k in 0..=j {
                        a[j][k] += row[j] * row[k];
                    }
                }
            }
            let mut better = false;
            for _ in 0..8 {
                let mut m = a;
                for j in 0..n {
                    if free(j) {
                        m[j][j] += damping * (a[j][j] + 1e-9);
                    } else {
                        m[j] = [0.0; MOST];
                        m[j][j] = 1.0;
                    }
                }
                let step = cholesky(m, b, n);
                let mut x = self.x;
                for j in 0..n {
                    x[j] = clamp(x[j] + step[j], -LIMIT, LIMIT);
                }
                let mut next = [0.0; POINTS];
                self.differences(&x, &mut next, None);
                let then = cost(&next);
                if then < now {
                    better = then < now * 0.999_9;
                    (now, self.x) = (then, x);
                    damping = (damping * 0.2).max(1e-12);
                    break;
                }
                damping *= 6.0;
            }
            if !better {
                break;
            }
            self.differences(&self.x, &mut d, Some(&mut slopes));
        }
        self.differences(&self.x, &mut d, None);
        largest(&d)
    }
}

/// The largest of what is heard, in dB.
fn largest(d: &[f64; POINTS]) -> f64 {
    d[..AROUND + ALONG].iter().fold(0.0, |m: f64, d| m.max(d.abs())) * (20.0 / std::f64::consts::LN_10)
}

/// Solves `m x = b`; only the lower half of `m` is read.
fn cholesky(mut m: [[f64; MOST]; MOST], mut b: [f64; MOST], n: usize) -> [f64; MOST] {
    for j in 0..n {
        for k in 0..j {
            let f = m[j][k];
            for i in j..n {
                m[i][j] -= m[i][k] * f;
            }
        }
        let root = m[j][j].max(1e-300).sqrt();
        for i in j..n {
            m[i][j] /= root;
        }
    }
    for j in 0..n {
        for k in 0..j {
            b[j] -= m[j][k] * b[k];
        }
        b[j] /= m[j][j];
    }
    for j in (0..n).rev() {
        for i in j + 1..n {
            b[j] -= m[i][j] * b[i];
        }
        b[j] /= m[j][j];
    }
    b
}

/// The sections of a band.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sections {
    all: [Coeffs; SECTIONS],
    count: usize,
}

impl std::ops::Deref for Sections {
    type Target = [Coeffs];

    fn deref(&self) -> &[Coeffs] {
        &self.all[..self.count]
    }
}

/// The sections that follow `shape` at a sample rate. Some 0.1 ms of work,
/// without allocating.
pub fn design(shape: &Shape, rate: f64) -> Sections {
    let Shape { kind, freq, .. } = *shape;
    let w0 = 2.0 * PI * (freq / rate).min(0.4999);
    let zeros = match kind {
        FilterType::HighPass => Zeros::High,
        FilterType::BandPass => Zeros::Band,
        FilterType::Notch if freq < rate * 0.4999 => Zeros::Notch(w0),
        _ => Zeros::Free,
    };
    let mut fit = Fit { zeros, sections: 1, x: [0.0; MOST], points: [Point::default(); POINTS] };
    let top = TOP * rate;
    // A shelf's poles are on one side of its frequency, its zeros on the other.
    let shelf = matches!(kind, FilterType::LowShelf | FilterType::HighShelf);
    let apart = if shelf { pow10(shape.gain_db / 80.0) } else { 1.0 };
    for (i, at) in fit.points.iter_mut().enumerate() {
        let (f, share) = if i < AROUND {
            let t = i as f64 / (AROUND - 1) as f64 * 2.0 - 1.0;
            let center = if i % 2 == 0 { apart } else { 1.0 / apart };
            (clamp(freq * center * 2f64.powf(3.0 * t * t.abs()), 5.0, top), 1.0)
        } else if i < AROUND + ALONG {
            // Closer to each other at the top.
            let t = 1.0 - (i - AROUND) as f64 / (ALONG - 1) as f64;
            ((top * (1.0 - t * t)).max(1.0), 1.0)
        } else {
            (top + (0.5 * rate - top) * (i - AROUND - ALONG + 1) as f64 / ABOVE as f64, SLIGHT)
        };
        let w = 2.0 * PI * f / rate;
        let want = 0.5 * shape.boost(f).max(1e-30).ln();
        at.z1 = (w.cos(), -w.sin());
        at.z2 = ((2.0 * w).cos(), -(2.0 * w).sin());
        at.want = want;
        at.weight = share * if want < DEEP { (want - DEEP).exp() } else { 1.0 };
    }
    // Where the analog poles and zeros are in z.
    (fit.x[3], fit.x[4]) = roots(shape.d, w0);
    (fit.x[1], fit.x[2]) = match kind {
        FilterType::LowPass => unpair(0.4, 0.04),
        FilterType::BandPass => (-0.5, 0.0),
        _ => roots(shape.n, w0),
    };
    let mut d = [0.0; POINTS];
    fit.differences(&fit.x, &mut d, None);
    fit.x[0] = -d.iter().sum::<f64>() / fit.points.iter().map(|p| p.weight).sum::<f64>();
    let mut left = fit.solve(1, 12);
    while left > GOAL && fit.sections < SECTIONS {
        let before = (fit.x, left);
        let j = 1 + 4 * fit.sections;
        (fit.x[j], fit.x[j + 1]) = unpair(0.55, 0.05);
        (fit.x[j + 2], fit.x[j + 3]) = unpair(0.45, 0.02);
        fit.sections += 1;
        fit.solve(j, 6);
        left = fit.solve(1, 30);
        if left > before.1 {
            fit.x = before.0;
            fit.sections -= 1;
            break;
        }
    }

    let mut out = Sections { count: fit.sections, ..Sections::default() };
    for (s, c) in out.all.iter_mut().enumerate().take(fit.sections) {
        let j = 1 + 4 * s;
        let (mut b1, mut b2) = pair(fit.x[j], fit.x[j + 1]);
        if s == 0 {
            match zeros {
                Zeros::Free => {}
                Zeros::High => (b1, b2) = (-2.0, 1.0),
                Zeros::Notch(w) => (b1, b2) = (-2.0 * w.cos(), 1.0),
                Zeros::Band => {
                    let k = fit.x[j].tanh();
                    (b1, b2) = (-1.0 - k, k);
                }
            }
        }
        let (a1, a2) = pair(fit.x[j + 2], fit.x[j + 3]);
        let g = if s == 0 { fit.x[0].exp() } else { 1.0 };
        *c = if shape.cut {
            Coeffs { b0: 1.0 / g, b1: a1 / g, b2: a2 / g, a1: b1, a2: b2 }
        } else {
            Coeffs { b0: g, b1: g * b1, b2: g * b2, a1, a2 }
        };
    }
    out
}

/// The roots of c0 + c1 s + c2 s², s being 1 at `w0`, as e^s.
fn roots([c0, c1, c2]: [f64; 3], w0: f64) -> (f64, f64) {
    let (half, square) = (-c1 / (2.0 * c2), c0 / c2);
    let under = half * half - square;
    let (p, q) = if under < 0.0 {
        let r = (half * w0).exp();
        (-2.0 * r * ((-under).sqrt() * w0).cos(), r * r)
    } else {
        let r = [half + under.sqrt(), half - under.sqrt()].map(|s| (s * w0).exp());
        (-(r[0] + r[1]), r[0] * r[1])
    };
    unpair(p, q)
}
