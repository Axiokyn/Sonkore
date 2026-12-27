//! An element of the stream: one channel, or two that go together, from its
//! bits to its sound.

use crate::bits::Bits;
use crate::channel::{Channel, Setup, Windows};
use crate::config::{Kind, Profile};
use crate::coupling::{Coupling, Point};
use crate::filterbank::{Filterbank, Slope};
use crate::ltp::{Ltp, Past};
use crate::predict::Predictors;
use crate::sbr::Sbr;
use crate::stereo::{self, Mask, Noise};
use crate::{Error, Info};

/// What a channel remembers from one packet to the next.
struct Memory {
    /// The second half of the last frame, to be added to the next.
    overlap: Vec<f64>,
    /// How the last window fell.
    slope: Slope,
    /// Main profile.
    predictors: Option<Predictors>,
    /// LTP.
    past: Option<Past>,
}

pub struct Element {
    pub kind: Kind,
    pub tag: u8,
    /// It is in this packet.
    pub present: bool,
    channels: Vec<Channel>,
    memory: Vec<Memory>,
    coupling: Option<Coupling>,
    sbr: Option<Box<Sbr>>,
    /// The frame's sound, before SBR if there is.
    core: Vec<Vec<f64>>,
    /// And what comes out; with parametric stereo, two from one.
    pub sound: Vec<Vec<f64>>,
}

impl Element {
    pub fn new(kind: Kind, tag: u8, setup: &Setup, info: &Info) -> Element {
        let count = kind.channels();
        let ps = info.ps && kind == Kind::Single;
        let core = if info.sbr { info.rate / (info.frame / setup.frame) as u32 } else { info.rate };
        Element {
            kind,
            tag,
            present: false,
            channels: (0..count).map(|_| Channel::new(setup)).collect(),
            memory: (0..count)
                .map(|_| Memory {
                    overlap: vec![0.0; setup.frame],
                    slope: Slope::default(),
                    predictors: (setup.profile == Profile::Main).then(|| Predictors::new(setup)),
                    past: (setup.profile == Profile::Ltp).then(|| Past::new(setup)),
                })
                .collect(),
            coupling: (kind == Kind::Coupling).then(Coupling::new),
            sbr: info.sbr.then(|| Box::new(Sbr::new(core, setup.frame, count, info.frame == setup.frame, ps))),
            core: vec![vec![0.0; if info.sbr { setup.frame } else { 0 }]; count],
            sound: vec![vec![0.0; info.frame]; if ps { 2 } else { count }],
        }
    }

    pub fn lost(&mut self) {
        for memory in &mut self.memory {
            memory.overlap.fill(0.0);
            memory.slope.short = false;
            memory.predictors.iter_mut().for_each(Predictors::reset);
            memory.past.iter_mut().for_each(Past::reset);
        }
        if let Some(sbr) = &mut self.sbr {
            sbr.lost();
        }
    }

    /// Leaves it as new, but for what [`keep`](Element::keep) kept.
    pub fn reset(&mut self) {
        self.lost();
        self.present = false;
        self.memory.iter_mut().for_each(|m| m.slope.kbd = false);
        self.sbr.iter_mut().for_each(|sbr| sbr.reset());
    }

    /// The first header of SBR that it had is to be the one after a reset.
    pub fn keep(&mut self) {
        self.sbr.iter_mut().for_each(|sbr| sbr.keep());
    }

    pub fn settled(&self) -> bool {
        self.sbr.as_ref().is_none_or(|sbr| sbr.settled())
    }

    pub fn point(&self) -> Option<Point> {
        self.coupling.as_ref().map(|c| c.point)
    }

    /// Reads it up to its spectrum, still without what other elements add.
    pub fn read(&mut self, bits: &mut Bits, setup: &Setup, noise: &mut Noise) -> Result<(), Error> {
        if let Some(coupling) = &mut self.coupling {
            coupling.read(bits, setup, &mut self.channels[0])?;
        } else if self.kind == Kind::Pair {
            return self.read_pair(bits, setup, noise);
        } else {
            self.channels[0].read(bits, setup, None)?;
        }
        noise.fill(&mut self.channels[0], setup);
        self.predict();
        Ok(())
    }

