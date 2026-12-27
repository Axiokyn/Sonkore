//! Against the definitions, added up term by term.

use sonkore_fft::{Complex, Dct4, Imdct, RealFft};
use std::f64::consts::PI;

fn noise(n: usize) -> Vec<f64> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64 ^ n as u64;
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
        })
        .collect()
}

/// The largest difference, relative to the size of the values.
fn error(got: &[f64], wanted: &[f64]) -> f64 {
    let size = (wanted.iter().map(|v| v * v).sum::<f64>() / wanted.len() as f64).sqrt().max(1e-300);
    got.iter().zip(wanted).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max) / size
}

const LENGTHS: [usize; 26] =
    [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15, 16, 18, 20, 30, 31, 36, 60, 64, 77, 120, 240, 480, 960, 2048];

#[test]
fn real_transforms() {
    for n in LENGTHS {
        let x = noise(n);
        let mut fft = RealFft::new(n);
        let mut got = vec![Complex::ZERO; fft.bins()];
        fft.forward(&x, &mut got);
        for (part, name) in [(0, "real"), (1, "imaginary")] {
            let wanted: Vec<f64> = (0..n / 2 + 1)
                .map(|k| {
                    let terms = x.iter().enumerate().map(|(j, v)| {
                        let a = -2.0 * PI * ((j * k) % n) as f64 / n as f64;
                        v * if part == 0 { a.cos() } else { a.sin() }
                    });
                    terms.sum()
                })
                .collect();
            let got: Vec<f64> = got.iter().map(|c| if part == 0 { c.re } else { c.im }).collect();
            let size = (n as f64).sqrt();
            let e = got.iter().zip(&wanted).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max) / size;
            assert!(e < 1e-12, "{n} {name}: {e:e}");
        }
        let mut back = vec![0.0; n];
        fft.inverse(&got, &mut back);
        back.iter_mut().for_each(|v| *v /= n as f64);
        assert!(error(&back, &x) < 1e-14, "{n}: back {:e}", error(&back, &x));
    }
}

#[test]
fn cosine_transforms() {
    for n in LENGTHS.into_iter().filter(|n| n % 2 == 0) {
        let x = noise(n);
        let cos = |j: f64, k: usize| (PI / n as f64 * j * (k as f64 + 0.5)).cos();
        let sum = |j: f64| x.iter().enumerate().map(|(k, v)| v * cos(j, k)).sum::<f64>();
        let wanted: Vec<f64> = (0..n).map(|j| sum(j as f64 + 0.5)).collect();
        let mut got = vec![0.0; n];
        Dct4::new(n).transform(&x, &mut got);
        assert!(error(&got, &wanted) < 1e-11, "{n}: {:e}", error(&got, &wanted));
        let wanted: Vec<f64> = (0..2 * n).map(|j| sum(j as f64 + 0.5 + n as f64 / 2.0)).collect();
        let mut got = vec![0.0; 2 * n];
        Imdct::new(n).transform(&x, &mut got);
        assert!(error(&got, &wanted) < 1e-11, "{n}: {:e}", error(&got, &wanted));
    }
}

/// Long ones there and back, where the sum would take too long.
#[test]
fn long_ones_come_back() {
    for n in [65_536, 65_536 * 15, 44_100, 1 << 20] {
        let x = noise(n);
        let mut fft = RealFft::new(n);
        let (mut spectrum, mut back) = (vec![Complex::ZERO; fft.bins()], vec![0.0; n]);
        fft.forward(&x, &mut spectrum);
        fft.inverse(&spectrum, &mut back);
        back.iter_mut().for_each(|v| *v /= n as f64);
        assert!(error(&back, &x) < 1e-14, "{n}: {:e}", error(&back, &x));
        // What it holds is the same on both sides (Parseval).
        let time: f64 = x.iter().map(|v| v * v).sum();
        let all: f64 = spectrum.iter().map(|c| 2.0 * c.norm_sqr()).sum::<f64>()
            - spectrum[0].norm_sqr()
            - if n % 2 == 0 { spectrum[n / 2].norm_sqr() } else { 0.0 };
        assert!((all / n as f64 / time - 1.0).abs() < 1e-13, "{n}");
    }
}
