//! Vorbis I, in double precision.
//!
//! A [`Decoder`] is given the stream's first and third packets (the
//! identification and the setup) and then the ones with sound, one by one.

mod bits;
mod book;
mod decibels;
mod floor0;
mod floor1;
mod lap;
mod residue;
mod setup;

use bits::{Bits, length};
use lap::Transform;
use setup::{Floor, Setup};

/// No sound is this loud (24 dB over full scale), only broken files.
pub const LOUDEST: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported(&'static str),
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Unsupported(what) => write!(f, "Vorbis with {what} isn't supported"),
            Error::Invalid(what) => write!(f, "broken Vorbis: {what}"),
        }
    }
}

impl std::error::Error for Error {}

fn invalid<T>(what: &'static str) -> Result<T, Error> {
    Err(Error::Invalid(what))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub rate: u32,
    pub channels: usize,
    /// The sizes of the short and long blocks. A packet completes a quarter of
    /// its block and a quarter of the one before.
    pub blocks: [usize; 2],
}

pub struct Decoder {
    info: Info,
    setup: Setup,
    transforms: [Transform; 2],
    /// The size of the last block, if there was one, and the half of its
    /// transform that is lapped with the next, for each channel.
    last: Option<usize>,
    past: Vec<Vec<f64>>,
    /// What each packet needs, kept to not allocate it again.
    curves: Vec<(floor0::Curve, floor1::Curve)>,
    /// Whether each channel has an envelope, and whether it has a residue.
    sounding: Vec<bool>,
    used: Vec<bool>,
    spectra: Vec<Vec<f64>>,
    flat: Vec<Vec<f64>>,
    lapped: Vec<f64>,
    residue: residue::Work,
}

impl Decoder {
    pub fn new(identification: &[u8], setup: &[u8]) -> Result<Decoder, Error> {
        let info = setup::identification(identification)?;
        let setup = setup::setup(setup, &info)?;
        let (channels, most) = (info.channels, info.blocks[1] / 2);
        let silence = |n| vec![vec![0.0; n]; channels];
        Ok(Decoder {
            transforms: info.blocks.map(Transform::new),
            last: None,
            past: silence(most / 2),
            curves: (0..channels).map(|_| Default::default()).collect(),
            sounding: vec![false; channels],
            used: vec![false; channels],
            spectra: silence(most),
            flat: silence(most),
            lapped: vec![0.0; most],
            residue: Default::default(),
            info,
            setup,
        })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Length of the packet's block (one of [`Info::blocks`]), from its first
    /// byte or two; None if it isn't one with sound.
    pub fn block(&self, packet: &[u8]) -> Option<usize> {
        let mode = self.mode(&mut Bits::new(packet)).ok()?;
        Some(self.info.blocks[usize::from(self.setup.modes[mode].long)])
    }

    fn mode(&self, bits: &mut Bits) -> Result<usize, Error> {
        if bits.get(1) != Some(0) {
            return invalid("not a packet with sound");
        }
        match bits.get(length(self.setup.modes.len() - 1)) {
            Some(mode) if (mode as usize) < self.setup.modes.len() => Ok(mode as usize),
            _ => invalid("a mode that isn't there"),
        }
    }

    /// Appends the frames that the packet completes, with the channels in WAV
    /// order, and says how many: none for the first one after `new` or
    /// `reset`. If it fails nothing is appended, and what it would have been
    /// is still a quarter of this block and a quarter of the one before.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        let mut bits = Bits::new(packet);
        let mode = self.mode(&mut bits)?;
        let long = self.setup.modes[mode].long;
        let n = self.info.blocks[usize::from(long)] / 2;
        let decoded = self.spectra(&mut bits, mode, n).and_then(|()| {
            let transform = &mut self.transforms[usize::from(long)];
            for (spectrum, flat) in self.spectra.iter().zip(&mut self.flat) {
                transform.run(&spectrum[..n], &mut flat[..n]);
                // It is also false for what isn't a number.
                if !flat[..n].iter().fold(true, |sane, x| sane & (x.abs() <= LOUDEST)) {
                    return invalid("a sound louder than any");
                }
            }
            Ok(())
        });
        let last = self.last.replace(n);
        if decoded.is_err() {
            self.past.iter_mut().for_each(|past| past[..n / 2].fill(0.0));
            return decoded.map(|()| 0);
        }
        let frames = last.map_or(0, |last| (last + n) / 2);
        let (channels, start) = (self.info.channels, out.len());
        out.resize(start + frames * channels, 0.0);
        for (channel, (past, flat)) in self.past.iter_mut().zip(&self.flat).enumerate() {
            if let Some(last) = last {
                let slope = &self.transforms[usize::from(last.min(n) > self.info.blocks[0] / 2)];
                let lapped = &mut self.lapped[..frames];
                lap::lap(&past[..last / 2], &flat[n / 2..n], slope, lapped);
                let out = out[start + place(channel, channels)..].iter_mut().step_by(channels);
                out.zip(lapped).for_each(|(out, x)| *out = *x);
            }
            past[..n / 2].copy_from_slice(&flat[..n / 2]);
        }
        Ok(frames)
    }

