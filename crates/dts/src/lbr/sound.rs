//! From subbands to sound: a transform of eight points takes each four
//! samples of a subband to as many lines of the spectrum, the tones are added
//! there, and a long transform takes it to sound.

use sonkore_fft::Imdct;

use super::residual::{Bands, PAST};
use super::tones::Tones;
use super::{MOST, SAMPLES, Setup};
use crate::tables::lbr::{BANK, WINDOW};

const LINES: usize = 128;

pub struct Bank {
    imdct: Imdct,
    /// Lines of the spectrum that are coded.
    coded: usize,
    window: Vec<f64>,
    turned: Vec<f64>,
    /// The second half of the last transform of each channel.
    past: [[f64; LINES]; MOST],
}

impl Bank {
    pub fn new(setup: &Setup) -> Bank {
        let lines = 32 << setup.range;
        let gain = f64::from(1 << (2 - setup.coded_range)).sqrt() / 131072.0;
        Bank {
            imdct: Imdct::new(lines),
            coded: setup.subbands * 4,
            window: WINDOW.iter().step_by(LINES / lines).map(|w| w * gain).collect(),
            turned: vec![0.0; 2 * lines],
            past: [[0.0; LINES]; MOST],
        }
    }

    pub fn reset(&mut self) {
        self.past = [[0.0; LINES]; MOST];
    }

    pub fn turn(&mut self, setup: &Setup, ch: usize, frame: u32, tones: &mut Tones, bands: &Bands, out: &mut [f64]) {
        let lines = self.window.len();
        let mut spectrum = [0.0; LINES];
        for (step, out) in out.chunks_exact_mut(lines).enumerate().take(SAMPLES / 4) {
            spectrum[self.coded..].fill(0.0);
            join(&bands[..setup.subbands], PAST + step * 4, &mut spectrum);
            tones.render(ch, frame, step, &mut spectrum);
            self.imdct.transform(&spectrum[..lines], &mut self.turned);
            let (now, next) = self.turned.split_at(lines);
            let past = &mut self.past[ch];
            for (i, out) in out.iter_mut().enumerate() {
                *out = past[i] + now[i] * self.window[i];
                past[i] = next[i] * self.window[lines - 1 - i];
            }
        }
    }
}

/// The lines of four samples of each subband, from `at` on.
fn join(bands: &[[f64; PAST + SAMPLES + 8]], at: usize, spectrum: &mut [f64; LINES]) {
    let [w0, w1, w2, w3, c1, c2, c3, c4, alias_1, alias_2] = BANK;
    let (lines, _) = spectrum.as_chunks_mut::<4>();
    for (lines, band) in lines.iter_mut().zip(bands) {
        let x: &[f64; 8] = band[at - 4..].first_chunk().unwrap();
        let a = x[0] * w0 - x[3] * w3;
        let b = x[1] * w1 - x[2] * w2;
        let c = x[6] * w1 + x[5] * w2;
        let d = x[7] * w0 + x[4] * w3;
        *lines = [
            c1 * b - c2 * c + c4 * a - c3 * d,
            c1 * d - c2 * a - c4 * b - c3 * c,
            c3 * b + c2 * d - c4 * c + c1 * a,
            c3 * a - c2 * b + c4 * d - c1 * c,
        ];
    }
    // What the high subbands have of their neighbours.
    for i in 12..bands.len().max(1) - 1 {
        let (first, second) = lines.split_at_mut(i + 1);
        let (first, second) = (&mut first[i], &mut second[0]);
        let mut cancel = |x: usize, y: usize, by: f64| {
            let (a, b) = (first[x] * by, second[y] * by);
            first[x] += b - a;
            second[y] -= b + a;
        };
        cancel(3, 0, alias_1);
        cancel(2, 1, alias_2);
    }
}
