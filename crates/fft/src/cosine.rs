use crate::Fft;
use crate::fourier::turn;
use crate::lanes::{Many, for_lanes};

/// The cosine transform of the fourth kind, of an even length n:
/// y[j] = Σ x[k]·cos(π/n·(j + ½)·(k + ½)). It is its own inverse, times n/2.
pub struct Dct4 {
    n: usize,
    fft: Fft,
    /// e^(-iπ·(k + ⅛)/n).
    turns: [Vec<f64>; 2],
    re: Vec<f64>,
    im: Vec<f64>,
}

impl Dct4 {
    pub fn new(n: usize) -> Dct4 {
        assert!(n > 0 && n % 2 == 0, "an even length");
        let half = n / 2;
        Dct4 {
            n,
            fft: Fft::new(half),
            turns: [
                (0..half).map(|k| turn(8 * k + 1, 16 * n).re).collect(),
                (0..half).map(|k| turn(8 * k + 1, 16 * n).im).collect(),
            ],
            re: vec![0.0; half],
            im: vec![0.0; half],
        }
    }

    pub fn len(&self) -> usize {
        self.n
    }
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn transform(&mut self, x: &[f64], y: &mut [f64]) {
        assert!(x.len() == self.n && y.len() == self.n, "the transform's length");
        before(x, &self.turns, &mut self.re, &mut self.im);
        self.fft.forward(&mut self.re, &mut self.im);
        after(&self.re, &self.im, &self.turns, y);
    }
}

for_lanes! {
    /// (x[2k] + i·x[n-1-2k])·turn[k].
    fn before(x: &[f64], turns: &[Vec<f64>; 2], re: &mut [f64], im: &mut [f64]) {
        let half = re.len();
        assert!(x.len() == 2 * half && im.len() == half && turns.iter().all(|t| t.len() == half));
        let w = L::WIDTH;
        let mut k = 0;
        // SAFETY: k + w ≤ half, so 2k + 2w ≤ n: what is read from either end
        // of x, and written, is within the lengths just checked.
        while k + w <= half {
            unsafe {
                let [up, _] = L::load_pairs(x.as_ptr().add(2 * k));
                let [_, down] = L::load_pairs(x.as_ptr().add(2 * (half - k - w)));
                let turn = Many::load(turns[0].as_ptr().add(k), turns[1].as_ptr().add(k));
                Many { re: up, im: down.reversed() }.mul(turn).store(re.as_mut_ptr().add(k), im.as_mut_ptr().add(k));
            }
            k += w;
        }
        for k in k..half {
            let (a, b, c, s) = (x[2 * k], x[2 * half - 1 - 2 * k], turns[0][k], turns[1][k]);
            (re[k], im[k]) = (a * c - b * s, a * s + b * c);
        }
    }
}

for_lanes! {
    /// z = (re + i·im)·turn: y[2k] = its real part, y[n-1-2k] = minus the other.
    fn after(re: &[f64], im: &[f64], turns: &[Vec<f64>; 2], y: &mut [f64]) {
        let half = re.len();
        assert!(y.len() == 2 * half && im.len() == half && turns.iter().all(|t| t.len() == half));
        let w = L::WIDTH;
        let mut k = 0;
        // Both ends at once: the even places from the first half of the
        // products and the odd ones from the second, turned round.
        // SAFETY: k + w ≤ half, as in `before`.
        while k + w <= half {
            unsafe {
                let z = |at: usize| {
                    let turn = Many::<L>::load(turns[0].as_ptr().add(at), turns[1].as_ptr().add(at));
                    Many::load(re.as_ptr().add(at), im.as_ptr().add(at)).mul(turn)
                };
                let (here, there) = (z(k), z(half - k - w).reversed());
                L::store_by_turns([here.re, there.im.neg()], y.as_mut_ptr().add(2 * k));
            }
            k += w;
        }
        for k in k..half {
            let far = half - 1 - k;
            y[2 * k] = re[k] * turns[0][k] - im[k] * turns[1][k];
            y[2 * k + 1] = -(re[far] * turns[1][far] + im[far] * turns[0][far]);
        }
    }
}

/// The inverse modified cosine transform, from n frequencies to 2n samples:
/// y[j] = Σ x[k]·cos(π/n·(j + ½ + n/2)·(k + ½)). No window and no scale.
pub struct Imdct {
    dct: Dct4,
    flat: Vec<f64>,
}

impl Imdct {
    pub fn new(n: usize) -> Imdct {
        Imdct { dct: Dct4::new(n), flat: vec![0.0; n] }
    }

    /// How many frequencies it takes; it gives twice as many samples.
    pub fn len(&self) -> usize {
        self.dct.n
    }
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn transform(&mut self, x: &[f64], y: &mut [f64]) {
        let n = self.dct.n;
        assert!(y.len() == 2 * n, "twice the transform's length");
        self.dct.transform(x, &mut self.flat);
        // The rest repeats it, turned round and with the sign changed.
        let half = n / 2;
        y[..half].copy_from_slice(&self.flat[half..]);
        for (y, x) in y[half..half + n].iter_mut().zip(self.flat.iter().rev()) {
            *y = -x;
        }
        for (y, x) in y[half + n..].iter_mut().zip(&self.flat) {
            *y = -x;
        }
    }
}
