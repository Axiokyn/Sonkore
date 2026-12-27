use crate::Complex;
use crate::butterflies::{self, Parts};
use std::f64::consts::TAU;

/// The steps of a Stockham transform: each one splits what is left in `p`
/// and puts the results in their place, so nothing has to be reordered.
struct Step {
    p: usize,
    /// What each part has left.
    m: usize,
    /// How many transforms go side by side.
    s: usize,
    /// e^(-2πi·j·q / (p·m)): for each j from 1 to p-1, its `m` real parts and
    /// then its `m` imaginary ones.
    turns: Vec<f64>,
}

/// The Fourier transform of `n` complex numbers, kept as two lists: the real
/// parts and the imaginary ones.
pub struct Fft {
    n: usize,
    steps: Vec<Step>,
    work: [Vec<f64>; 2],
}

/// e^(-2πi·k/n), exact at the eighths of the turn.
pub(crate) fn turn(k: usize, n: usize) -> Complex {
    // The angle is taken from the nearest quarter, where it is small.
    let k = (k % n) * 8;
    let (octant, rest) = (k / n, k % n);
    let part = |up: bool| {
        let r = if up { rest } else { n - rest };
        (TAU / 8.0 * (r as f64 / n as f64)).sin_cos()
    };
    let (sin, cos) = match octant {
        0 => part(true),
        1 => {
            let (s, c) = part(false);
            (c, s)
        }
        2 => {
            let (s, c) = part(true);
            (c, -s)
        }
        3 => {
            let (s, c) = part(false);
            (s, -c)
        }
        4 => {
            let (s, c) = part(true);
            (-s, -c)
        }
        5 => {
            let (s, c) = part(false);
            (-c, -s)
        }
        6 => {
            let (s, c) = part(true);
            (-c, s)
        }
        _ => {
            let (s, c) = part(false);
            (-s, c)
        }
    };
    Complex::new(cos, -sin)
}

fn factors(mut n: usize) -> Vec<usize> {
    let mut all = Vec::new();
    for p in [4, 2, 3, 5] {
        while n % p == 0 {
            all.push(p);
            n /= p;
        }
    }
    let mut p = 7;
    while n > 1 {
        if p * p > n {
            p = n;
        }
        while n % p == 0 {
            all.push(p);
            n /= p;
        }
        p += 2;
    }
    all
}

impl Fft {
    pub fn new(n: usize) -> Fft {
        assert!(n > 0, "a transform of nothing");
        let (mut left, mut s) = (n, 1);
        let steps = factors(n)
            .into_iter()
            .map(|p| {
                let m = left / p;
                let mut turns = Vec::with_capacity(2 * m * (p - 1));
                for j in 1..p {
                    turns.extend((0..m).map(|q| turn(j * q * s, n).re));
                    turns.extend((0..m).map(|q| turn(j * q * s, n).im));
                }
                let step = Step { p, m, s, turns };
                left = m;
                s *= p;
                step
            })
            .collect();
        Fft { n, steps, work: [vec![0.0; n], vec![0.0; n]] }
    }

    pub fn len(&self) -> usize {
        self.n
    }
    pub fn is_empty(&self) -> bool {
        false
    }

    /// X[k] = Σ x[j]·e^(-2πi·jk/n), in place. With `re` and `im` given the
    /// other way round it is the inverse, not divided by n.
    pub fn forward(&mut self, re: &mut [f64], im: &mut [f64]) {
        assert!(re.len() == self.n && im.len() == self.n, "the transform's length");
        let [wr, wi] = &mut self.work;
        let (mut from, mut to): (Parts, Parts) = ((re, im), (wr, wi));
        for step in &self.steps {
            butterflies::step(step.p, step.m, step.s, &step.turns, &from, &mut to);
            std::mem::swap(&mut from, &mut to);
        }
        if self.steps.len() % 2 == 1 {
            to.0.copy_from_slice(from.0);
            to.1.copy_from_slice(from.1);
        }
    }
}
