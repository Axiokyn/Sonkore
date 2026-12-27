//! The channels that come out, which are always the ones that the first
//! packets had: what later ones bring is brought to them.

use std::f64::consts::FRAC_1_SQRT_2;

use crate::speaker::{self, C, CS, L, LFE, LS, LSS, R, RS, RSS};

const LSR: usize = 7;
const RSR: usize = 8;

pub struct Output {
    /// The loudspeaker of each channel, in the order of a WAV file.
    speakers: Vec<usize>,
    /// All the ones of the first packets. Some may have no channel.
    known: u32,
}

impl Output {
    pub fn new(speakers: &[usize]) -> Output {
        let known = speaker::set(speakers);
        Output { speakers: speaker::order(known), known }
    }

    /// The bits of a WAV's header for them.
    pub fn mask(&self) -> u32 {
        speaker::places(self.known).iter().enumerate().fold(0, |mask, (i, s)| mask | u32::from(s.is_some()) << i)
    }

    pub fn channels(&self) -> usize {
        self.speakers.len()
    }

    /// Appends frames interleaved: the sound of the loudspeakers `from`. `add`
    /// gives a sample with this much of another on top.
    pub fn write<'a, T: Copy + Default + 'a>(
        &self,
        from: &[usize],
        frames: usize,
        channel: impl Fn(usize) -> Option<&'a [T]>,
        add: impl Fn(T, T, f64) -> T,
        out: &mut Vec<T>,
    ) {
        let start = out.len();
        let count = self.speakers.len();
        out.resize(start + frames * count, T::default());
        for (&speaker, sound) in from.iter().filter_map(|s| Some((s, channel(*s)?))) {
            let (homes, gain) = self.homes(speaker, from);
            for at in homes.into_iter().flatten().filter_map(|h| self.speakers.iter().position(|&s| s == h)) {
                for (to, &x) in out[start + at..].iter_mut().step_by(count).zip(sound) {
                    *to = add(*to, x, gain);
                }
            }
        }
    }

    /// Where the sound of a loudspeaker goes, and how much of it.
    fn homes(&self, speaker: usize, from: &[usize]) -> ([Option<usize>; 2], f64) {
        let has = |s: &usize| self.speakers.contains(s);
        if has(&speaker) {
            return ([Some(speaker), None], 1.0);
        }
        // It never had a channel, or it is not worth one.
        if self.known >> speaker & 1 != 0 || speaker == LFE {
            return ([None; 2], 0.0);
        }
        let side = |own: [usize; 3], front| match own.into_iter().find(has) {
            // As it is, unless that one also comes.
            Some(s) => ([Some(s), None], if from.contains(&s) { FRAC_1_SQRT_2 } else { 1.0 }),
            None if has(&front) => ([Some(front), None], FRAC_1_SQRT_2),
            None => ([Some(C), None], 0.5),
        };
        match speaker {
            C => ([Some(L), Some(R)], if from.contains(&L) { FRAC_1_SQRT_2 } else { 1.0 }),
            L | R => ([Some(C), None], 0.5),
            LS | LSR | LSS => side([LS, LSS, LSR], L),
            RS | RSR | RSS => side([RS, RSS, RSR], R),
            CS => match [[LS, RS], [LSS, RSS], [LSR, RSR], [L, R]].into_iter().find(|pair| has(&pair[0])) {
                Some(pair) => (pair.map(Some), if pair[0] == L { 0.5 } else { FRAC_1_SQRT_2 }),
                None => ([Some(C), None], 0.5),
            },
            _ => ([None; 2], 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(first: &[usize], then: &[usize]) -> Vec<f64> {
        let sound: Vec<[f64; 1]> = (0..32).map(|s| [f64::from(1 << s)]).collect();
        let mut out = Vec::new();
        Output::new(first).write(then, 1, |s| Some(&sound[s][..]), |to, x, gain| to + x * gain, &mut out);
        out
    }

    #[test]
    fn channels_of_others() {
        const FIVE: [usize; 6] = [C, L, R, LS, RS, LFE];
        const HALF: f64 = FRAC_1_SQRT_2;
        assert_eq!(write(&FIVE, &FIVE), [2.0, 4.0, 1.0, 32.0, 8.0, 16.0]);
        assert_eq!(write(&FIVE, &[L, R]), [2.0, 4.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(write(&FIVE, &[C]), [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert_eq!(write(&[C, L, R, LSS, RSS], &[L, R, LS, RS]), [2.0, 4.0, 0.0, 8.0, 16.0]);
        assert_eq!(write(&[L, R], &[C]), [1.0, 1.0]);
        assert_eq!(write(&[C], &[L, R]), [3.0]);
        assert_eq!(write(&[L, R], &FIVE), [2.0 + HALF + 8.0 * HALF, 4.0 + HALF + 16.0 * HALF]);
        assert_eq!(write(&[L, R, CS], &[L, R, CS]), [2.0, 4.0, 64.0]);
        assert_eq!(write(&[L, R, LS, RS], &[CS]), [0.0, 0.0, 64.0 * HALF, 64.0 * HALF]);
        // One without a place of its own does not get into the others.
        assert_eq!(write(&[L, R, LFE, 16], &[L, R, LFE, 16]), [2.0, 4.0, 32.0]);
    }
}
