//! From residuals to samples: the predictions, the core and the mixes undone,
//! all of it in integers.

use super::DAMAGED;
use super::header::{Band, Frame, Set, next_mixed};
use super::segment::{PAST, Plane, Samples};
use crate::Error;
use crate::core::sound::Sound;
use crate::number::{clip, mul};
use crate::speaker::{LS, LSS, RS, RSS};
use crate::tables::xll::BANDS;

/// The sound that comes out.
#[derive(Default)]
pub struct Work {
    pub frames: usize,
    pub speakers: Vec<usize>,
    planes: Vec<Vec<i32>>,
}

impl Work {
    pub fn channel(&self, speaker: usize) -> Option<&[i32]> {
        let at = self.speakers.iter().position(|&s| s == speaker)?;
        Some(&self.planes[at][..self.frames])
    }

    /// Works out the samples of the first `segments` segments, in each band.
    pub fn restore(
        &mut self,
        frame: &Frame,
        sets: &[Set],
        samples: &mut Samples,
        segments: usize,
        core: Option<(&Sound<i32>, u32)>,
    ) -> Result<(), Error> {
        let count = segments * frame.segment;
        let bands = &mut samples.bands[..sets[0].bands.len()];
        for (index, planes) in bands.iter_mut().enumerate() {
            let mut first = 0;
            for (i, set) in sets.iter().enumerate() {
                let channels = set.speakers.len();
                let planes = &mut planes[first..first + channels];
                let band = &set.bands[index];
                for (ch, plane) in planes.iter_mut().enumerate() {
                    predict(band, ch, &mut plane.samples[..count]);
                }
                part_pairs(band, planes, count);
                if index == 0 && set.needs_core() {
                    let scaled = next_mixed(sets, i).map(|o| &sets[o].inverses[first..first + channels]);
                    let (core, rate) = core.ok_or(DAMAGED)?;
                    if rate != set.rate || core.frames != frame.samples() {
                        return Err(Error::Invalid("DTS core that does not match its Master Audio"));
                    }
                    add_core(frame, set, core, scaled, planes, count)?;
                }
                for (ch, plane) in planes.iter_mut().enumerate() {
                    add_low(band.below(frame, ch), band.zeros[ch], band.low[ch] > 0, plane, count);
                }
                first += channels;
            }
            let mut first = 0;
            for set in sets {
                let (before, own) = planes.split_at_mut(first);
                if set.is_mixed() && set.bands[index].mixed {
                    let channels = set.speakers.len();
                    for (plane, gains) in before.iter_mut().zip(set.gains.chunks_exact(channels)) {
                        for (own, &gain) in own.iter().zip(gains).filter(|(_, gain)| **gain != 0) {
                            take_out(&mut plane.samples[..count], &own.samples, gain);
                            take_out(&mut plane.past, &own.past, gain);
                        }
                    }
                }
                first += set.speakers.len();
            }
        }
        Ok(())
    }

    /// Makes the sound of it. `samples` has so many in each band.
    pub fn finish(&mut self, sets: &[Set], samples: &mut Samples, count: usize) {
        self.speakers.clear();
        self.speakers.extend(sets.iter().flat_map(|s| &s.speakers));
        let channels = self.speakers.len();
        if self.planes.len() < channels {
            self.planes.resize_with(channels, Vec::new);
        }
        let double = sets[0].bands.len() > 1;
        self.frames = if double { 2 * count } else { count };
        let [low, high] = &mut samples.bands;
        for (ch, (out, low)) in self.planes.iter_mut().zip(low).enumerate().take(channels) {
            if double {
                let high = &mut high[ch];
                out.resize(self.frames, 0);
                join(&mut low.samples, &mut high.samples, &high.past, count, out);
            } else {
                std::mem::swap(out, &mut low.samples);
            }
        }
        let width = sets[0].width();
        let (up, most) = (width - sets[0].bits, 1 << (width - 1));
        for x in self.planes[..channels].iter_mut().flat_map(|plane| &mut plane[..self.frames]) {
            *x = x.wrapping_shl(up).clamp(-most, most - 1);
        }
    }
}

/// Puts the core's sound from the sample `from` on, in the place of what
/// could not be restored. The channels it does not have are silent.
pub fn use_core(sets: &[Set], samples: &mut Samples, core: Option<&Sound<i32>>, from: usize) {
    let down = 24 - sets[0].bits;
    let [low, high] = &mut samples.bands;
    let speakers = sets.iter().flat_map(|s| &s.speakers);
    for (plane, &speaker) in low.iter_mut().zip(speakers) {
        let out = &mut plane.samples[from..];
        match core.and_then(|core| find(core, speaker)) {
            Some(core) => out.iter_mut().zip(&core[from..]).for_each(|(x, &y)| *x = round(y, down)),
            None => out.fill(0),
        }
    }
    if sets[0].bands.len() > 1 {
        let channels = sets.iter().map(|s| s.speakers.len()).sum();
        for plane in &mut high[..channels] {
            plane.samples[from..].fill(0);
            if from == 0 {
                plane.past.fill(0);
            }
        }
    }
}

/// The core's channel for a loudspeaker: its surround ones may be at the
/// sides.
fn find(core: &Sound<i32>, speaker: usize) -> Option<&[i32]> {
    core.channel(speaker).or_else(|| match speaker {
        LSS => core.channel(LS),
        RSS => core.channel(RS),
        _ => None,
    })
}

