use crate::fourier::turn;
use crate::lanes::{Many, for_lanes, join, part};
use crate::{Complex, Fft};

/// The Fourier transform of `n` real numbers: n/2 + 1 frequencies, from zero
/// to half the rate.
pub struct RealFft {
    n: usize,
    fft: Fft,
    /// e^(-2πi·k/n) up to a quarter; only for even lengths, which go through
    /// a transform of half the size.
    turns: [Vec<f64>; 2],
    re: Vec<f64>,
    im: Vec<f64>,
}

impl RealFft {
    pub fn new(n: usize) -> RealFft {
        let half = if n % 2 == 0 { n / 2 } else { n };
        let turns = if n % 2 == 0 { 0..n / 4 + 1 } else { 0..0 };
        let turns = [turns.clone().map(|k| turn(k, n).re).collect(), turns.map(|k| turn(k, n).im).collect()];
        RealFft { n, fft: Fft::new(half), turns, re: vec![0.0; half], im: vec![0.0; half] }
    }

    pub fn len(&self) -> usize {
        self.n
    }
    pub fn is_empty(&self) -> bool {
        false
    }
    /// How many frequencies it gives.
    pub fn bins(&self) -> usize {
        self.n / 2 + 1
    }

    /// Room for a spectrum.
    pub fn spectrum(&self) -> Vec<Complex> {
        vec![Complex::ZERO; self.bins()]
    }

    /// X[k] = Σ x[j]·e^(-2πi·jk/n).
    pub fn forward(&mut self, time: &[f64], spectrum: &mut [Complex]) {
        assert!(time.len() == self.n && spectrum.len() == self.bins(), "the transform's lengths");
        if self.n % 2 == 1 {
            self.re.copy_from_slice(time);
            self.im.fill(0.0);
            self.fft.forward(&mut self.re, &mut self.im);
            for (k, x) in spectrum.iter_mut().enumerate() {
                *x = Complex::new(self.re[k], self.im[k]);
            }
            return;
        }
        part(time, &mut self.re, &mut self.im);
        self.fft.forward(&mut self.re, &mut self.im);
        // The even samples went as real parts and the odd ones as imaginary:
        // what is symmetric in the result tells them apart.
        spectrum[0] = Complex::new(self.re[0] + self.im[0], 0.0);
        spectrum[self.n / 2] = Complex::new(self.re[0] - self.im[0], 0.0);
        tell_apart(&self.re, &self.im, &self.turns, spectrum);
    }

    /// The way back, not divided by n: x[j] = Σ X[k]·e^(2πi·jk/n) over all n
    /// frequencies, the upper half being the mirror of the one given.
    pub fn inverse(&mut self, spectrum: &[Complex], time: &mut [f64]) {
        assert!(time.len() == self.n && spectrum.len() == self.bins(), "the transform's lengths");
        if self.n % 2 == 1 {
            (self.re[0], self.im[0]) = (spectrum[0].re, 0.0);
            for (k, x) in spectrum.iter().enumerate().skip(1) {
                (self.re[k], self.im[k]) = (x.re, x.im);
                (self.re[self.n - k], self.im[self.n - k]) = (x.re, -x.im);
            }
            self.fft.forward(&mut self.im, &mut self.re);
            time.copy_from_slice(&self.re);
            return;
        }
        let (first, last) = (spectrum[0].re, spectrum[self.n / 2].re);
        (self.re[0], self.im[0]) = (first + last, first - last);
        put_together(spectrum, &self.turns, &mut self.re, &mut self.im);
        self.fft.forward(&mut self.im, &mut self.re);
        join(&self.re, &self.im, time);
    }
}

for_lanes! {
    /// From half the frequencies to the middle: each one and its mirror.
    fn tell_apart(re: &[f64], im: &[f64], turns: &[Vec<f64>; 2], spectrum: &mut [Complex]) {
        let half = re.len();
        assert!(im.len() == half && spectrum.len() == half + 1 && turns.iter().all(|t| t.len() == half / 2 + 1));
        let flat = spectrum.as_mut_ptr().cast::<f64>();
        let mut k = 1;
        // SAFETY: k + WIDTH ≤ half/2 + 1 and the mirror ends at half - k ≥
        // half/2, so everything is within the lengths checked above; a
        // Complex is two f64 in a row (repr(C)).
        while k + L::WIDTH <= half / 2 + 1 && 2 * (k + L::WIDTH - 1) < half {
            unsafe {
                let mirror = half - k - (L::WIDTH - 1);
                let a = Many::<L>::load(re.as_ptr().add(k), im.as_ptr().add(k));
                let b = Many::<L>::load(re.as_ptr().add(mirror), im.as_ptr().add(mirror)).reversed().conj();
                let turn = Many::load(turns[0].as_ptr().add(k), turns[1].as_ptr().add(k));
                let even = a.add(b).scale(0.5);
                let odd = a.sub(b).scale(0.5).quarter().mul(turn);
                let (up, down) = (even.add(odd), even.sub(odd).conj().reversed());
                L::store_by_turns([up.re, up.im], flat.add(2 * k));
                L::store_by_turns([down.re, down.im], flat.add(2 * mirror));
            }
            k += L::WIDTH;
        }
        for k in k..=half / 2 {
            let (a, b) = (Complex::new(re[k], im[k]), Complex::new(re[half - k], -im[half - k]));
            let even = (a + b) * 0.5;
            let odd = (a - b) * Complex::new(0.0, -0.5) * Complex::new(turns[0][k], turns[1][k]);
            spectrum[half - k] = (even - odd).conj();
            spectrum[k] = even + odd;
        }
    }
}

for_lanes! {
    /// The way back of `tell_apart`.
    fn put_together(spectrum: &[Complex], turns: &[Vec<f64>; 2], re: &mut [f64], im: &mut [f64]) {
        let half = re.len();
        assert!(im.len() == half && spectrum.len() == half + 1 && turns.iter().all(|t| t.len() == half / 2 + 1));
        let flat = spectrum.as_ptr().cast::<f64>();
        let mut k = 1;
        // SAFETY: as in `tell_apart`.
        while k + L::WIDTH <= half / 2 + 1 && 2 * (k + L::WIDTH - 1) < half {
            unsafe {
                let mirror = half - k - (L::WIDTH - 1);
                let [a_re, a_im] = L::load_pairs(flat.add(2 * k));
                let [b_re, b_im] = L::load_pairs(flat.add(2 * mirror));
                let (a, b) = (Many { re: a_re, im: a_im }, Many { re: b_re, im: b_im }.reversed().conj());
                let turn = Many::load(turns[0].as_ptr().add(k), turns[1].as_ptr().add(k));
                let (even, odd) = (a.add(b), a.sub(b).mul(turn.conj()).quarter());
                let (up, down) = (even.sub(odd), even.add(odd).conj().reversed());
                up.store(re.as_mut_ptr().add(k), im.as_mut_ptr().add(k));
                down.store(re.as_mut_ptr().add(mirror), im.as_mut_ptr().add(mirror));
            }
            k += L::WIDTH;
        }
        for k in k..=half / 2 {
            let (a, b) = (spectrum[k], spectrum[half - k].conj());
            let (even, odd) = (a + b, (a - b) * Complex::new(turns[0][k], -turns[1][k]) * Complex::new(0.0, 1.0));
            let (x, y) = (even + odd, (even - odd).conj());
            (re[half - k], im[half - k]) = (y.re, y.im);
            (re[k], im[k]) = (x.re, x.im);
        }
    }
}
