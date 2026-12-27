//! How long the transforms the player uses take: cargo run --profile fast
//! -p sonkore-fft --example speed
use sonkore_fft::{Complex, Imdct, RealFft};
use std::time::Instant;

fn time(name: &str, n: usize, mut f: impl FnMut()) {
    f();
    let rounds = 40_000_000 / (n * 12);
    let start = Instant::now();
    (0..rounds).for_each(|_| f());
    println!("{name} {n}: {:.2} µs", start.elapsed().as_secs_f64() * 1e6 / rounds as f64);
}

fn main() {
    for n in [512, 4096, 8192, 16_384, 65_536, 1920, 960, 1176, 1280, 9408] {
        let mut fft = RealFft::new(n);
        let mut x: Vec<f64> = (0..n).map(|i| (i * i % 97) as f64 / 97.0).collect();
        let mut s = vec![Complex::ZERO; fft.bins()];
        time("forward", n, || fft.forward(&x, &mut s));
        time("inverse", n, || fft.inverse(&s, &mut x));
    }
    for n in [128, 1024, 960, 120] {
        let mut t = Imdct::new(n);
        let x: Vec<f64> = (0..n).map(|i| (i * i % 97) as f64 / 97.0).collect();
        let mut y = vec![0.0; 2 * n];
        time("imdct", n, || t.transform(&x, &mut y));
    }
}