#[inline(always)]
fn round(x: i32, down: u32) -> i32 {
    x.wrapping_add(1 << down >> 1) >> down
}

fn predict(band: &Band, ch: usize, samples: &mut [i32]) {
    let order = band.adaptive[ch];
    if order == 0 {
        for _ in 0..band.fixed[ch] {
            let mut last = 0i32;
            for x in &mut *samples {
                last = last.wrapping_add(*x);
                *x = last;
            }
        }
        return;
    }
    // From reflection coefficients to those of a filter; the one for the
    // sample furthest back first.
    let mut filter = [0i32; 16];
    for (n, &by) in band.reflection[ch][..order].iter().enumerate() {
        for k in 0..n.div_ceil(2) {
            let (a, b) = (filter[k], filter[n - 1 - k]);
            filter[k] = a.wrapping_add(mul(by, b, 16));
            filter[n - 1 - k] = b.wrapping_add(mul(by, a, 16));
        }
        filter[n] = by;
    }
    let filter = &mut filter[..order];
    filter.reverse();
    for i in order..samples.len() {
        let (last, next) = samples.split_at_mut(i);
        let sum = last[i - order..].iter().zip(&*filter).fold(0i64, |sum, (&x, &c)| sum + i64::from(x) * i64::from(c));
        next[0] = next[0].wrapping_sub(clip(crate::number::norm(sum, 16)));
    }
}

/// Undoes what the second channel of each pair took from the first, and puts
/// the channels in their places.
fn part_pairs(band: &Band, planes: &mut [Plane], count: usize) {
    for (pair, &by) in planes.chunks_exact_mut(2).zip(&band.pairs).filter(|(_, by)| **by != 0) {
        let [a, b] = pair else { continue };
        for (y, &x) in b.samples[..count].iter_mut().zip(&a.samples) {
            *y = y.wrapping_add(x.wrapping_mul(by).wrapping_add(4) >> 3);
        }
    }
    let mut order = band.order;
    for i in 0..planes.len() {
        while order[i] != i {
            let to = order[i];
            let (a, b) = (i.min(to), i.max(to));
            let (first, second) = planes.split_at_mut(b);
            std::mem::swap(&mut first[a].samples, &mut second[0].samples);
            order.swap(i, to);
        }
    }
}

/// The residual is over the core, which is taken with as many bits as the
/// high part has. `scaled`: what the core was scaled by, to undo it.
fn add_core(
    frame: &Frame,
    set: &Set,
    core: &Sound<i32>,
    scaled: Option<&[i32]>,
    planes: &mut [Plane],
    count: usize,
) -> Result<(), Error> {
    for (ch, plane) in planes.iter_mut().enumerate().filter(|(ch, _)| !set.is_whole(*ch)) {
        let core = find(core, set.speakers[ch]).ok_or(DAMAGED)?;
        let down = 24 - set.bits + set.bands[0].below(frame, ch);
        if down > 24 {
            return Err(DAMAGED);
        }
        let core = plane.samples[..count].iter_mut().zip(core);
        match scaled.map(|scaled| scaled[ch]) {
            Some(inverse) => core.for_each(|(x, &y)| *x = x.wrapping_add(clip(round(mul(y, inverse, 16), down)))),
            None => core.for_each(|(x, &y)| *x = x.wrapping_add(round(y, down))),
        }
    }
    Ok(())
}

/// The low bits below the high ones.
fn add_low(below: u32, zeros: u32, some: bool, plane: &mut Plane, count: usize) {
    if below == 0 {
        return;
    }
    let samples = &mut plane.samples[..count];
    if some {
        for (x, &low) in samples.iter_mut().zip(&plane.low) {
            *x = x.wrapping_shl(below).wrapping_add(low << zeros);
        }
    } else {
        samples.iter_mut().for_each(|x| *x = x.wrapping_shl(below));
    }
}

/// Takes `from`, which was mixed in, out of `samples`.
fn take_out(samples: &mut [i32], from: &[i32], gain: i32) {
    for (x, &y) in samples.iter_mut().zip(from) {
        *x = x.wrapping_sub(mul(y, gain, 15));
    }
}

/// Joins two bands of frequency into sound at twice their rate.
fn join(low: &mut Vec<i32>, high: &mut [i32], past: &[i32; PAST], count: usize, out: &mut [i32]) {
    let lift = |x: &mut [i32], y: &[i32], by: i32, bits: u32| {
        for (x, &y) in x.iter_mut().zip(y) {
            *x = x.wrapping_sub(mul(y, by, bits));
        }
    };
    let high = &mut high[..count];
    let whole = low.len();
    low.truncate(count);
    lift(low, high, BANDS[0], 22);
    lift(high, low, BANDS[1], 22);
    lift(low, high, BANDS[2], 22);
    lift(high, low, BANDS[3], 22);
    low.splice(..0, past.iter().copied());
    for i in 0..8 {
        let low = &mut low[PAST - i..][..count];
        lift(low, high, BANDS[4 + i], 23);
        lift(high, low, BANDS[12 + i], 23);
        lift(low, high, BANDS[4 + i], 23);
    }
    for (out, (&high, &low)) in out.chunks_exact_mut(2).zip(high.iter().zip(&low[1..])) {
        out.copy_from_slice(&[high, low]);
    }
    low.resize(whole, 0);
}
