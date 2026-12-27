//! From the core's subbands to channels of sound, in either arithmetic, and
//! what encoders did to the channels undone.

use super::{BASS_PAST, BLOCKS, Core, MOST, More, PAST};
use crate::number::{clip, mul};
use crate::speaker::{CS, L, LFE, LS, R, RS};
use crate::{fixed, synth};

/// Channels of sound, and the loudspeaker of each.
#[derive(Default)]
pub struct Sound<T> {
    pub frames: usize,
    pub speakers: Vec<usize>,
    /// There may be more of them than channels in use.
    planes: Vec<Vec<T>>,
}

impl<T: Copy + Default> Sound<T> {
    /// Room for so many channels of so many frames.
    pub fn new(channels: usize, frames: usize) -> Sound<T> {
        Sound { frames: 0, speakers: Vec::with_capacity(channels), planes: vec![vec![T::default(); frames]; channels] }
    }

    pub fn channel(&self, speaker: usize) -> Option<&[T]> {
        let at = self.speakers.iter().position(|&s| s == speaker)?;
        Some(&self.planes[at][..self.frames])
    }

    /// The channels of two loudspeakers, if both are there.
    fn pair(&mut self, a: usize, b: usize) -> Option<(&mut [T], &mut [T])> {
        let of = |speaker: usize| self.speakers.iter().position(|&s| s == speaker);
        let [a, b] = self.planes.get_disjoint_mut([of(a)?, of(b)?]).ok()?;
        Some((&mut a[..self.frames], &mut b[..self.frames]))
    }

    /// The sound of a channel, to be written.
    pub fn plane(&mut self, at: usize) -> &mut [T] {
        &mut self.planes[at][..self.frames]
    }

    /// A new frame, whose channels are of these loudspeakers.
    pub fn start(&mut self, speakers: &[usize], bass: bool, frames: usize) {
        self.frames = frames;
        self.speakers.clear();
        self.speakers.extend_from_slice(speakers);
        if bass {
            self.speakers.push(LFE);
        }
    }

    /// Adds of `from` to `into`, sample by sample.
    fn mix(&mut self, into: usize, from: usize, by: impl Fn(T, T) -> T) {
        if let Some((into, from)) = self.pair(into, from) {
            for (x, &y) in into.iter_mut().zip(&*from) {
                *x = by(*x, y);
            }
        }
    }

    /// Two channels from their sum and their difference.
    fn part(&mut self, a: usize, b: usize, by: impl Fn(T, T) -> (T, T)) {
        if let Some((a, b)) = self.pair(a, b) {
            for (a, b) in a.iter_mut().zip(b) {
                (*a, *b) = by(*a, *b);
            }
        }
    }
}

impl<N: crate::number::Number> Core<N> {
    /// Pairs of channels that come as sum and difference.
    fn differences(&self) -> impl Iterator<Item = (usize, usize)> {
        let h = &self.head;
        let alone = self.more == More::Nothing;
        let front = alone && (h.front_difference && h.mode > 0 || h.mode == 3);
        let surround = alone && h.surround_difference && h.mode >= 8;
        [(front, (L, R)), (surround, (LS, RS))].into_iter().filter(|p| p.0).map(|p| p.1)
    }

    /// The centre channel behind is also in the two of the sides.
    fn centre_mixed(&self) -> bool {
        self.more == More::Centre && self.head.mixed && self.head.mode >= 8
    }

    /// The last samples of the bass channel, for the next frame.
    fn keep_bass(&mut self, used: usize) {
        self.bass.copy_within(used..used + BASS_PAST, 0);
    }
}

/// Real numbers, full scale at ±1.
pub struct Real {
    double: bool,
    bank: synth::Bank,
    bass: f64,
}

impl Real {
    /// `double`: at twice the core's rate.
    pub fn new(double: bool) -> Real {
        Real { double, bank: synth::Bank::new(if double { 64 } else { 32 }, MOST), bass: 0.0 }
    }

    pub fn reset(&mut self) {
        self.bank.reset();
        self.bass = 0.0;
    }

