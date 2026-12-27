//! CELT, the transform layer (RFC 6716, section 4.3, with the corrections of
//! RFC 8251), in f64 from the bits to the sound. Only what decides how many
//! bits are read is done in integers, as the format defines it.

mod allocation;
mod bands;
mod energy;
mod lost;
mod pulses;
mod synthesis;
mod tables;

use crate::range::Range;
use crate::{Error, Out, Planes, Result};
use allocation::Allocation;
use bands::{Bands, Shapes};
use energy::{Energies, SILENT};
use lost::Lost;
use pulses::Spread;
use synthesis::{Comb, KEPT, OVERLAP, Transforms};
pub use synthesis::{OVERLAP as FADE, WINDOW};
use tables::{EDGES, RESOLUTION, SPREAD, TAPSET};

/// Bands up to 20 kHz.
const BANDS: usize = 21;
/// Coefficients that they cover in 2.5 ms.
const TOP: usize = EDGES[BANDS] as usize;

/// What a frame covers.
#[derive(Clone, Copy)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    /// Channels in the packet, whatever the output has.
    pub channels: usize,
    /// log2 of its length in blocks of 2.5 ms.
    pub log: usize,
}

impl Span {
    fn bands(&self) -> std::ops::Range<usize> {
        self.start..self.end
    }

    fn frames(&self) -> usize {
        OVERLAP << self.log
    }
}

pub struct Celt {
    channels: usize,
    /// Energy of the last frame, which predicts the next one.
    energies: Energies,
    /// Energy of the last frames with a single block: this and the one before.
    logs: [Energies; 2],
    /// What stays when nothing else sounds.
    background: Energies,
    seed: u32,
    bands: Bands,
    transforms: Transforms,
    /// Coefficients at their real size.
    spectrum: Planes,
    /// The last sound at a full scale of 32768, before the de-emphasis, and
    /// then the tail that the next frame completes.
    sound: Planes,
    /// Filters of the last frame and the one before.
    combs: [Comb; 2],
    emphasis: [f64; 2],
    lost: Lost,
    /// Frames of 2.5 ms missing since the last packet that was right.
    missing: usize,
}

impl Celt {
    pub fn new(channels: usize) -> Celt {
        let planes = |len| [vec![0.0; len], vec![0.0; if channels == 2 { len } else { 0 }]];
        Celt {
            channels,
            energies: [[0.0; BANDS]; 2],
            logs: [[[SILENT; BANDS]; 2]; 2],
            background: [[0.0; BANDS]; 2],
            seed: 0,
            bands: Bands::new(),
            transforms: Transforms::new(),
            spectrum: [vec![0.0; OVERLAP * 8], vec![0.0; OVERLAP * 8]],
            sound: planes(KEPT + OVERLAP),
            combs: [Comb::OFF; 2],
            emphasis: [0.0; 2],
            lost: Lost::new(),
            missing: 0,
        }
    }

    pub fn reset(&mut self) {
        self.energies = [[0.0; BANDS]; 2];
        self.logs = [[[SILENT; BANDS]; 2]; 2];
        self.background = [[0.0; BANDS]; 2];
        self.seed = 0;
        self.sound.iter_mut().for_each(|sound| sound.fill(0.0));
        self.combs = [Comb::OFF; 2];
        self.emphasis = [0.0; 2];
        self.lost.reset();
        self.missing = 0;
    }

    /// Something was thrown away: what comes next was not made for this state.
    pub fn miss(&mut self) {
        self.missing = 1;
    }

