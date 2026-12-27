//! What a pair of channels shares: middle and side, intensity (one of them
//! made from the other) and the noise that bands without a spectrum get.

use crate::Error;
use crate::bits::Bits;
use crate::channel::{BANDS, Channel, INTENSITY, INTENSITY_INVERTED, NOISE, Setup, Windows};

/// Which bands of a pair are coded together. For intensity, which ones have
/// the other sign: the standard's formula says so only when it is told band by
/// band, but FFmpeg's encoder counts on it too when it is told for all at once
/// (and its decoder does it); no other encoder known writes that.
pub struct Mask {
    bands: [bool; BANDS],
}

impl Mask {
    pub const NONE: Mask = Mask { bands: [false; BANDS] };

    pub fn read(bits: &mut Bits, windows: &Windows) -> Result<Mask, Error> {
        let mut mask = Mask::NONE;
        let bands = &mut mask.bands[..windows.groups * windows.bands];
        match bits.get(2) {
            0 => {}
            1 => bands.iter_mut().for_each(|b| *b = bits.bit()),
            2 => bands.fill(true),
            _ => return Err(Error::Invalid("a stereo that does not exist")),
        }
        Ok(mask)
    }
}

/// How many packets back one is taken for a repeated one.
const BACK: usize = 8;

/// A sequence of numbers without any order to the ear. Each packet has its
/// own, that depends on what is in it: so a place in the stream sounds the
/// same whether it was played up to there or sought.
///
/// But the same noise again and again is a buzz: where a stream is made of a
/// few packets that repeat, each time it is another. Only there does the
/// noise after seeking differ, if more than [`BACK`] in a row were repeated.
#[derive(Clone, Copy)]
pub struct Noise {
    state: u32,
    /// What tells the last packets apart.
    last: [u64; BACK],
    count: usize,
    /// Packets since the last one that was new.
    repeated: u64,
}

impl Noise {
    pub const NEW: Noise = Noise { state: 0, last: [0; BACK], count: 0, repeated: 0 };

    pub fn start(&mut self, packet: &[u8]) {
        // Multiplied and folded back, so that every bit counts for all.
        let mix = |hash: u64, word: u64| {
            let hash = (hash ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            hash ^ hash >> 32
        };
        let (words, rest) = packet.as_chunks::<8>();
        let hash = words.iter().fold(packet.len() as u64, |hash, word| mix(hash, u64::from_le_bytes(*word)));
        let hash = rest.iter().fold(hash, |hash, byte| mix(hash, u64::from(*byte)));
        let known = self.last[..self.count.min(BACK)].contains(&hash);
        self.repeated = if known { self.repeated + 1 } else { 0 };
        self.last[self.count % BACK] = hash;
        self.count += 1;
        self.state = mix(mix(hash, 0), self.repeated) as u32;
    }

    fn next(&mut self) -> f64 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(self.state as i32)
    }

    /// Fills the bands of noise: each window's with the energy its gain says.
    pub fn fill(&mut self, channel: &mut Channel, setup: &Setup) {
        for (i, windows, band) in channel.windows.each().filter(|b| channel.books[b.0] == NOISE) {
            for w in windows {
                let x = &mut channel.spectrum[w * setup.short()..][band.clone()];
                x.iter_mut().for_each(|x| *x = self.next());
                let energy: f64 = x.iter().map(|x| x * x).sum();
                let scale = channel.gains[i] / energy.sqrt().max(1.0);
                x.iter_mut().for_each(|x| *x *= scale);
            }
        }
    }

    /// The same for a pair: where the mask says so, both have the same noise.
    pub fn fill_pair(&mut self, pair: &mut [Channel], mask: &Mask, setup: &Setup) {
        let [left, right] = pair else { return };
        self.fill(left, setup);
        self.fill(right, setup);
        for (i, windows, band) in right.windows.each() {
            if !mask.bands[i] || left.books[i] != NOISE || right.books[i] != NOISE {
                continue;
            }
            let ratio = right.gains[i] / left.gains[i];
            for w in windows {
                let from = w * setup.short();
                let (l, r) = (&left.spectrum[from..][band.clone()], &mut right.spectrum[from..][band.clone()]);
                r.iter_mut().zip(l).for_each(|(r, l)| *r = l * ratio);
            }
        }
    }
}

/// From middle and side to left and right.
pub fn middle_side(pair: &mut [Channel], mask: &Mask, setup: &Setup) {
    let [left, right] = pair else { return };
    for (i, windows, band) in left.windows.each() {
        if !mask.bands[i] || left.books[i] >= NOISE || right.books[i] >= NOISE {
            continue;
        }
        for w in windows {
            let from = w * setup.short();
            let (l, r) = (&mut left.spectrum[from..][band.clone()], &mut right.spectrum[from..][band.clone()]);
            for (l, r) in l.iter_mut().zip(r) {
                (*l, *r) = (*l + *r, *l - *r);
            }
        }
    }
}

/// Makes the right channel's intensity bands from the left's.
pub fn intensity(pair: &mut [Channel], mask: &Mask, setup: &Setup) {
    let [left, right] = pair else { return };
    for (i, windows, band) in right.windows.each() {
        if !matches!(right.books[i], INTENSITY | INTENSITY_INVERTED) {
            continue;
        }
        let inverted = (right.books[i] == INTENSITY_INVERTED) != mask.bands[i];
        let gain = if inverted { -right.gains[i] } else { right.gains[i] };
        for w in windows {
            let from = w * setup.short();
            let (l, r) = (&left.spectrum[from..][band.clone()], &mut right.spectrum[from..][band.clone()]);
            r.iter_mut().zip(l).for_each(|(r, l)| *r = l * gain);
        }
    }
}
