//! Hides the noise that the quantisation spreads before a transient
//! (transient pre-noise processing, E.2.7): the sound of just before is
//! played again over it.
//!
//! The standard counts from "the first decoded sample" of the syncframe. The
//! encoders that use this mean the first of the samples that are new to the
//! syncframe, which come out one block later: only so does the transient fall
//! in the half of a block for which they switch to short transforms, and
//! only so does the result agree with Nero's decoder.

use std::f64::consts::PI;

use crate::filterbank::BLOCK;
use crate::frame::Transient;

/// Lengths of the fade into the copy and of the one out of it.
const IN: isize = 256;
const OUT: isize = 128;
/// How far back the copy may come from, at most.
const REACH: usize = 3 * BLOCK;
/// Copies that wait, at most: a transient can be 4092 samples ahead, and each
/// channel of a syncframe, that has a block or more, has one.
const WAITING: usize = (4092 / BLOCK + 2) * 6;

/// A copy to be made, in samples from the start of the syncframe. It may have
/// started in the last one.
struct Copy {
    channel: usize,
    start: isize,
    /// The transient itself, where the copy ends.
    end: isize,
    lag: usize,
}

pub struct Transients {
    /// The last samples of each channel as they were decoded.
    before: Vec<[f64; REACH]>,
    /// How many of them there are.
    known: usize,
    copies: Vec<Copy>,
    /// Those and the ones of the syncframe, for a channel.
    line: Vec<f64>,
}

impl Transients {
    pub fn new() -> Transients {
        Transients { before: Vec::new(), known: 0, copies: Vec::with_capacity(WAITING), line: Vec::new() }
    }

    pub fn reset(&mut self) {
        self.known = 0;
        self.copies.clear();
    }

    /// `sound`: the samples of all the channels, `stride` apart, of which
    /// `len` are new.
    pub fn hide(&mut self, transients: &[Option<Transient>], sound: &mut [f64], stride: usize, len: usize) {
        for (channel, transient) in transients.iter().enumerate() {
            let Some(Transient { at, len }) = *transient else { continue };
            let end = at + BLOCK;
            // From the start of the block that has the transient in its
            // second half.
            let noise = end % BLOCK + BLOCK;
            let lag = noise + IN as usize - len;
            // Too late if it should have started in the last syncframe.
            if let Some(start) = end.checked_sub(noise + IN as usize + len).filter(|start| start + self.known >= lag) {
                self.copies.push(Copy { channel, start: start.cast_signed(), end: end.cast_signed(), lag });
            }
        }
        self.before.resize(transients.len(), [0.0; REACH]);
        for (channel, (before, sound)) in self.before.iter_mut().zip(sound.chunks_mut(stride)).enumerate() {
            let sound = &mut sound[..len];
            self.line.clear();
            self.line.extend_from_slice(before);
            self.line.extend_from_slice(sound);
            for copy in self.copies.iter().filter(|copy| copy.channel == channel) {
                let source = &self.line[REACH - copy.lag..];
                for ((n, x), again) in (0..).zip(&mut *sound).zip(source) {
                    if (copy.start..copy.end).contains(&n) {
                        *x += (again - *x) * rise(n - copy.start, IN).min(rise(copy.end - 1 - n, OUT));
                    }
                }
            }
            before.copy_from_slice(&self.line[len..]);
        }
        self.known = (self.known + len).min(REACH);
        // The rest falls in the next syncframe, and some start there.
        self.copies.retain_mut(|copy| {
            copy.start -= len.cast_signed();
            copy.end -= len.cast_signed();
            copy.end > 0
        });
    }
}

/// Half a Hann window: the share of sample `i` of a fade of `len`.
fn rise(i: isize, len: isize) -> f64 {
    if i >= len { 1.0 } else { 0.5 - 0.5 * (PI * (i as f64 + 0.5) / len as f64).cos() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: usize = 6 * BLOCK;

    /// Three syncframes of a sound that says where each sample is from, with a
    /// transient told of in the second one.
    fn hidden(at: usize, len: usize) -> Vec<f64> {
        let mut transients = Transients::new();
        let mut sound: Vec<f64> = (0..3 * LEN).map(|i| i as f64).collect();
        for (i, part) in sound.chunks_exact_mut(LEN).enumerate() {
            transients.hide(&[(i == 1).then_some(Transient { at, len })], part, LEN, LEN);
        }
        sound
    }

    #[test]
    fn what_is_before_is_played_again() {
        // In the same syncframe, and in the one after it.
        for at in [900, 1500, 1532] {
            let sound = hidden(at, 32);
            let end = LEN + at + BLOCK;
            let noise = (at + BLOCK) % BLOCK + BLOCK;
            let start = end - noise - 256 - 32;
            let lag = noise + 256 - 32;
            for (i, x) in sound.iter().enumerate() {
                let i = i as f64;
                if (start as f64..end as f64).contains(&i) {
                    let full = i >= (start + 256) as f64 && i < (end - 128) as f64;
                    let far = i - x;
                    assert!(far >= 0.0 && far <= lag as f64 + 1e-9 && (!full || far == lag as f64), "{at}, {i}: {far}");
                } else {
                    assert_eq!(*x, i, "{at}");
                }
            }
        }
    }

    #[test]
    fn it_is_left_as_it_is_without_what_to_play() {
        let mut transients = Transients::new();
        let mut sound: Vec<f64> = (0..LEN).map(|i| i as f64).collect();
        // The copy would come from before the start, and the other one would
        // have to have started already.
        transients.hide(&[Some(Transient { at: 300, len: 0 })], &mut sound, LEN, LEN);
        assert!(sound.iter().enumerate().all(|(i, x)| *x == i as f64));
        transients.hide(&[Some(Transient { at: 0, len: 0 })], &mut sound, LEN, LEN);
        assert!(sound.iter().enumerate().all(|(i, x)| *x == i as f64));
        assert!(transients.copies.is_empty());
    }
}
