//! One substream: from its syncframes to the samples of its channels.

use crate::allocation::{Allocation, Deltas, Leaks, Model};
use crate::bits::Bits;
use crate::coupling::Coupling;
use crate::extension::Extension;
use crate::filterbank::{BLOCK, Filterbank, Tail};
use crate::frame::{Frame, Offsets, offset};
use crate::header::Intro;
use crate::mantissa::{self, Groups, Six};
use crate::noise::Noise;
use crate::places::Place;
use crate::tables::{FAST_GAIN, REMATRIX};
use crate::transient::Transients;
use crate::{COUPLING, Error, SLOTS, exponents};

/// Samples of a channel in a syncframe, at most.
pub const FRAME: usize = 6 * BLOCK;

/// How much of the allocation of a channel has to be worked out again.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stale {
    No,
    Pointers,
    Mask,
    All,
}

pub struct Stream {
    frame: Frame,
    /// The speakers of its channels, from the second slot on.
    pub places: Vec<Place>,
    /// Block by block: the channels in two short transforms, and those with
    /// noise where there are no bits.
    short: [bool; SLOTS],
    dithered: [bool; SLOTS],
    extension: Extension,
    coupling: Coupling,
    rematrixed: [bool; 4],
    starts: [usize; SLOTS],
    ends: [usize; SLOTS],
    exponents: [[u8; 256]; SLOTS],
    model: Model,
    leaks: Leaks,
    leaks_pending: bool,
    offsets: [i32; SLOTS],
    fast_gains: [i32; SLOTS],
    deltas: [Deltas; SLOTS],
    stale: [Stale; SLOTS],
    allocations: Vec<Allocation>,
    /// For the channels under the adaptive hybrid transform.
    six: Vec<Six>,
    x: Vec<[f64; BLOCK]>,
    /// Those of the last good block of a damaged syncframe.
    good: Vec<[f64; BLOCK]>,
    tails: [Tail; SLOTS],
    transients: Transients,
    /// The samples of each channel, [`FRAME`] of them each.
    sound: Vec<f64>,
    /// The bit where each block ended, of those that were read.
    pub marks: [usize; 6],
    /// Channels that are no longer there, which end in the first block.
    pub ending: Vec<(Place, [f64; BLOCK])>,
}

impl Stream {
    pub fn new() -> Stream {
        Stream {
            frame: Frame::default(),
            places: Vec::with_capacity(SLOTS),
            short: [false; SLOTS],
            dithered: [false; SLOTS],
            extension: Extension::new(),
            coupling: Coupling::new(),
            rematrixed: [false; 4],
            starts: [0; SLOTS],
            ends: [0; SLOTS],
            exponents: [[0; 256]; SLOTS],
            model: Model::default(),
            leaks: Leaks::default(),
            leaks_pending: false,
            offsets: [0; SLOTS],
            fast_gains: [0; SLOTS],
            deltas: [Deltas::default(); SLOTS],
            stale: [Stale::All; SLOTS],
            allocations: vec![Allocation::NEW; SLOTS],
            six: Vec::new(),
            x: vec![[0.0; BLOCK]; SLOTS],
            good: Vec::new(),
            tails: [[0.0; BLOCK / 2]; SLOTS],
            transients: Transients::new(),
            sound: vec![0.0; (SLOTS - 1) * FRAME],
            marks: [0; 6],
            ending: Vec::with_capacity(SLOTS),
        }
    }

    /// The samples of a channel, counted from 0.
    pub fn sound(&self, channel: usize) -> &[f64] {
        &self.sound[channel * FRAME..][..FRAME]
    }

    /// Forgets the sound before: the next block starts from silence.
    pub fn reset(&mut self) {
        self.tails.iter_mut().for_each(|tail| tail.fill(0.0));
        self.x.iter_mut().for_each(|x| x.fill(0.0));
        self.places.clear();
        self.ending.clear();
        self.transients.reset();
    }