    /// The sound of the frame that `core` has read.
    pub fn render(&mut self, core: &mut Core<f64>, out: &mut Sound<f64>) {
        let step = if self.double { 64 } else { 32 };
        let blocks = core.head.blocks;
        out.start(&core.speakers[..core.count], core.head.bass > 0, blocks * step);
        self.bank.set(core.head.perfect);
        for ch in 0..MOST {
            if ch >= core.count {
                self.bank.reset_channel(ch);
                continue;
            }
            let bands = &core.bands[ch];
            let sound = &mut out.planes[ch][..blocks * step];
            for (at, sound) in (PAST..PAST + blocks).zip(sound.chunks_exact_mut(step)) {
                if ch < core.upper {
                    let upper = &core.upper_bands[ch];
                    let take = |b: usize| upper[b][at] + bands.get(b).map_or(0.0, |band| band[at]);
                    self.bank.turn(ch, take, sound);
                } else {
                    self.bank.turn(ch, |b| bands.get(b).map_or(0.0, |band| band[at]), sound);
                }
            }
        }
        if core.head.bass > 0 {
            let sparse = core.head.bass == 1;
            let used = blocks / if sparse { 4 } else { 2 };
            let sound = &mut out.planes[core.count][..blocks * step];
            synth::raise_bass(&core.bass, BASS_PAST, sparse, &mut sound[..blocks * 32]);
            if self.double {
                synth::double_bass(sound, &mut self.bass);
            }
            core.keep_bass(used);
        }
        if core.centre_mixed() {
            for side in [LS, RS] {
                out.mix(side, CS, |x, y| x - y * std::f64::consts::FRAC_1_SQRT_2);
            }
        }
        if core.more == More::Channels
            && let Some(inverse) = core.mix.inverse
        {
            for &(from, into, gain) in &core.mix.parts {
                let gain = f64::from(gain) / 32768.0;
                out.mix(into, core.speakers[from], |x, y| x - y * gain);
            }
            let inverse = f64::from(inverse) / 65536.0;
            for (sound, _) in out.planes.iter_mut().zip(&out.speakers).filter(|(_, s)| core.was_core(**s)) {
                sound[..blocks * step].iter_mut().for_each(|x| *x *= inverse);
            }
        }
        for (a, b) in core.differences() {
            out.part(a, b, |a, b| (a + b, a - b));
        }
    }
}

impl<N: crate::number::Number> Core<N> {
    /// Whether a loudspeaker's channel is one of the core's own.
    fn was_core(&self, speaker: usize) -> bool {
        speaker == LFE || self.speakers[..crate::header::CHANNELS[self.head.mode]].contains(&speaker)
    }
}

/// The standard's integers, full scale at 2^23.
pub struct Exact {
    double: bool,
    bank: fixed::Bank,
    bass: i32,
}

impl Exact {
    pub fn new(double: bool) -> Exact {
        Exact { double, bank: fixed::Bank::new(if double { 64 } else { 32 }, MOST), bass: 0 }
    }

    pub fn reset(&mut self) {
        self.bank.reset();
        self.bass = 0;
    }

    /// The sound of the frame that `core` has read, as Master Audio takes it.
    pub fn render(&mut self, core: &mut Core<i32>, out: &mut Sound<i32>) {
        let step = if self.double { 64 } else { 32 };
        let blocks = core.head.blocks;
        out.start(&core.speakers[..core.count], core.head.bass > 0, blocks * step);
        for ch in 0..MOST {
            if ch >= core.count {
                self.bank.reset_channel(ch);
                continue;
            }
            let bands = &core.bands[ch];
            let sound = &mut out.planes[ch][..blocks * step];
            for (at, sound) in (PAST..PAST + blocks).zip(sound.chunks_exact_mut(step)) {
                let input = std::array::from_fn(|b| bands[b][at]);
                self.bank.turn(ch, &input, core.head.perfect, sound);
            }
        }
        if core.head.bass > 0 {
            let sound = &mut out.planes[core.count][..blocks * step];
            if core.head.bass == 1 {
                // There is no arithmetic of integers for this one, so it
                // never comes with a residual.
                let bass: [f64; BASS_PAST + BLOCKS / 2] = core.bass.map(f64::from);
                let mut real = [0.0; BLOCKS * 32];
                synth::raise_bass(&bass, BASS_PAST, true, &mut real[..blocks * 32]);
                for (x, y) in sound.iter_mut().zip(&real[..blocks * 32]) {
                    *x = (y * 8388608.0).round() as i32;
                }
                core.keep_bass(blocks / 4);
            } else {
                fixed::raise_bass(&core.bass, BASS_PAST, &mut sound[..blocks * 32]);
                core.keep_bass(blocks / 2);
            }
            if self.double {
                fixed::double_bass(sound, &mut self.bass);
            }
        }
    }

    /// Makes of what the residual would have been added to the sound of the
    /// core alone.
    pub fn finish(&self, core: &Core<i32>, out: &mut Sound<i32>) {
        if core.centre_mixed() {
            for side in [LS, RS] {
                out.mix(side, CS, |x, y| x.wrapping_sub(mul(y, 5931520, 23)));
            }
        }
        if core.more == More::Channels
            && let Some(inverse) = core.mix.inverse
        {
            let frames = out.frames;
            for (sound, _) in out.planes.iter_mut().zip(&out.speakers).filter(|(_, s)| core.was_core(**s)) {
                sound[..frames].iter_mut().for_each(|x| *x = mul(*x, inverse as i32, 16));
            }
            for &(from, into, gain) in &core.mix.parts {
                let gain = mul(gain, inverse as i32, 16);
                out.mix(into, core.speakers[from], |x, y| x.wrapping_sub(mul(y, gain, 15)));
            }
        }
        for (a, b) in core.differences() {
            out.part(a, b, |a, b| (a.wrapping_add(b), a.wrapping_sub(b)));
        }
        for sound in &mut out.planes[..out.speakers.len()] {
            sound[..out.frames].iter_mut().for_each(|x| *x = clip(*x));
        }
    }
}
