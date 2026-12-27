//! The vocoder's arithmetic over all frequencies at once, written so that
//! the compiler turns it into vector instructions: AVX2 where the processor
//! has it (chosen when it runs), SSE2 otherwise.
//!
//! The angle and the rotation are polynomials (Chebyshev fits), right to
//! 10⁻¹² radians.

use sonkore_fft::Complex as C;

/// atan(√s)/√s for s from 0 to 1.
const ATAN: [f64; 14] = [
    0.9999999999981939,
    -0.3333333326243554,
    0.1999999533852382,
    -0.1428559236018775,
    0.11109428030637734,
    -0.0907679689730647,
    0.07614242520861059,
    -0.06366071888575593,
    0.050455201487390175,
    -0.03526723557088969,
    0.019937013729992032,
    -0.008241652103606611,
    0.002162710264591234,
    -0.0002665892243385315,
];
/// sin(√s)/√s and cos(√s) for √s from 0 to π.
const SIN: [f64; 10] = [
    0.9999999999999983,
    -0.16666666666664776,
    0.00833333333328332,
    -0.00019841269835798214,
    2.7557318909922385e-06,
    -2.5052097815320725e-08,
    1.60588243510441e-10,
    -7.644316795914611e-13,
    2.7889570767952798e-15,
    -7.223621573001914e-18,
];
const COS: [f64; 10] = [
    0.9999999999999925,
    -0.4999999999998654,
    0.04166666666622811,
    -0.0013888888883264038,
    2.4801586933547535e-05,
    -2.7557305357092115e-07,
    2.0876438171176855e-09,
    -1.1466195462946514e-11,
    4.740040657069536e-14,
    -1.3705863238829035e-16,
];

#[inline(always)]
fn poly<const N: usize>(c: &[f64; N], x: f64) -> f64 {
    let mut r = c[N - 1];
    for i in (0..N - 1).rev() {
        r = r * x + c[i];
    }
    r
}

/// The angle of `z` or of `-z`, whichever is within a quarter turn.
#[inline(always)]
fn angle(z: C) -> f64 {
    let (x, y) = (z.re.abs(), z.im.abs());
    let (big, small) = if x > y { (x, y) } else { (y, x) };
    let q = small / (big + 1e-300);
    let a = q * poly(&ATAN, q * q);
    let a = if x > y { a } else { std::f64::consts::FRAC_PI_2 - a };
    if (z.im < 0.0) != (z.re < 0.0) { -a } else { a }
}

#[inline(always)]
fn rotation(a: f64) -> C {
    let turns = a * (1.0 / std::f64::consts::TAU);
    // To the nearest whole turn (floor and round are calls without SSE4.1).
    const MAGIC: f64 = 6_755_399_441_055_744.0;
    let a = (turns - ((turns + MAGIC) - MAGIC)) * std::f64::consts::TAU;
    let s = a * a;
    C::new(poly(&COS, s), a * poly(&SIN, s))
}

/// Two versions of a function: with AVX2 and without.
macro_rules! vectorised {
    ($(#[$doc:meta])* pub fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        #[allow(clippy::too_many_arguments)]
        pub fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn plain($($arg: $ty),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2,fma")]
                fn wide($($arg: $ty),*) { plain($($arg),*) }
                if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
                    // SAFETY: the processor has both.
                    return unsafe { wide($($arg),*) };
                }
            }
            plain($($arg),*)
        }
    };
}

vectorised! {
    /// Adds `a · conj(b)`.
    pub fn add_product(out: &mut [C], a: &[C], b: &[C]) {
        for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
            o.re += a.re * b.re + a.im * b.im;
            o.im += a.im * b.re - a.re * b.im;
        }
    }
}

vectorised! {
    /// Adds the squared size.
    pub fn add_power(out: &mut [f64], a: &[C]) {
        for (o, a) in out.iter_mut().zip(a) {
            *o += a.re * a.re + a.im * a.im;
        }
    }
}

vectorised! {
    /// `turn · by / |by|` (as it was where `by` is nothing), kept at size 1.
    pub fn turn_by(turn: &mut [C], by: &[C]) {
        for (t, b) in turn.iter_mut().zip(by) {
            let none = b.re * b.re + b.im * b.im < 1e-280;
            let (re, im) = if none { (1.0, 0.0) } else { (b.re, b.im) };
            let (x, y) = (t.re * re - t.im * im, t.re * im + t.im * re);
            let size = 1.0 / (x * x + y * y).sqrt();
            *t = C::new(x * size, y * size);
        }
    }
}

vectorised! {
    /// Every angle times `by`, as a rotation.
    pub fn scale_angles(z: &mut [C], by: f64) {
        for z in z {
            *z = rotation(angle(*z) * by);
        }
    }
}

vectorised! {
    /// One of every `step` samples of `x` through the filter `taps` (the
    /// same from both ends), times `window`.
    pub fn thin_out(out: &mut [f64], x: &[f64], taps: &[f64], step: usize, window: &[f64]) {
        for (i, (o, w)) in out.iter_mut().zip(window).enumerate() {
            let x = &x[i * step..][..taps.len()];
            let mut sums = [0.0; 8];
            for (x, h) in x.as_chunks::<8>().0.iter().zip(taps.as_chunks::<8>().0) {
                for ((s, x), h) in sums.iter_mut().zip(x).zip(h) {
                    *s += x * h;
                }
            }
            *o = sums.iter().sum::<f64>() * w;
        }
    }
}

vectorised! {
    /// The way back: adds every sample of `x`, `step` apart, spread by the
    /// filter.
    pub fn fill_in(out: &mut [f64], x: &[f64], taps: &[f64], step: usize) {
        for (i, x) in x.iter().enumerate() {
            let out = &mut out[i * step..][..taps.len()];
            for (o, h) in out.as_chunks_mut::<8>().0.iter_mut().zip(taps.as_chunks::<8>().0) {
                for (o, h) in o.iter_mut().zip(h) {
                    *o += x * h;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_and_rotations() {
        for i in 0..20_000 {
            let a = (i as f64 / 10_000.0 - 1.0) * 0.999999 * std::f64::consts::PI;
            let z = C::polar(10f64.powi(i % 60 - 30), a);
            let e = (z.im / z.re).atan();
            assert!((angle(z) - e).abs() < 2e-12, "{z:?}: {} {e}", angle(z));
            for by in [1.0, -0.02, 7.5, 319.0] {
                let (r, e) = (rotation(a * by), C::polar(1.0, a * by));
                assert!((r - e).norm() < 1e-12, "{a} x {by}: {r:?} {e:?}");
            }
        }
        assert_eq!(angle(C::new(0.0, 0.0)), std::f64::consts::FRAC_PI_2);
    }
}