    /// Decodes a syncframe whose start is read already. `whole`: the byte up
    /// to which it is known to be good. Blocks past it are the last good one,
    /// fainter each time.
    pub fn decode(
        &mut self,
        intro: &Intro,
        mut bits: Bits,
        whole: usize,
        places: &[Place],
        bank: &mut Filterbank,
        noise: &mut Noise,
    ) -> Result<(), Error> {
        let frame = Frame::read(intro, &mut bits)?;
        self.arrange(places, bank);
        self.start_frame(frame);
        self.marks.fill(0);
        let damaged = whole < intro.header.len;
        let mut lost = false;
        for block in 0..self.frame.blocks {
            if !lost {
                if damaged {
                    self.good.clone_from(&self.x);
                }
                let short = self.short;
                let mut result = self.block(block, &mut bits, noise);
                if bits.over() {
                    result = Err(Error::Invalid("a syncframe cut short"));
                }
                self.marks[block] = if result.is_ok() { bits.pos() } else { 0 };
                lost = damaged && (result.is_err() || bits.pos() > whole * 8);
                if !lost {
                    result?;
                } else if block == 0 {
                    return Err(Error::Invalid("a damaged syncframe"));
                } else {
                    std::mem::swap(&mut self.x, &mut self.good);
                    self.short = short;
                }
            }
            if lost {
                self.x[1..].iter_mut().flatten().for_each(|x| *x *= std::f64::consts::FRAC_1_SQRT_2);
            }
            self.play(block, bank);
        }
        Ok(())
    }

    /// Hides the noise before the transients of the syncframe just decoded.
    pub fn hide(&mut self) {
        if self.frame.enhanced {
            let full = 1..=self.frame.full;
            self.transients.hide(&self.frame.transients[full], &mut self.sound, FRAME, self.frame.blocks * BLOCK);
        }
    }

    /// Puts what is left of the last block with the channel that goes on from
    /// it, when the channels change.
    fn arrange(&mut self, places: &[Place], bank: &Filterbank) {
        self.ending.clear();
        if self.places == places {
            return;
        }
        let before = self.tails;
        let mut left = [true; SLOTS];
        self.tails.iter_mut().for_each(|tail| tail.fill(0.0));
        for (tail, place) in self.tails[1..].iter_mut().zip(places) {
            if let Some(i) = self.places.iter().position(|p| p == place) {
                *tail = before[i + 1];
                left[i] = false;
            }
        }
        for (i, place) in self.places.iter().enumerate().filter(|(i, _)| left[*i]) {
            let mut end = [0.0; BLOCK];
            bank.finish(&before[i + 1], &mut end);
            self.ending.push((*place, end));
        }
        self.places.clear();
        self.places.extend_from_slice(places);
        self.transients.reset();
    }

    fn start_frame(&mut self, frame: Frame) {
        self.frame = frame;
        self.extension.start_frame();
        self.coupling.start_frame();
        self.leaks_pending = true;
        self.rematrixed.fill(false);
        self.short.fill(false);
        self.dithered.fill(false);
        self.dithered[1..=self.frame.full].fill(true);
        self.deltas.iter_mut().for_each(Deltas::clear);
        self.fast_gains.fill(i32::from(FAST_GAIN[4]));
        self.model = Model::usual(self.frame.halved, self.frame.code);
        if let Some(lfe) = self.frame.lfe {
            self.ends[lfe] = 7;
        }
        if let Offsets::Frame(offset) = self.frame.offsets {
            self.offsets.fill(offset);
        }
        if self.six.is_empty() && self.frame.hybrid.contains(&true) {
            self.six.resize(SLOTS, [[0.0; 256]; 6]);
        }
    }

    /// The first channel to look at: the coupling one if there is.
    fn first(&self) -> usize {
        if self.coupling.on { COUPLING } else { COUPLING + 1 }
    }

    fn refresh(&mut self, channels: std::ops::RangeInclusive<usize>, stale: Stale) {
        self.stale[channels].iter_mut().for_each(|s| *s = (*s).max(stale));
    }