    /// Reads the packet, up to the frequencies of each channel.
    fn spectra(&mut self, bits: &mut Bits, mode: usize, n: usize) -> Result<(), Error> {
        let Decoder { setup, curves, sounding, used, spectra, .. } = self;
        let mode = &setup.modes[mode];
        let mapping = &setup.mappings[mode.mapping];
        // The kind of the blocks at each side, that are already known.
        if mode.long && bits.get(2).is_none() {
            return invalid("a packet cut short");
        }
        spectra.iter_mut().for_each(|spectrum| spectrum[..n].fill(0.0));
        let floor = |channel: usize| &setup.floors[mapping.uses[mapping.parts[channel]][0]];
        for (channel, (zero, one)) in curves.iter_mut().enumerate() {
            let read = match floor(channel) {
                Floor::Zero(floor) => floor.read(bits, &setup.books, zero),
                Floor::One(floor) => floor.read(bits, &setup.books, one).map(Ok),
            };
            // A packet may end anywhere, but if it is here it is all silence.
            let Some(sounds) = read else { return Ok(()) };
            sounding[channel] = sounds?;
        }
        used.copy_from_slice(sounding);
        for &[magnitude, angle] in &mapping.coupling {
            let either = used[magnitude] || used[angle];
            used[magnitude] = either;
            used[angle] = either;
        }
        for (list, uses) in mapping.lists.iter().zip(&mapping.uses) {
            setup.residues[uses[1]].read(bits, &setup.books, (list, used), (spectra, n), &mut self.residue);
        }
        for pair in mapping.coupling.iter().rev() {
            if let Ok([magnitude, angle]) = spectra.get_disjoint_mut(*pair) {
                uncouple(&mut magnitude[..n], &mut angle[..n]);
            }
        }
        for (channel, spectrum) in spectra.iter_mut().enumerate() {
            let spectrum = &mut spectrum[..n];
            match floor(channel) {
                _ if !sounding[channel] => spectrum.fill(0.0),
                Floor::Zero(floor) => floor.apply(&curves[channel].0, mode.long, spectrum),
                Floor::One(floor) => floor.apply(&curves[channel].1, spectrum),
            }
        }
        Ok(())
    }

    /// Before a packet that doesn't follow the last one.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Two channels are said as the one farther from 0, and the other's distance
/// to it with a sign that tells which is which.
fn uncouple(magnitude: &mut [f64], angle: &mut [f64]) {
    for (magnitude, angle) in magnitude.iter_mut().zip(angle) {
        let (m, a) = (*magnitude, *angle);
        let other = if (m > 0.0) == (a > 0.0) { m - a } else { m + a };
        (*magnitude, *angle) = if a > 0.0 { (m, other) } else { (other, m) };
    }
}

/// Where in a WAV file goes a channel. Vorbis has the centre second, and the
/// sub-bass last.
fn place(channel: usize, channels: usize) -> usize {
    let places: &[usize] = match channels {
        3 => &[0, 2, 1],
        5 => &[0, 2, 1, 3, 4],
        6 => &[0, 2, 1, 4, 5, 3],
        7 => &[0, 2, 1, 5, 6, 4, 3],
        8 => &[0, 2, 1, 6, 7, 4, 5, 3],
        _ => return channel,
    };
    places[channel]
}