    /// Writes the frame at the start of `out`. If the packet turns out to be
    /// damaged, nothing of the decoder changes.
    pub fn decode(&mut self, range: &mut Range, span: &Span, out: &mut Out) -> Result<()> {
        let (energies, seed) = (self.energies, self.seed);
        let frame = self.read(range, span);
        if range.tell() > range.len() as i32 * 8 {
            (self.energies, self.seed) = (energies, seed);
            return Err(Error::Invalid("a damaged CELT frame"));
        }
        self.scale(span, frame.silent);
        let next = self.combs[1];
        for (c, out) in out[..self.channels].iter_mut().enumerate() {
            let sound = &mut self.sound[c];
            let n = span.frames();
            sound.copy_within(n.., 0);
            let start = KEPT - n;
            self.transforms.add(&self.spectrum[c][..n], span.log, frame.blocks, &mut sound[start..]);
            synthesis::comb(sound, start, start + OVERLAP, self.combs[0], next);
            if span.log > 0 {
                synthesis::comb(sound, start + OVERLAP, KEPT, next, frame.comb);
            }
            synthesis::deemphasise(&sound[start..KEPT], out, &mut self.emphasis[c]);
        }
        self.combs = if span.log > 0 { [frame.comb; 2] } else { [next, frame.comb] };
        self.remember(span, frame.blocks > 1);
        self.seed = range.size();
        self.lost.found();
        self.missing = 0;
        Ok(())
    }

    /// Everything the packet has for this frame.
    fn read(&mut self, range: &mut Range, span: &Span) -> Frame {
        let bits = range.len() as i32 * 8;
        if span.channels == 1 {
            for band in 0..BANDS {
                self.energies[0][band] = self.energies[0][band].max(self.energies[1][band]);
            }
        }
        let silent = match range.tell() {
            tell if tell >= bits => true,
            1 => range.bit(15),
            _ => false,
        };
        if silent {
            range.use_up();
        }
        let comb = if span.start == 0 && range.tell() + 16 <= bits { read_comb(range) } else { Comb::OFF };
        let transient = span.log > 0 && range.tell() + 3 <= bits && range.bit(3);
        let blocks = if transient { 1 << span.log } else { 1 };
        let intra = range.tell() + 3 <= bits && range.bit(3);
        if !intra && self.missing > 0 {
            self.distrust(span);
        }
        energy::coarse(range, span, intra, &mut self.energies);
        let resolution = read_resolution(range, span, transient);
        let mut spread = Spread::Normal;
        if range.tell() + 4 <= bits {
            let all = [Spread::None, Spread::Light, Spread::Normal, Spread::Aggressive];
            spread = all[range.symbol(&SPREAD, 5)];
        }

        let caps = allocation::caps(span);
        let (boosts, total) = allocation::boosts(range, span, &caps);
        let trim = allocation::trim(range, total);
        let left = bits * 8 - range.tell_eighths() - 1;
        let hole_bit = transient && span.log >= 2 && left >= (span.log as i32 + 2) << 3;
        let kept = if hole_bit { 8 } else { 0 };
        let allocation = Allocation::new(range, span, &caps, &boosts, trim, left - kept);
        energy::fine(range, span, &allocation.fine, &mut self.energies);
        let shapes = Shapes {
            allocation: &allocation,
            spread,
            blocks,
            resolution,
            total: bits * 8 - kept,
            never_invert: self.channels == 1,
        };
        self.bands.decode(range, &mut self.seed, span, &shapes);
        let fill_holes = hole_bit && range.bits(1) != 0;
        energy::last(range, span, &allocation.fine, &allocation.later, &mut self.energies);
        if fill_holes {
            let before = [&self.logs[0], &self.logs[1]];
            self.bands.fill_holes(span, &allocation, &self.energies, before, self.seed);
        }
        Frame { silent, blocks, comb }
    }

    /// After a gap the energies are predicted from others than those of the
    /// encoder: these are made lower, as in recent versions of libopus, because
    /// too little is hardly heard and too much is a burst.
    fn distrust(&mut self, span: &Span) {
        let gap = (self.missing >> span.log).min(10) as f64;
        // Short frames change more from one to the next.
        let margin = [1.5, 0.5, 0.0, 0.0][span.log];
        for c in 0..2 {
            for band in span.bands() {
                let energy = &mut self.energies[c][band];
                let (last, before) = (self.logs[0][c][band], self.logs[1][c][band]);
                if *energy < last.max(before) {
                    // It was falling: it goes on.
                    let slope = (last - *energy).max((before - *energy) / 2.0);
                    *energy = (*energy - (1.0 + gap) * slope.max(0.0)).max(-20.0);
                } else {
                    *energy = energy.min(last).min(before);
                }
                *energy -= margin;
            }
        }
    }

