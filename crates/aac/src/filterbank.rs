//! From the spectrum of a frame to its sound: the inverse transform, the
//! windows and the overlap with the frame before.
//!
//! The sound has the scale of the standard, where a full wave is ±32768.

use std::f64::consts::PI;
use std::iter::{repeat, repeat_n};

use sonkore_fft::Dct4;

use crate::channel::Sequence;

/// The rising half of a window, sine and Kaiser-Bessel.
type Shapes = [Vec<f64>; 2];

pub struct Filterbank {
    long: Dct4,
    short: Dct4,
    long_shapes: Shapes,
    short_shapes: Shapes,
    flat: Vec<f64>,
}

/// How a frame's window falls, and the next one's has to rise.
#[derive(Clone, Copy, Default)]
pub struct Slope {
    /// As a short window.
    pub short: bool,
    /// The Kaiser-Bessel shape, not the sine.
    pub kbd: bool,
}

fn shapes(n: usize, alpha: f64) -> Shapes {
    let sine = (0..n).map(|i| (PI / (2 * n) as f64 * (i as f64 + 0.5)).sin()).collect();
    // The sums of a Kaiser window, so that both halves' squares add up to 1.
    let bessel = |x: f64| {
        let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
        while term > sum * 1e-18 {
            term *= (x / 2.0 / k) * (x / 2.0 / k);
            sum += term;
            k += 1.0;
        }
        sum
    };
    let kaiser = |i: usize| bessel(PI * alpha * (4.0 * i as f64 * (n - i) as f64).sqrt() / n as f64);
    let total: f64 = (0..=n).map(kaiser).sum();
    let mut sum = 0.0;
    let kbd = (0..n)
        .map(|i| {
            sum += kaiser(i);
            (sum / total).sqrt()
        })
        .collect();
    [sine, kbd]
}

impl Filterbank {
    pub fn new(frame: usize) -> Filterbank {
        Filterbank {
            long: Dct4::new(frame),
            short: Dct4::new(frame / 8),
            long_shapes: shapes(frame, 4.0),
            short_shapes: shapes(frame / 8, 6.0),
            flat: vec![0.0; frame],
        }
    }

    /// Adds the frame to what the last one left in `overlap`, which is then
    /// what this one leaves. `last` is how the last frame's window fell, and
    /// then how this one's does, with its shape in `kbd`.
    ///
    /// Two windows that overlap only cancel what each of them folds if one
    /// falls as the other rises. Some encoders put together those that do not
    /// (a long one and then one that ends short ones). Both are short there,
    /// as in FFmpeg: the standard wants them as they are, but that is 3 dB
    /// farther from the sound that went in, or much more if the encoder only
    /// wrote it wrong.
    pub fn synthesize(
        &mut self,
        spectrum: &[f64],
        sequence: Sequence,
        last: &mut Slope,
        kbd: bool,
        overlap: &mut [f64],
        out: &mut [f64],
    ) {
        let frame = self.long.len();
        let short = self.short.len();
        assert!(spectrum.len() == frame && overlap.len() == frame && out.len() == frame, "the frame's length");
        // Where the short windows start: they are centered in the frame.
        let edge = (frame - short) / 2;
        let before = last.kbd;
        let rises_short = last.short || matches!(sequence, Sequence::Short | Sequence::Stop);
        if rises_short && !last.short {
            let long = self.long_shapes[usize::from(before)].iter().rev();
            let falling = self.short_shapes[usize::from(before)].iter().rev();
            let falling = repeat_n(&1.0, edge).chain(falling).chain(repeat(&0.0));
            overlap.iter_mut().zip(long.zip(falling)).for_each(|(x, (long, short))| *x *= short / long);
        }
        *last = Slope { short: matches!(sequence, Sequence::Start | Sequence::Short), kbd };
        out.copy_from_slice(overlap);
        overlap.fill(0.0);
        let flat = &mut self.flat[..];
        if sequence == Sequence::Short {
            let scale = 1.0 / short as f64;
            let rising = &self.short_shapes[usize::from(kbd)];
            for (w, x) in spectrum.chunks_exact(short).enumerate() {
                let flat = &mut flat[..short];
                self.short.transform(x, flat);
                let first = if w == 0 { &self.short_shapes[usize::from(before)] } else { rising };
                let mut add = |at: usize, value: f64| {
                    if at < frame { out[at] += value } else { overlap[at - frame] += value }
                };
                let half = short / 2;
                let from = edge + w * short;
                for i in 0..half {
                    add(from + i, flat[half + i] * first[i] * scale);
                    add(from + short - 1 - i, -flat[half + i] * first[short - 1 - i] * scale);
                    add(from + short + i, -flat[half - 1 - i] * rising[short - 1 - i] * scale);
                    add(from + 2 * short - 1 - i, -flat[half - 1 - i] * rising[i] * scale);
                }
            }
            return;
        }
        self.long.transform(spectrum, flat);
        let scale = 1.0 / frame as f64;
        let half = frame / 2;
        let (first, last) = flat.split_at(half);
        // The first half of the window's samples are `last` and then `last`
        // backwards with its sign changed; the second, `first` backwards and
        // `first`, both with their sign changed.
        if rises_short {
            let rising = &self.short_shapes[usize::from(before)];
            let (up, down) = out.split_at_mut(half);
            for ((y, x), w) in up[edge..].iter_mut().zip(&last[edge..]).zip(rising) {
                *y += x * w * scale;
            }
            for ((y, x), w) in down[..half - edge].iter_mut().zip(last[edge..].iter().rev()).zip(&rising[short / 2..]) {
                *y -= x * w * scale;
            }
            for (y, x) in down[half - edge..].iter_mut().zip(last[..edge].iter().rev()) {
                *y -= x * scale;
            }
        } else {
            let (up, down) = out.split_at_mut(half);
            let (rise, risen) = self.long_shapes[usize::from(before)].split_at(half);
            for ((y, x), w) in up.iter_mut().zip(last).zip(rise) {
                *y += x * w * scale;
            }
            for ((y, x), w) in down.iter_mut().zip(last.iter().rev()).zip(risen) {
                *y -= x * w * scale;
            }
        }
        let (up, down) = overlap.split_at_mut(half);
        if sequence == Sequence::Start {
            let rising = &self.short_shapes[usize::from(kbd)];
            for (y, x) in up[..edge].iter_mut().zip(first.iter().rev()) {
                *y = -x * scale;
            }
            for ((y, x), w) in up[edge..].iter_mut().zip(first[..half - edge].iter().rev()).zip(rising.iter().rev()) {
                *y = -x * w * scale;
            }
            for ((y, x), w) in down.iter_mut().zip(&first[..half - edge]).zip(rising[..short / 2].iter().rev()) {
                *y = -x * w * scale;
            }
        } else {
            let (rise, risen) = self.long_shapes[usize::from(kbd)].split_at(half);
            for ((y, x), w) in up.iter_mut().zip(first.iter().rev()).zip(risen.iter().rev()) {
                *y = -x * w * scale;
            }
            for ((y, x), w) in down.iter_mut().zip(first).zip(rise.iter().rev()) {
                *y = -x * w * scale;
            }
        }
    }