    /// Reads a block and leaves the coefficients of all its channels ready.
    fn block(&mut self, block: usize, bits: &mut Bits, noise: &mut Noise) -> Result<(), Error> {
        self.stale.fill(if block == 0 { Stale::All } else { Stale::No });
        if self.frame.switches {
            self.short[1..=self.frame.full].iter_mut().for_each(|short| *short = bits.bit());
        }
        if self.frame.dithers {
            self.dithered[1..=self.frame.full].iter_mut().for_each(|dithered| *dithered = bits.bit());
        }
        // Compression, which is not applied.
        for _ in 0..if self.frame.mode == 0 { 2 } else { 1 } {
            if bits.bit() {
                bits.skip(8);
            }
        }
        if self.frame.enhanced && (block == 0 || bits.bit()) {
            self.extension.read(&self.frame, bits)?;
        }
        if self.extension.on {
            self.extension.levels(&self.frame, bits);
        }
        self.read_coupling(block, bits)?;
        self.read_rematrix(block, bits);
        self.read_exponents(block, bits)?;
        self.read_model(block, bits)?;
        self.allocate(block)?;
        if self.frame.skips && bits.bit() {
            let bytes = bits.get(9) as usize;
            bits.seek(bits.pos() + bytes * 8);
        }
        self.read_mantissas(block, bits, noise)?;
        self.rematrix();
        if self.extension.on {
            for channel in 1..=self.frame.full {
                if self.extension.channels[channel] {
                    self.extension.apply(channel, self.frame.notches[channel], noise, &mut self.x[channel]);
                }
            }
        }
        Ok(())
    }

    fn read_coupling(&mut self, block: usize, bits: &mut Bits) -> Result<(), Error> {
        let (news, on) = if self.frame.enhanced {
            (self.frame.news[block], self.frame.coupled[block])
        } else {
            let news = bits.bit();
            if block == 0 && !news {
                return Err(Error::Invalid("a first block without coupling"));
            }
            (news, news && bits.bit())
        };
        if news {
            self.stale.fill(Stale::All);
            if on {
                (self.starts[COUPLING], self.ends[COUPLING]) =
                    self.coupling.read(&self.frame, self.extension.place(), bits)?;
            } else {
                self.coupling.stop();
                self.leaks_pending = self.frame.enhanced;
            }
        }
        if self.coupling.on { self.coupling.levels(&self.frame, bits) } else { Ok(()) }
    }

    /// Bands of a stereo pair in which there are the sum and the difference.
    fn read_rematrix(&mut self, block: usize, bits: &mut Bits) {
        if self.frame.mode != 2 || !(self.frame.enhanced && block == 0 || bits.bit()) {
            return;
        }
        let bands = if self.coupling.on && self.coupling.enhanced {
            match self.coupling.begins {
                bands @ ..3 => bands as usize,
                ..5 => 3,
                _ => 4,
            }
        } else if self.coupling.on {
            match self.coupling.begins {
                0 => 2,
                ..3 => 3,
                _ => 4,
            }
        } else if self.extension.on && self.extension.begins < 2 {
            3
        } else {
            4
        };
        self.rematrixed.fill(false);
        self.rematrixed[..bands].iter_mut().for_each(|on| *on = bits.bit());
    }

    fn read_exponents(&mut self, block: usize, bits: &mut Bits) -> Result<(), Error> {
        let (first, full, channels) = (self.first(), self.frame.full, self.frame.channels);
        if !self.frame.enhanced {
            for channel in first..=channels {
                let len = if Some(channel) == self.frame.lfe { 1 } else { 2 };
                self.frame.strategies[block][channel] = bits.get(len) as u8;
            }
        }
        let strategies = self.frame.strategies[block];
        if block == 0 && strategies[first..=channels].contains(&0) {
            return Err(Error::Invalid("a first block without exponents"));
        }
        for channel in 1..=full {
            if strategies[channel] == 0 {
                continue;
            }
            self.ends[channel] = if self.coupling.channels[channel] {
                self.starts[COUPLING]
            } else if self.extension.channels[channel] {
                self.extension.place().map_or(0, |(bin, _)| bin)
            } else {
                match bits.get(6) as usize {
                    code @ ..61 => 73 + 3 * code,
                    _ => return Err(Error::Invalid("an impossible bandwidth")),
                }
            };
        }
        for channel in first..=channels {
            let strategy = strategies[channel];
            if strategy == 0 {
                continue;
            }
            self.stale[channel] = Stale::All;
            let (start, end) = (self.starts[channel], self.ends[channel]);
            let each = 3 << (strategy - 1);
            let exponents = &mut self.exponents[channel];
            let first = bits.get(4) as u8;
            if channel == COUPLING {
                exponents::read(bits, first * 2, (end - start) / each, strategy, &mut exponents[start..])?;
                continue;
            }
            exponents[0] = first;
            let groups = if Some(channel) == self.frame.lfe { 2 } else { (end + each - 4) / each };
            exponents::read(bits, first, groups, strategy, &mut exponents[1..])?;
            if channel <= full {
                // How much headroom there is.
                bits.skip(2);
            }
        }
        Ok(())
    }

