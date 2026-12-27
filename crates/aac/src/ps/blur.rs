//! A second sound as loud as the first and unlike it (8.6.4.5): what the
//! channels do not have in common is made of this. It is the first one
//! through all-pass filters, and only delayed in the highest bands; and
//! quieter just after a sudden sound, that it would smear. The order of the
//! operations is that of FFmpeg's `aacps.c` (LGPL-2.1+).

use std::f64::consts::PI;

use super::ROW;
use super::data::BANDS;
use super::tables::{BANDS_20, BANDS_34};

type Row = [[f64; ROW]; 2];

/// Slots remembered: a power of two over the longest delay.
const PAST: usize = 16;
const LONG: usize = 14;
const LINKS: usize = 3;
/// Bands that go through the filters, at most.
const FILTERED: usize = 50;
/// Of each filter in the chain, how strong it is and its delay: whole slots
/// from the first one's on, and a part of one.
const STRENGTH: [f64; LINKS] = [0.65143905753106, 0.56471812200776, 0.48954165955695];
const DELAY: usize = 3;
const PART: [f64; LINKS] = [0.43, 0.75, 0.347];
const PART_BEFORE: f64 = 0.39;

/// The middle of each divided band, in eighths of a subband or in 24ths.
const MIDDLES_20: [i32; 10] = [-3, -1, 1, 3, 5, 7, 10, 14, 18, 22];
#[rustfmt::skip]
const MIDDLES_34: [i32; 32] = [
    2, 6, 10, 14, 18, 22, 26, 30, 34, -10, -6, -2, 51, 57, 15, 21, 27, 33, 39, 45, 54, 66, 78, 42, 102, 66, 78, 90,
    102, 114, 126, 90,
];

/// What does not depend on the sound.
struct Shape {
    /// Which value each band follows.
    follows: &'static [u8],
    /// Bands that are filtered, and until which the delay is long.
    filtered: usize,
    long: usize,
    /// Real and imaginary part of the turn of each band.
    before: [[f64; FILTERED]; 2],
    links: [[[f64; FILTERED]; 2]; LINKS],
    /// How strong each filter is in each band: less the higher.
    strength: [[f64; FILTERED]; LINKS],
}

impl Shape {
    fn new(many: bool) -> Shape {
        let (follows, filtered, long, full): (&[u8], _, _, _) =
            if many { (&BANDS_34, 50, 62, 32.0) } else { (&BANDS_20, 30, 42, 10.0) };
        let middle = |band: usize| match many {
            false => MIDDLES_20.get(band).map_or(band as f64 - 6.5, |m| f64::from(*m) / 8.0),
            true => MIDDLES_34.get(band).map_or(band as f64 - 26.5, |m| f64::from(*m) / 24.0),
        };
        let turn = |part: f64| {
            let angle = |band| -PI * part * middle(band);
            [std::array::from_fn(|band| angle(band).cos()), std::array::from_fn(|band| angle(band).sin())]
        };
        let less = |band: usize| (1.0 - 0.05 * (band as f64 - full)).clamp(0.0, 1.0);
        Shape {
            follows,
            filtered,
            long,
            before: turn(PART_BEFORE),
            links: PART.map(turn),
            strength: STRENGTH.map(|strength| std::array::from_fn(|band| strength * less(band))),
        }
    }
}

pub struct Blur {
    shape: Shape,
    /// Slots gone by.
    now: usize,
    past: [Row; PAST],
    links: [[[[f64; FILTERED]; 2]; DELAY + LINKS - 1]; LINKS],
    /// For each value: the energy's peak, that goes down slowly, its mean, and
    /// the mean of how far under the peak it is.
    peak: [f64; BANDS],
    mean: [f64; BANDS],
    under: [f64; BANDS],
}

impl Blur {
    pub fn new(many: bool) -> Blur {
        Blur {
            shape: Shape::new(many),
            now: 0,
            past: [[[0.0; ROW]; 2]; PAST],
            links: [[[[0.0; FILTERED]; 2]; DELAY + LINKS - 1]; LINKS],
            peak: [0.0; BANDS],
            mean: [0.0; BANDS],
            under: [0.0; BANDS],
        }
    }

    pub fn clear(&mut self) {
        self.now = 0;
        self.past.as_flattened_mut().as_flattened_mut().fill(0.0);
        self.links.as_flattened_mut().as_flattened_mut().as_flattened_mut().fill(0.0);
        [&mut self.peak, &mut self.mean, &mut self.under].into_iter().for_each(|x| x.fill(0.0));
    }

    /// Takes a slot of the sound and gives one of the other.
    pub fn run(&mut self, x: &Row, y: &mut Row) {
        let shape = &self.shape;
        let mut energy = [0.0; BANDS];
        for (&band, (re, im)) in shape.follows.iter().zip(x[0].iter().zip(&x[1])) {
            energy[usize::from(band)] += re * re + im * im;
        }
        let mut calm = [1.0; BANDS];
        for band in 0..BANDS {
            self.peak[band] = (0.76592833836465 * self.peak[band]).max(energy[band]);
            self.mean[band] += 0.25 * (energy[band] - self.mean[band]);
            self.under[band] += 0.25 * (self.peak[band] - energy[band] - self.under[band]);
            let under = 1.5 * self.under[band];
            calm[band] = if under > self.mean[band] { self.mean[band] / under } else { 1.0 };
        }

        let at = |back: usize| (self.now + PAST - back) % PAST;
        self.past[self.now % PAST] = *x;
        let (short, long) = (&self.past[at(1)], &self.past[at(LONG)]);
        for (y, (short, long)) in y.iter_mut().zip(short.iter().zip(long)) {
            y[..shape.long].copy_from_slice(&long[..shape.long]);
            y[shape.long..].copy_from_slice(&short[shape.long..]);
        }
        let x = &self.past[at(2)];
        let mut sound = [[0.0; FILTERED]; 2];
        let [c, d] = &shape.before;
        for i in 0..FILTERED {
            sound[0][i] = x[0][i] * c[i] - x[1][i] * d[i];
            sound[1][i] = x[0][i] * d[i] + x[1][i] * c[i];
        }
        for (m, link) in self.links.iter_mut().enumerate() {
            let [re, im] = &mut link[self.now % (DELAY + m)];
            let ([c, d], strength) = (&shape.links[m], &shape.strength[m]);
            for i in 0..FILTERED {
                let (a, b, s) = (sound[0][i], sound[1][i], strength[i]);
                sound[0][i] = re[i] * c[i] - im[i] * d[i] - s * a;
                sound[1][i] = re[i] * d[i] + im[i] * c[i] - s * b;
                re[i] = a + s * sound[0][i];
                im[i] = b + s * sound[1][i];
            }
        }
        for (y, sound) in y.iter_mut().zip(&sound) {
            y[..shape.filtered].copy_from_slice(&sound[..shape.filtered]);
            for (y, &band) in y.iter_mut().zip(shape.follows) {
                *y *= calm[usize::from(band)];
            }
        }
        self.now += 1;
    }

    /// What is left of a sound long gone, too small to matter, is slow to
    /// compute with.
    pub fn settle(&mut self) {
        // 60 is a multiple of all the delays.
        self.now %= 60 * PAST;
        let links = self.links.as_flattened_mut().as_flattened_mut().as_flattened_mut();
        for part in [links, &mut self.peak, &mut self.mean, &mut self.under] {
            part.iter_mut().for_each(|x| *x = if x.abs() < 1e-100 { 0.0 } else { *x });
        }
    }
}
