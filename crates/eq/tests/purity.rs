//! What the equalizer adds of its own: rounding noise and turns of the phase
//! that the analog filter does not have.

use std::f64::consts::TAU;

use sonkore_eq::FilterType::{self, HighShelf, LowShelf, Peaking};
use sonkore_eq::biquad::{Coeffs, State};
use sonkore_eq::exact::{self, Shape};

/// A number in two halves: twice the precision.
#[derive(Clone, Copy, Default)]
struct Double(f64, f64);

impl Double {
    fn plus(self, o: Double) -> Double {
        let sum = self.0 + o.0;
        let b = sum - self.0;
        let lost = (self.0 - (sum - b)) + (o.0 - b) + self.1 + o.1;
        let high = sum + lost;
        Double(high, lost - (high - sum))
    }

    fn times(self, k: f64) -> Double {
        let product = self.0 * k;
        let lost = self.0.mul_add(k, -product) + self.1 * k;
        let high = product + lost;
        Double(high, lost - (high - product))
    }
}

/// Loud noise and bass through each band, against the same in twice the
/// precision: a 32-bit device's last bit is at -192 dB.
#[test]
fn the_rounding_is_below_any_device() {
    for rate in [44_100.0, 384_000.0] {
        for (kind, hz, q, gain) in [
            (Peaking, 20.0, 1.41, 6.0),
            (LowShelf, 30.0, 0.7, 9.0),
            (Peaking, 100.0, 5.0, -8.0),
            (HighShelf, 9000.0, 0.7, -6.0),
        ] {
            let sections = exact::design(&Shape::new(kind, hz, q, gain), rate);
            let mut states = vec![State::default(); sections.len()];
            let mut exact = vec![[Double::default(); 2]; sections.len()];
            let mut random = 88_172_645_463_325_252u64;
            let mut wrong = 0.0;
            let (skip, count) = (50_000, 150_000);
            for i in 0..skip + count {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                let noise = (random >> 11) as f64 / (1u64 << 52) as f64 - 1.0;
                let x = 0.4 * noise + 0.4 * (TAU * 50.0 * i as f64 / rate).sin();
                let (mut y, mut z) = ([x, x], Double(x, 0.0));
                for ((c, state), s) in sections.iter().zip(&mut states).zip(&mut exact) {
                    y = state.process(c, y);
                    let out = z.times(c.b0).plus(s[0]);
                    s[0] = z.times(c.b1).plus(out.times(-c.a1)).plus(s[1]);
                    s[1] = z.times(c.b2).plus(out.times(-c.a2));
                    z = out;
                }
                if i >= skip {
                    wrong += (y[0] - z.0 - z.1).powi(2);
                }
            }
            let db = 10.0 * (wrong / count as f64).log10();
            assert!(db < -210.0, "{kind:?} {hz} Hz at {rate}: {db:.0} dB");
        }
    }
}

type C = (f64, f64);

fn over(a: C, b: C) -> C {
    let size = b.0 * b.0 + b.1 * b.1;
    ((a.0 * b.0 + a.1 * b.1) / size, (a.1 * b.0 - a.0 * b.1) / size)
}

/// The phase of the sections at `hz` (radians).
fn phase(sections: &[Coeffs], rate: f64, hz: f64) -> f64 {
    let w = TAU * hz / rate;
    let at =
        |c0: f64, c1: f64, c2: f64| (c0 + c1 * w.cos() + c2 * (2.0 * w).cos(), -c1 * w.sin() - c2 * (2.0 * w).sin());
    let one = |c: &Coeffs| over(at(c.b0, c.b1, c.b2), at(1.0, c.a1, c.a2));
    sections.iter().map(|c| one(c).1.atan2(one(c).0)).sum()
}

/// The phase of the analog filter it is made after, at `x` times its frequency.
fn analog(kind: FilterType, q: f64, gain: f64, x: f64) -> f64 {
    let a = 10f64.powf(gain / 40.0);
    let r = a.sqrt() / q;
    let at = |c0: f64, c1: f64, c2: f64| (c0 - c2 * x * x, c1 * x);
    let z = match kind {
        Peaking => over(at(1.0, a / q, 1.0), at(1.0, 1.0 / (a * q), 1.0)),
        LowShelf => over(at(a, r, 1.0), at(1.0, r, a)),
        _ => over(at(1.0, r, a), at(a, r, 1.0)),
    };
    z.1.atan2(z.0)
}

/// The phase follows the analog filter's up to 20 kHz, but for a delay of
/// less than three microseconds that is the same for every frequency.
#[test]
fn the_phase_is_the_analog_one() {
    for (rate, most) in [(44_100.0, 5.0), (96_000.0, 0.2)] {
        for (kind, f, q, gain) in [
            (Peaking, 100.0, 1.0, 6.0),
            (Peaking, 3000.0, 2.0, -6.0),
            (Peaking, 8000.0, 3.0, -8.0),
            (Peaking, 16_000.0, 1.41, 9.0),
            (HighShelf, 9000.0, 0.7, -6.0),
            (LowShelf, 100.0, 0.7, 6.0),
        ] {
            let sections = exact::design(&Shape::new(kind, f, q, gain), rate);
            let apart: Vec<(f64, f64)> = (0..300)
                .map(|i| 20.0 * 1000f64.powf(i as f64 / 299.0))
                .map(|hz| {
                    let d = phase(&sections, rate, hz) - analog(kind, q, gain, hz / f);
                    (hz, (d - TAU * (d / TAU).round()).to_degrees())
                })
                .collect();
            let slope = apart.iter().map(|(h, d)| h * d).sum::<f64>() / apart.iter().map(|(h, _)| h * h).sum::<f64>();
            let left = apart.iter().map(|(h, d)| (d - slope * h).abs()).fold(0.0, f64::max);
            let delay = -slope / 360.0 * 1e6;
            assert!(left < most, "{kind:?} {f} Hz at {rate}: {left:.2} degrees");
            assert!(delay.abs() < 3.0, "{kind:?} {f} Hz at {rate}: {delay:.2} microseconds");
        }
    }
}