    /// All that goes into the allocation besides the exponents.
    fn read_model(&mut self, block: usize, bits: &mut Bits) -> Result<(), Error> {
        let (first, full, channels) = (self.first(), self.frame.full, self.frame.channels);
        if self.frame.allocation {
            if bits.bit() {
                self.model = Model::read(bits, self.frame.halved, self.frame.code);
                self.refresh(first..=channels, Stale::Mask);
            } else if block == 0 {
                return Err(Error::Invalid("a first block without its allocation"));
            }
        }
        let enhanced = self.frame.enhanced;
        if !matches!(self.frame.offsets, Offsets::Frame(_)) {
            if enhanced && block == 0 || bits.bit() {
                let coarse = bits.get(6);
                let mut fine = 0;
                for channel in first..=channels {
                    if channel == first || self.frame.offsets == Offsets::Channel {
                        fine = bits.get(4);
                    }
                    self.offsets[channel] = offset(coarse, fine);
                    if !enhanced {
                        self.fast_gains[channel] = i32::from(FAST_GAIN[bits.get(3) as usize]);
                    }
                }
                if self.frame.offsets == Offsets::Block {
                    // Also for a coupling channel that comes later.
                    self.offsets.fill(offset(coarse, fine));
                }
                self.refresh(first..=channels, if enhanced { Stale::Pointers } else { Stale::Mask });
            } else if block == 0 {
                return Err(Error::Invalid("a first block without its allocation"));
            }
        }
        if enhanced {
            if self.frame.fast_gains && bits.bit() {
                for channel in first..=channels {
                    self.fast_gains[channel] = i32::from(FAST_GAIN[bits.get(3) as usize]);
                }
                self.refresh(first..=channels, Stale::Mask);
            }
            if self.frame.convertible && bits.bit() {
                bits.skip(10);
            }
        }
        if self.coupling.on {
            if enhanced && self.leaks_pending || bits.bit() {
                let start = |code: u32| (code << 8) as i32 + 768;
                self.leaks = Leaks { fast: start(bits.get(3)), slow: start(bits.get(3)) };
                self.refresh(COUPLING..=COUPLING, Stale::Mask);
            } else if self.leaks_pending {
                return Err(Error::Invalid("coupling without its allocation"));
            }
            self.leaks_pending = false;
        }
        if self.frame.deltas && bits.bit() {
            let mut news = [false; SLOTS];
            for channel in first..=full {
                match bits.get(2) {
                    0 => self.deltas[channel].on = true,
                    1 => news[channel] = true,
                    2 => self.deltas[channel].on = false,
                    _ => return Err(Error::Invalid("an impossible allocation")),
                }
            }
            for (deltas, _) in self.deltas.iter_mut().zip(news).filter(|(_, new)| *new) {
                deltas.read(bits);
            }
            self.refresh(first..=full, Stale::Mask);
        }
        Ok(())
    }