    /// The other way, for a long window: from the sound under it (which it
    /// spoils) to the spectrum.
    pub fn analyze(&mut self, sound: &mut [f64], sequence: Sequence, before: bool, kbd: bool, spectrum: &mut [f64]) {
        let frame = self.long.len();
        let short = self.short.len();
        let edge = (frame - short) / 2;
        let (up, down) = sound.split_at_mut(frame);
        if sequence == Sequence::Stop {
            up[..edge].fill(0.0);
            up[edge..].iter_mut().zip(&self.short_shapes[usize::from(before)]).for_each(|(x, w)| *x *= w);
        } else {
            up.iter_mut().zip(&self.long_shapes[usize::from(before)]).for_each(|(x, w)| *x *= w);
        }
        if sequence == Sequence::Start {
            down[edge + short..].fill(0.0);
            let falling = self.short_shapes[usize::from(kbd)].iter().rev();
            down[edge..].iter_mut().zip(falling).for_each(|(x, w)| *x *= w);
        } else {
            down.iter_mut().zip(self.long_shapes[usize::from(kbd)].iter().rev()).for_each(|(x, w)| *x *= w);
        }
        let half = frame / 2;
        for i in 0..half {
            self.flat[i] = -2.0 * (sound[3 * half - 1 - i] + sound[3 * half + i]);
            self.flat[half + i] = 2.0 * (sound[i] - sound[2 * half - 1 - i]);
        }
        self.long.transform(&self.flat, spectrum);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What two frames have in common comes back whole, also when what they
    /// say of their windows does not fit: both were short there.
    #[test]
    fn windows_that_do_not_fit() {
        use Sequence::{Long, Start, Stop};
        for frame in [1024, 960] {
            let mut bank = Filterbank::new(frame);
            let sound: Vec<f64> = (0..3 * frame).map(|i| ((i * i) as f64 * 0.37).sin()).collect();
            for (first, second) in [(Start, Stop), (Long, Stop), (Start, Long), (Stop, Stop), (Start, Start)] {
                for kbd in [false, true] {
                    let (mut spectrum, mut overlap) = (vec![0.0; frame], vec![0.0; frame]);
                    let (mut slope, mut out) = (Slope::default(), vec![0.0; frame]);
                    for (from, said, made) in [(0, first, Start), (frame, second, Stop)] {
                        let mut under = sound[from..from + 2 * frame].to_vec();
                        bank.analyze(&mut under, made, kbd, kbd, &mut spectrum);
                        bank.synthesize(&spectrum, said, &mut slope, kbd, &mut overlap, &mut out);
                    }
                    let apart = out.iter().zip(&sound[frame..]).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
                    assert!(apart < 1e-9, "{first:?} and {second:?} of {frame}: {apart:e}");
                }
            }
        }
    }
}