    fn read_pair(&mut self, bits: &mut Bits, setup: &Setup, noise: &mut Noise) -> Result<(), Error> {
        let mut mask = Mask::NONE;
        if bits.bit() {
            let windows = Windows::read(bits, setup)?;
            let mut other = windows.clone();
            if windows.predicted && setup.profile == Profile::Ltp {
                other.ltp = Ltp::read(bits, windows.bands);
            }
            mask = Mask::read(bits, &windows)?;
            self.channels[0].read(bits, setup, Some(windows))?;
            self.channels[1].read(bits, setup, Some(other))?;
        } else {
            self.channels[0].read(bits, setup, None)?;
            self.channels[1].read(bits, setup, None)?;
        }
        noise.fill_pair(&mut self.channels, &mask, setup);
        stereo::middle_side(&mut self.channels, &mask, setup);
        self.predict();
        stereo::intensity(&mut self.channels, &mask, setup);
        Ok(())
    }

    fn predict(&mut self) {
        for (channel, memory) in self.channels.iter_mut().zip(&mut self.memory) {
            if let Some(predictors) = &mut memory.predictors {
                predictors.run(channel);
            }
        }
    }

    /// SBR for this element.
    pub fn read_sbr(&mut self, data: Bits, end: usize) {
        if let Some(sbr) = &mut self.sbr {
            sbr.read(data, end);
        }
    }

    /// Finishes the spectrum: what other elements add, the long term
    /// prediction and the noise shaping.
    pub fn shape(&mut self, setup: &Setup, bank: &mut Filterbank, couplings: &[Element]) {
        for (i, channel) in self.channels.iter_mut().enumerate() {
            if !self.present {
                channel.silence(setup);
                continue;
            }
            let memory = &mut self.memory[i];
            let to = (self.kind, self.tag, i);
            couple(couplings, Point::BeforeTns, to, &mut channel.spectrum, setup);
            if let Some(past) = &mut memory.past {
                past.predict(channel, setup, bank, memory.slope.kbd);
            }
            channel.tns.apply(&mut channel.spectrum, &channel.windows, setup, false);
            couple(couplings, Point::AfterTns, to, &mut channel.spectrum, setup);
        }
    }

    /// From the spectrum to the sound.
    pub fn play(&mut self, bank: &mut Filterbank, couplings: &[Element]) {
        for (i, (channel, memory)) in self.channels.iter().zip(&mut self.memory).enumerate() {
            let windows = &channel.windows;
            let sound = if self.sbr.is_some() { &mut self.core[i] } else { &mut self.sound[i] };
            let slope = &mut memory.slope;
            bank.synthesize(&channel.spectrum, windows.sequence, slope, windows.kbd, &mut memory.overlap, sound);
            if let Some(past) = &mut memory.past {
                past.learn(sound, &memory.overlap);
            }
        }
        if let Some(sbr) = &mut self.sbr {
            sbr.play(&self.core, &mut self.sound);
        }
        for (i, sound) in self.sound.iter_mut().enumerate().take(self.channels.len()) {
            for element in couplings.iter().filter(|e| e.present) {
                if let Some(coupling) = element.coupling.as_ref().filter(|c| c.point == Point::Sound) {
                    coupling.add_sound(&element.sound[0], (self.kind, self.tag, i), sound);
                }
            }
        }
    }
}

fn couple(couplings: &[Element], point: Point, to: (Kind, u8, usize), spectrum: &mut [f64], setup: &Setup) {
    for element in couplings.iter().filter(|e| e.present) {
        if let Some(coupling) = element.coupling.as_ref().filter(|c| c.point == point) {
            coupling.add_spectrum(&element.channels[0], to, spectrum, setup);
        }
    }
}
