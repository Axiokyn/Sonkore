//! Where each channel is heard. Whoever plays the sound goes by how many
//! channels there are, and expects the usual layout of so many, in the order
//! of a WAV. What has other speakers (2.1, or a film with one channel behind)
//! is handed out in the smallest usual layout with room for all, in silence
//! where the file has nothing.

use std::f64::consts::FRAC_1_SQRT_2;

use crate::track::Samples;

const L: u32 = 1;
const R: u32 = 1 << 1;
const C: u32 = 1 << 2;
const LFE: u32 = 1 << 3;
const BL: u32 = 1 << 4;
const BR: u32 = 1 << 5;
const BC: u32 = 1 << 8;
const SL: u32 = 1 << 9;
const SR: u32 = 1 << 10;

/// The usual layouts of two channels or more.
const USUAL: [&[u32]; 7] = [
    &[L, R],
    &[L, R, C],
    &[L, R, BL, BR],
    &[L, R, C, BL, BR],
    &[L, R, C, LFE, BL, BR],
    &[L, R, C, LFE, BC, SL, SR],
    &[L, R, C, LFE, BL, BR, SL, SR],
];

pub struct Speakers {
    /// How many channels come in and go out.
    from: usize,
    pub channels: usize,
    routes: Vec<Route>,
}

struct Route {
    from: usize,
    to: usize,
    gain: f64,
}

impl Speakers {
    /// `mask`: the speaker of each channel, in order, as in a WAV's header.
    /// None if they are the usual ones, or if it does not say all of them.
    pub fn new(mask: u32, channels: usize) -> Option<Speakers> {
        if channels < 2 || mask.count_ones() as usize != channels {
            return None;
        }
        let layout = USUAL.into_iter().find(|layout| layout.len() >= channels && Self::fits(mask, layout))?;
        let own = (0..32).map(|bit| 1 << bit).filter(|bit| mask & bit != 0);
        let mut routes = Vec::new();
        for (from, speaker) in own.enumerate() {
            let mut to = |speaker, gain| {
                routes.extend(layout.iter().position(|&s| s == speaker).map(|to| Route { from, to, gain }));
            };
            match speaker {
                BC if !layout.contains(&BC) => {
                    to(BL, FRAC_1_SQRT_2);
                    to(BR, FRAC_1_SQRT_2);
                }
                _ if layout.contains(&speaker) => to(speaker, 1.0),
                _ => to(other(speaker), 1.0),
            }
        }
        let same = layout.len() == channels && routes.iter().all(|r| r.from == r.to);
        (!same).then_some(Speakers { from: channels, channels: layout.len(), routes })
    }

    /// Whether every speaker has a place of its own; the one behind may do
    /// with the two there, if nothing else goes to them.
    fn fits(mask: u32, layout: &[u32]) -> bool {
        let all = layout.iter().fold(0, |all, s| all | s);
        let mut left = all;
        let mut rest = mask;
        for speaker in (0..32).map(|bit| 1 << bit).filter(|bit| mask & bit & all != 0) {
            left &= !speaker;
            rest &= !speaker;
        }
        for speaker in [SL, SR, BL, BR] {
            if rest & speaker != 0 {
                if left & other(speaker) == 0 {
                    return false;
                }
                left &= !other(speaker);
                rest &= !speaker;
            }
        }
        rest == 0 || rest == BC && left & (BL | BR) == BL | BR
    }

    /// The samples are still the ones of the file.
    pub fn exact(&self) -> bool {
        self.routes.iter().all(|route| route.gain == 1.0)
    }

    pub fn apply(&self, from: &Samples, to: &mut Samples) {
        match (from, to) {
            (Samples::Int(from), Samples::Int(to)) => {
                self.spread(
                    from,
                    to,
                    |s, gain| {
                        if gain == 1.0 { s } else { (f64::from(s) * gain).round_ties_even() as i32 }
                    },
                )
            }
            (Samples::Float(from), Samples::Float(to)) => self.spread(from, to, |s, gain| s * gain),
            _ => {}
        }
    }

    fn spread<T: Copy + Default>(&self, from: &[T], to: &mut Vec<T>, by: impl Fn(T, f64) -> T) {
        to.clear();
        to.resize(from.len() / self.from * self.channels, T::default());
        for (from, to) in from.chunks_exact(self.from).zip(to.chunks_exact_mut(self.channels)) {
            for route in &self.routes {
                to[route.to] = by(from[route.from], route.gain);
            }
        }
    }
}

/// The sides for the back, and the back for the sides.
fn other(speaker: u32) -> u32 {
    match speaker {
        BL => SL,
        BR => SR,
        SL => BL,
        SR => BR,
        _ => speaker,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What comes out of 1, 2, 3… in each channel; empty if nothing changes.
    fn heard(mask: u32) -> Vec<i32> {
        let channels = mask.count_ones() as usize;
        let from = Samples::Int((1..=channels as i32).map(|s| s * 1000).collect());
        let mut to = Samples::Int(Vec::new());
        let Some(speakers) = Speakers::new(mask, channels) else { return Vec::new() };
        speakers.apply(&from, &mut to);
        let Samples::Int(to) = to else { unreachable!() };
        assert_eq!(to.len(), speakers.channels);
        to
    }

    #[test]
    fn each_channel_goes_to_its_speaker() {
        // The usual ones, with the surround behind or at the sides.
        for mask in [0x4, 0x3, 0x7, 0x33, 0x603, 0x37, 0x607, 0x3f, 0x60f, 0x70f, 0x63f] {
            assert!(heard(mask).is_empty(), "{mask:#x}");
        }
        // 2.1 and 3.1.
        assert_eq!(heard(0x00b), [1000, 2000, 0, 3000, 0, 0]);
        assert_eq!(heard(0x00f), [1000, 2000, 3000, 4000, 0, 0]);
        // 4.1.
        assert_eq!(heard(0x60b), [1000, 2000, 0, 3000, 4000, 5000]);
        // The bass with the centre alone.
        assert_eq!(heard(0x00c), [0, 0, 1000, 2000, 0, 0]);
        // One channel behind goes to the two there, as loud in all.
        assert_eq!(heard(0x103), [1000, 2000, 2121, 2121]);
        assert_eq!(heard(0x107), [1000, 2000, 3000, 2828, 2828]);
        assert_eq!(heard(0x10b), [1000, 2000, 0, 3000, 2828, 2828]);
        assert_eq!(heard(0x10f), [1000, 2000, 3000, 4000, 3536, 3536]);
        // 6.1 with the pair behind instead of at the sides, in another order.
        assert_eq!(heard(0x13f), [1000, 2000, 3000, 4000, 7000, 5000, 6000]);
        // What has no usual place stays as it comes.
        assert!(heard(0xc3).is_empty());
        assert!(Speakers::new(0x3, 4).is_none());
        assert!(Speakers::new(0, 6).is_none());
    }
}