    /// Gives the bands their energy, and the output its channels.
    fn scale(&mut self, span: &Span, silent: bool) {
        for spectrum in &mut self.spectrum {
            spectrum[..span.frames()].fill(0.0);
        }
        if silent {
            for energies in &mut self.energies[..span.channels] {
                energies.fill(SILENT);
            }
            return;
        }
        for c in 0..span.channels {
            for band in span.bands() {
                let amplitude = energy::amplitude(self.energies[c][band], band);
                let here = (EDGES[band] as usize) << span.log..(EDGES[band + 1] as usize) << span.log;
                for (to, x) in self.spectrum[c][here.clone()].iter_mut().zip(&self.bands.x[c][here]) {
                    *to = x * amplitude;
                }
            }
        }
        let [first, second] = &mut self.spectrum;
        let n = TOP << span.log;
        match (self.channels, span.channels) {
            (2, 1) => second[..n].copy_from_slice(&first[..n]),
            (1, 2) => {
                for (a, b) in first[..n].iter_mut().zip(&second[..n]) {
                    *a = 0.5 * (*a + b);
                }
            }
            _ => {}
        }
    }

    /// Keeps the energies that the next frames look at.
    fn remember(&mut self, span: &Span, transient: bool) {
        if span.channels == 1 {
            self.energies[1] = self.energies[0];
        }
        let step = (1 << span.log) as f64 * 0.001;
        if !transient {
            self.logs[1] = self.logs[0];
        }
        for c in 0..2 {
            for band in 0..BANDS {
                let energy = self.energies[c][band];
                let log = &mut self.logs[0][c][band];
                if transient {
                    *log = log.min(energy);
                } else {
                    *log = energy;
                    let background = &mut self.background[c][band];
                    *background = (*background + step).min(energy);
                }
                if !span.bands().contains(&band) {
                    self.energies[c][band] = 0.0;
                    self.logs[0][c][band] = SILENT;
                    self.logs[1][c][band] = SILENT;
                }
            }
        }
    }
}

struct Frame {
    silent: bool,
    blocks: usize,
    comb: Comb,
}

fn read_comb(range: &mut Range) -> Comb {
    if !range.bit(1) {
        return Comb::OFF;
    }
    let octave = range.uniform(6);
    let period = (16 << octave) + range.bits(4 + octave) as usize - 1;
    let gain = (range.bits(3) + 1) as f64 * 0.09375;
    let shape = if range.tell() + 2 <= range.len() as i32 * 8 { range.symbol(&TAPSET, 2) } else { 0 };
    Comb { period, gain, shape }
}

fn read_resolution(range: &mut Range, span: &Span, transient: bool) -> [i32; BANDS] {
    let mut budget = range.len() as i32 * 8;
    let mut log = if transient { 2 } else { 4 };
    let select_bit = span.log > 0 && range.tell() + log + 1 <= budget;
    budget -= select_bit as i32;
    let mut changes = [0; BANDS];
    let (mut change, mut changed) = (0, 0);
    for band in span.bands() {
        if range.tell() + log <= budget {
            change ^= range.bit(log as u32) as usize;
            changed |= change;
        }
        changes[band] = change;
        log = if transient { 4 } else { 5 };
    }
    let row = &RESOLUTION[span.log][if transient { 4 } else { 0 }..];
    let second = select_bit && row[changed] != row[2 + changed] && range.bit(1);
    changes.map(|change| row[2 * second as usize + change] as i32)
}
