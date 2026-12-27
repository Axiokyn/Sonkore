use crate::window::WINDOW;
use std::f64::consts::PI;
use std::sync::LazyLock;

/// The filter bank that turns 32 bands into sound, for one channel: each
/// sample of the bands gives 32 samples.
pub struct Synthesis {
    /// The last 16 rows of the matrixing, in a ring.
    rows: Box<[[f64; 64]; 16]>,
    /// The newest one.
    first: usize,
}

impl Synthesis {
    pub fn new() -> Synthesis {
        Synthesis { rows: Box::new([[0.0; 64]; 16]), first: 0 }
    }

    pub fn reset(&mut self) {
        self.rows.iter_mut().for_each(|row| row.fill(0.0));
    }

    /// Writes 32 samples, every `step` places of `out`.
    pub fn run(&mut self, cosines: &Cosines, bands: &[f64; 32], out: &mut [f64], step: usize) {
        self.first = (self.first + 15) % 16;
        // row[i] = Σ bands[k]·cos(π/64·(16 + i)·(2k + 1)): the 32 different
        // values, unfolded.
        let c = cosines.transform(bands);
        let row = &mut self.rows[self.first];
        row[..16].copy_from_slice(&c[16..]);
        row[16] = 0.0;
        for i in 17..48 {
            row[i] = -c[48 - i];
        }
        for i in 48..64 {
            row[i] = -c[i - 48];
        }
        let mut sum = [0.0; 32];
        for (i, window) in WINDOW.chunks_exact(32).enumerate() {
            let row = &self.rows[(self.first + i) % 16];
            let half = if i % 2 == 0 { &row[..32] } else { &row[32..] };
            for ((sum, x), w) in sum.iter_mut().zip(half).zip(window) {
                *sum += x * w;
            }
        }
        for (out, sum) in out.iter_mut().step_by(step).zip(sum) {
            *out = sum;
        }
    }
}

/// The cosines of the transform of 32 values, y[n] = Σ x[k]·cos(π/64·n·(2k + 1)).
/// Its odd places are a transform of the fourth kind of half the length and
/// the even ones the same thing again, down to four.
pub struct Cosines {
    odd16: [[f64; 16]; 16],
    odd8: [[f64; 8]; 8],
    odd4: [[f64; 4]; 4],
    last: [[f64; 4]; 4],
}

pub static COSINES: LazyLock<Cosines> = LazyLock::new(|| Cosines {
    odd16: fourth_kind(),
    odd8: fourth_kind(),
    odd4: fourth_kind(),
    last: std::array::from_fn(|k| std::array::from_fn(|n| (PI / 8.0 * (n * (2 * k + 1)) as f64).cos())),
});

/// cos(π/n·(j + ½)·(k + ½)).
pub fn fourth_kind<const N: usize>() -> [[f64; N]; N] {
    std::array::from_fn(|k| {
        std::array::from_fn(|j| (PI / (4 * N) as f64 * ((2 * j + 1) * (2 * k + 1) % (8 * N)) as f64).cos())
    })
}

/// y[j] = Σ x[k]·matrix[k][j].
#[inline(always)]
pub fn product<const N: usize>(x: &[f64; N], matrix: &[[f64; N]; N]) -> [f64; N] {
    let mut y = [0.0; N];
    for (x, row) in x.iter().zip(matrix) {
        for (y, m) in y.iter_mut().zip(row) {
            *y += x * m;
        }
    }
    y
}

/// The sums and the differences of the values at the same distance from either end.
#[inline(always)]
fn fold<const N: usize, const HALF: usize>(x: &[f64; N]) -> ([f64; HALF], [f64; HALF]) {
    (std::array::from_fn(|k| x[k] + x[N - 1 - k]), std::array::from_fn(|k| x[k] - x[N - 1 - k]))
}

impl Cosines {
    #[inline(always)]
    fn transform(&self, x: &[f64; 32]) -> [f64; 32] {
        let (x, odd) = fold::<32, 16>(x);
        let odd16 = product(&odd, &self.odd16);
        let (x, odd) = fold::<16, 8>(&x);
        let odd8 = product(&odd, &self.odd8);
        let (x, odd) = fold::<8, 4>(&x);
        let odd4 = product(&odd, &self.odd4);
        let last = product(&x, &self.last);
        let mut y = [0.0; 32];
        for (i, v) in odd16.into_iter().enumerate() {
            y[2 * i + 1] = v;
        }
        for (i, v) in odd8.into_iter().enumerate() {
            y[4 * i + 2] = v;
        }
        for (i, v) in odd4.into_iter().enumerate() {
            y[8 * i + 4] = v;
        }
        for (i, v) in last.into_iter().enumerate() {
            y[8 * i] = v;
        }
        y
    }
}