    fn allocate(&mut self, block: usize) -> Result<(), Error> {
        for channel in self.first()..=self.frame.channels {
            if block > 0 && self.frame.hybrid[channel] {
                // All its mantissas are read, with the pointers of then.
                continue;
            }
            let stale = self.stale[channel];
            let allocation = &mut self.allocations[channel];
            let span = (self.starts[channel], self.ends[channel]);
            if stale == Stale::All {
                allocation.powers(&self.exponents[channel], span.0, span.1);
            }
            if stale >= Stale::Mask {
                let lfe = Some(channel) == self.frame.lfe;
                let gain = self.fast_gains[channel];
                allocation.mask(&self.model, span, gain, lfe, &self.leaks, &self.deltas[channel])?;
            }
            if stale >= Stale::Pointers {
                allocation.point(&self.model, span, self.offsets[channel], self.frame.hybrid[channel]);
            }
        }
        Ok(())
    }

    fn read_mantissas(&mut self, block: usize, bits: &mut Bits, noise: &mut Noise) -> Result<(), Error> {
        let mut groups = Groups::default();
        let mut coupled = false;
        for channel in 1..=self.frame.channels {
            self.read_channel(channel, block, bits, &mut groups, noise)?;
            let end = self.ends[channel];
            self.x[channel][end..].fill(0.0);
            if !self.coupling.channels[channel] {
                continue;
            }
            // The coupling channel comes after the first of those in it.
            if !std::mem::replace(&mut coupled, true) {
                self.read_channel(COUPLING, block, bits, &mut groups, noise)?;
            }
            let [shared, others @ ..] = &mut self.x[..] else { return Ok(()) };
            let x = &mut others[channel - 1];
            for (band, level) in self.coupling.bands(channel) {
                x[band.clone()].iter_mut().zip(&shared[band.clone()]).for_each(|(x, shared)| *x = shared * level);
                if self.dithered[channel] {
                    // Each channel has its own noise.
                    let pointers = &self.allocations[COUPLING].pointers[band.clone()];
                    let exponents = &self.exponents[COUPLING][band.clone()];
                    let level = level * mantissa::noise_level(self.frame.hybrid[COUPLING]);
                    mantissa::fill(noise, pointers, exponents, |i, noise| x[band.start + i] = noise * level);
                }
            }
        }
        Ok(())
    }

    fn read_channel(
        &mut self,
        channel: usize,
        block: usize,
        bits: &mut Bits,
        groups: &mut Groups,
        noise: &mut Noise,
    ) -> Result<(), Error> {
        let (start, end) = (self.starts[channel], self.ends[channel]);
        let pointers = &self.allocations[channel].pointers;
        let exponents = &self.exponents[channel];
        let x = &mut self.x[channel];
        if !self.frame.hybrid[channel] {
            let noise = self.dithered[channel].then_some(noise);
            let span = start..end;
            return mantissa::read(
                bits,
                groups,
                &pointers[span.clone()],
                &exponents[span.clone()],
                noise,
                &mut x[span],
            );
        }
        let six = &mut self.six[channel];
        if block == 0 {
            mantissa::hybrid(bits, pointers, exponents, (start, end), six)?;
        }
        x[start..end].copy_from_slice(&six[block][start..end]);
        if self.dithered[channel] {
            let level = mantissa::noise_level(true);
            mantissa::fill(noise, &pointers[start..end], &exponents[start..end], |i, noise| {
                x[start + i] = noise * level;
            });
        }
        Ok(())
    }

    fn rematrix(&mut self) {
        if self.frame.mode != 2 {
            return;
        }
        let end = self.ends[1].min(self.ends[2]);
        let [_, left, right, ..] = &mut self.x[..] else { return };
        for (edges, _) in REMATRIX.windows(2).zip(self.rematrixed).filter(|(_, on)| *on) {
            let span = usize::from(edges[0]).min(end)..usize::from(edges[1]).min(end);
            for (a, b) in left[span.clone()].iter_mut().zip(&mut right[span]) {
                (*a, *b) = (*a + *b, *a - *b);
            }
        }
    }

    fn play(&mut self, block: usize, bank: &mut Filterbank) {
        for channel in 1..=self.frame.channels {
            let out = &mut self.sound[(channel - 1) * FRAME + block * BLOCK..][..BLOCK];
            bank.play(&self.x[channel], self.short[channel], &mut self.tails[channel], out);
        }
    }
}
