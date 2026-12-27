//! Coupling channels: sound that is common to several channels, coded once
//! and added to each with gains of its own (`coupling_channel_element`).

use crate::Error;
use crate::bits::Bits;
use crate::channel::{BANDS, Channel, Setup};
use crate::config::Kind;
use crate::tables::TABLES;

/// When it is added.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Point {
    BeforeTns,
    AfterTns,
    /// To the finished sound, with one gain for all.
    Sound,
}

/// A channel it goes to.
struct Target {
    kind: Kind,
    tag: u8,
    channel: usize,
    /// Its gain for each band; in the sound, the first one.
    gains: [f64; BANDS],
}

pub struct Coupling {
    pub point: Point,
    targets: Vec<Target>,
}

/// Up to eight elements of two channels.
const TARGETS: usize = 16;

impl Coupling {
    pub fn new() -> Coupling {
        Coupling { point: Point::BeforeTns, targets: Vec::with_capacity(TARGETS) }
    }

    /// Reads the element: whom it goes to, its channel and the gains.
    pub fn read(&mut self, bits: &mut Bits, setup: &Setup, channel: &mut Channel) -> Result<(), Error> {
        self.targets.clear();
        let independent = bits.bit();
        // Gains come in lists; the two channels of a pair may share one.
        let mut shared = [false; TARGETS];
        for _ in 0..=bits.get(3) {
            let kind = if bits.bit() { Kind::Pair } else { Kind::Single };
            let tag = bits.get(4) as u8;
            let to = |channel| Target { kind, tag, channel, gains: [0.0; BANDS] };
            if kind == Kind::Single {
                self.targets.push(to(0));
                continue;
            }
            let (left, right) = (bits.bit(), bits.bit());
            if left || !right {
                self.targets.push(to(0));
            }
            if right || !left {
                shared[self.targets.len()] = !left && !right;
                self.targets.push(to(1));
            }
        }
        self.point = match (independent, bits.bit()) {
            (true, _) => Point::Sound,
            (false, false) => Point::BeforeTns,
            (false, true) => Point::AfterTns,
        };
        let signed = bits.bit();
        let step = [0.125, 0.25, 0.5, 1.0][bits.get(2) as usize];
        channel.read(bits, setup, None)?;

        let tables = &*TABLES;
        let next = |bits: &mut Bits| tables.scale.read(bits) as i32 - 60;
        let size = |gain: i32| f64::exp2(-f64::from(gain) * step);
        let bands = channel.windows.groups * channel.windows.bands;
        for i in 0..self.targets.len() {
            if shared[i] {
                self.targets[i].gains = self.targets[i - 1].gains;
                continue;
            }
            let gains = &mut self.targets[i].gains;
            // The first list is all ones, and is not sent.
            let one = i == 0 || self.point == Point::Sound || bits.bit();
            if one {
                gains.fill(if i == 0 { 1.0 } else { size(next(bits)) });
                continue;
            }
            let mut gain = 0;
            for band in (0..bands).filter(|&b| channel.books[b] != 0) {
                gain += next(bits);
                gains[band] = match signed {
                    true if gain & 1 != 0 => -size(gain >> 1),
                    true => size(gain >> 1),
                    false => size(gain),
                };
            }
        }
        if bits.over() {
            return Err(Error::Invalid("a packet cut short"));
        }
        // Past this, a gain is damage: 2^±64 is 385 dB.
        let sane = |g: &f64| g.abs() < 2f64.powi(64);
        if !self.targets.iter().all(|t| t.gains.iter().all(sane)) {
            return Err(Error::Invalid("a gain out of range"));
        }
        Ok(())
    }

    /// What it adds to a channel, if anything.
    fn gains(&self, kind: Kind, tag: u8, channel: usize) -> impl Iterator<Item = &[f64; BANDS]> {
        self.targets.iter().filter(move |t| t.kind == kind && t.tag == tag && t.channel == channel).map(|t| &t.gains)
    }

    /// Adds its spectrum (`source`) to a channel's.
    pub fn add_spectrum(&self, source: &Channel, to: (Kind, u8, usize), spectrum: &mut [f64], setup: &Setup) {
        for gains in self.gains(to.0, to.1, to.2) {
            for (i, windows, band) in source.windows.each().filter(|b| source.books[b.0] != 0) {
                for w in windows {
                    let from = w * setup.short();
                    let add = &source.spectrum[from..][band.clone()];
                    spectrum[from..][band.clone()].iter_mut().zip(add).for_each(|(y, x)| *y += x * gains[i]);
                }
            }
        }
    }

    /// Adds its sound to a channel's.
    pub fn add_sound(&self, source: &[f64], to: (Kind, u8, usize), sound: &mut [f64]) {
        for gains in self.gains(to.0, to.1, to.2) {
            sound.iter_mut().zip(source).for_each(|(y, x)| *y += x * gains[0]);
        }
    }
}
