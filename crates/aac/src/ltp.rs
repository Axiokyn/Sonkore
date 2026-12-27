//! Long term prediction: the frame from the sound of a little before.

use crate::bits::Bits;
use crate::channel::{Channel, Setup};
use crate::filterbank::Filterbank;

/// How far back it can look, and more.
const REACH: usize = 2048;

/// What the packet says of it.
#[derive(Clone, Copy)]
pub struct Ltp {
    lag: usize,
    gain: f64,
    used: u64,
}

impl Ltp {
    pub fn read(bits: &mut Bits, bands: usize) -> Option<Ltp> {
        if !bits.bit() {
            return None;
        }
        /// Table 4.98.
        const GAINS: [f64; 8] = [0.570829, 0.696616, 0.813004, 0.911304, 0.984900, 1.067894, 1.194601, 1.369533];
        let lag = bits.get(11) as usize;
        let gain = GAINS[bits.get(3) as usize];
        let mut used = 0;
        for band in 0..bands.min(40) {
            used |= u64::from(bits.bit()) << band;
        }
        Some(Ltp { lag, gain, used })
    }
}

/// The sound a channel has given, for the next frames to look at.
pub struct Past {
    /// The last [`REACH`] samples, and the frame that the last one leaves
    /// half made.
    sound: Vec<f64>,
    guess: Vec<f64>,
    spectrum: Vec<f64>,
}

impl Past {
    pub fn new(setup: &Setup) -> Past {
        Past {
            sound: vec![0.0; REACH + setup.frame],
            guess: vec![0.0; 2 * setup.frame],
            spectrum: vec![0.0; setup.frame],
        }
    }

    pub fn reset(&mut self) {
        self.sound.fill(0.0);
    }

    /// Adds the prediction to the bands that ask for it, before the spectrum
    /// goes through TNS. `before` is the shape of the last frame's window.
    pub fn predict(&mut self, channel: &mut Channel, setup: &Setup, bank: &mut Filterbank, before: bool) {
        let windows = &channel.windows;
        let Some(ltp) = windows.ltp else { return };
        let from = &self.sound[REACH - ltp.lag..];
        let known = from.len().min(self.guess.len());
        for (y, x) in self.guess.iter_mut().zip(from) {
            *y = x * ltp.gain;
        }
        self.guess[known..].fill(0.0);
        bank.analyze(&mut self.guess, windows.sequence, before, windows.kbd, &mut self.spectrum);
        channel.tns.apply(&mut self.spectrum, windows, setup, true);
        for band in (0..windows.bands).filter(|b| ltp.used >> b & 1 != 0) {
            let range = usize::from(windows.edges[band])..usize::from(windows.edges[band + 1]);
            for (x, guess) in channel.spectrum[range.clone()].iter_mut().zip(&self.spectrum[range]) {
                *x += guess;
            }
        }
    }

    /// Takes a frame's sound, and the half made one that comes after.
    pub fn learn(&mut self, sound: &[f64], next: &[f64]) {
        let frame = next.len();
        self.sound.copy_within(frame..REACH, 0);
        self.sound[REACH - frame..REACH].copy_from_slice(sound);
        self.sound[REACH..].copy_from_slice(next);
    }
}
