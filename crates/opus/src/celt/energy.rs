//! Energy of each band: a coarse step predicted from the last frame and from
//! the band below, then finer bits where there are any (section 4.3.2).

use super::tables::{BAND_PREDICTION, ENERGY_ODDS, FRAME_PREDICTION, MEAN_ENERGY, SMALL_ENERGY};
use super::{BANDS, Span};
use crate::range::Range;

/// log2 of the amplitude of each band over its mean, for two channels.
pub type Energies = [[f64; BANDS]; 2];

/// Nothing heard: what a band without sound has.
pub const SILENT: f64 = -28.0;

pub fn coarse(range: &mut Range, span: &Span, intra: bool, energies: &mut Energies) {
    let odds = &ENERGY_ODDS[span.log][intra as usize];
    let (from_frame, from_band) =
        if intra { (0.0, 4915.0 / 32768.0) } else { (FRAME_PREDICTION[span.log], BAND_PREDICTION[span.log]) };
    let budget = range.len() as i32 * 8;
    let mut below = [0.0; 2];
    for band in span.bands() {
        for c in 0..span.channels {
            let step = match budget - range.tell() {
                15.. => {
                    let at = 2 * band.min(20);
                    range.laplace((odds[at] as u32) << 7, (odds[at + 1] as u32) << 6)
                }
                2.. => {
                    let s = range.symbol(&SMALL_ENERGY, 2) as i32;
                    (s >> 1) ^ -(s & 1)
                }
                1 => -(range.bit(1) as i32),
                _ => -1,
            } as f64;
            let energy = &mut energies[c][band];
            *energy = from_frame * energy.max(-9.0) + below[c] + step;
            below[c] += step - from_band * step;
        }
    }
}

pub fn fine(range: &mut Range, span: &Span, bits: &[i32; BANDS], energies: &mut Energies) {
    for band in span.bands() {
        if bits[band] <= 0 {
            continue;
        }
        for energy in &mut energies[..span.channels] {
            let step = range.bits(bits[band] as u32) as f64 + 0.5;
            energy[band] += step / (1 << bits[band]) as f64 - 0.5;
        }
    }
}

/// Gives the bits that nobody used to the energy, one per band and channel.
pub fn last(range: &mut Range, span: &Span, bits: &[i32; BANDS], later: &[bool; BANDS], energies: &mut Energies) {
    let mut left = range.len() as i32 * 8 - range.tell();
    let channels = span.channels as i32;
    for turn in [false, true] {
        for band in span.bands() {
            if left < channels {
                return;
            }
            if bits[band] >= super::allocation::MOST_FINE || later[band] != turn {
                continue;
            }
            for energy in &mut energies[..span.channels] {
                energy[band] += (range.bits(1) as f64 - 0.5) / (2 << bits[band]) as f64;
                left -= 1;
            }
        }
    }
}

/// Amplitude of a band, at a full scale of 32768. RFC 8251 limits it: no real
/// sound gets there.
pub fn amplitude(energy: f64, band: usize) -> f64 {
    (energy + MEAN_ENERGY[band]).min(32.0).exp2()
}
