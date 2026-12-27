//! From the sampling rate of the speech model to 48 kHz.
//!
//! The format leaves this filter open but not its delay, which must be that of
//! the transform (RFC 6716, section 4.2.9). These are the filters of the
//! reference decoder, computed without its roundings: flat within 0.02 dB up to
//! nine tenths of the band, with the images at least 75 dB below from a quarter
//! above it. One with a constant delay at all frequencies would have to dull
//! the treble or let more images through in the same time.

use crate::settle;

/// The most samples that come in at once: 20 ms at 16 kHz.
const LONGEST: usize = 320;
/// Taps of the interpolation from double the rate to 48 kHz.
const TAPS: usize = 8;
/// The longest delay, in samples, that brings each rate to its place.
const DELAY: usize = 7;

/// To double the rate: three first-order all-pass sections for the samples that
/// are there and three for those between them.
const EVEN: [f64; 3] = [1746.0 / 65536.0, 14986.0 / 65536.0, 39083.0 / 65536.0];
const ODD: [f64; 3] = [6854.0 / 65536.0, 25769.0 / 65536.0, 55542.0 / 65536.0];

/// From there, half of the taps for each twelfth of a sample, in 1/32768: the
/// other half are those of the opposite place, backwards.
const HALF: [[i16; TAPS / 2]; 12] = [
    [189, -600, 617, 30567],
    [117, -159, -1070, 29704],
    [52, 221, -2392, 28276],
    [-4, 529, -3350, 26341],
    [-48, 758, -3956, 23973],
    [-80, 905, -4235, 21254],
    [-99, 972, -4222, 18278],
    [-107, 967, -3957, 15143],
    [-103, 896, -3487, 11950],
    [-91, 773, -2865, 8798],
    [-71, 611, -2143, 5784],
    [-46, 425, -1375, 2996],
];

/// The whole taps, which also bring the sound to a full scale of 1.
static WHOLE: [[f64; TAPS]; 12] = {
    let scale = 32768.0 * 32768.0;
    let mut whole = [[0.0; TAPS]; 12];
    let mut i = 0;
    while i < 12 {
        let mut j = 0;
        while j < TAPS / 2 {
            whole[i][j] = HALF[i][j] as f64 / scale;
            whole[i][TAPS - 1 - j] = HALF[11 - i][j] as f64 / scale;
            j += 1;
        }
        i += 1;
    }
    whole
};

#[derive(Clone)]
pub struct Resampler {
    /// In kHz: 8, 12 or 16.
    rate: usize,
    /// The last samples that came in.
    late: [f64; DELAY],
    even: [f64; 3],
    odd: [f64; 3],
    /// The last samples at double the rate.
    double: [f64; TAPS],
}

fn all_pass(mut x: f64, taps: &[f64; 3], states: &mut [f64; 3]) -> f64 {
    for (tap, state) in taps.iter().zip(states) {
        let step = tap * (x - *state);
        (x, *state) = (*state + step, x + step);
    }
    x
}

impl Resampler {
    pub fn new(rate: usize) -> Resampler {
        Resampler { rate, late: [0.0; DELAY], even: [0.0; 3], odd: [0.0; 3], double: [0.0; TAPS] }
    }

    pub fn reset(&mut self) {
        *self = Resampler::new(self.rate);
    }

    /// Fills `out` from `x`, which has the same time at the lower rate.
    pub fn run(&mut self, x: &[f64], out: &mut [f64]) {
        let count = x.len();
        let delay = match self.rate {
            8 => 0,
            12 => 4,
            _ => 7,
        };
        let mut double = [0.0; TAPS + 2 * LONGEST];
        double[..TAPS].copy_from_slice(&self.double);
        let late = self.late[DELAY - delay..].iter().chain(x);
        for (&x, pair) in late.zip(double[TAPS..TAPS + 2 * count].chunks_exact_mut(2)) {
            pair[0] = all_pass(x, &EVEN, &mut self.even);
            pair[1] = all_pass(x, &ODD, &mut self.odd);
        }
        self.late.copy_from_slice(&x[count - DELAY..]);
        self.even = self.even.map(settle);
        self.odd = self.odd.map(settle);

        // Output frames in two samples.
        let step = 48 / self.rate;
        for (two, out) in double.windows(TAPS + 2).step_by(2).zip(out.chunks_exact_mut(step)) {
            for (i, out) in out.iter_mut().enumerate() {
                let at = 2 * i / step;
                let taps = &WHOLE[(2 * i % step) * 12 / step];
                *out = taps.iter().zip(&two[at..at + TAPS]).map(|(tap, x)| tap * x).sum();
            }
        }
        self.double.copy_from_slice(&double[2 * count..][..TAPS]);
    }
}
