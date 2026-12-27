//! What holds for all the blocks of a syncframe.

use crate::bits::Bits;
use crate::header::{Intro, full};
use crate::tables::FRAME_STRATEGIES;
use crate::{COUPLING, Error, SLOTS};

/// How the offsets between signal and noise come.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Offsets {
    /// One for all the syncframe.
    Frame(i32),
    /// One for all the channels of a block.
    Block,
    #[default]
    Channel,
}

/// The transient before which the noise of its block has to be hidden.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Transient {
    /// Where it is, in samples from the start of the syncframe.
    pub at: usize,
    pub len: usize,
}

/// E-AC-3 says all this once (`audfrm`). In AC-3 it is fixed.
#[derive(Clone, Default)]
pub struct Frame {
    pub enhanced: bool,
    pub convertible: bool,
    pub mode: u8,
    pub blocks: usize,
    /// Channels of full bandwidth. They are numbered from 1.
    pub full: usize,
    /// Those and the low frequency one, which is the last.
    pub channels: usize,
    pub lfe: Option<usize>,
    pub code: usize,
    pub halved: u32,
    /// Which fields the blocks have.
    pub switches: bool,
    pub dithers: bool,
    pub allocation: bool,
    pub fast_gains: bool,
    pub deltas: bool,
    pub skips: bool,
    pub offsets: Offsets,
    /// By block: whether the coupling is said again, and whether there is.
    pub news: [bool; 6],
    pub coupled: [bool; 6],
    /// How the exponents of each block and channel come.
    pub strategies: [[u8; SLOTS]; 6],
    /// Channels under the adaptive hybrid transform.
    pub hybrid: [bool; SLOTS],
    pub transients: [Option<Transient>; SLOTS],
    /// How deep the notches are where copied bands meet.
    pub notches: [Option<u8>; SLOTS],
}

impl Frame {
    pub fn read(intro: &Intro, bits: &mut Bits) -> Result<Frame, Error> {
        let full = full(intro.header.mode);
        let channels = full + usize::from(intro.header.lfe);
        let mut frame = Frame {
            enhanced: intro.header.enhanced,
            convertible: intro.convertible,
            mode: intro.header.mode,
            blocks: intro.blocks,
            full,
            channels,
            lfe: intro.header.lfe.then_some(channels),
            code: intro.code,
            halved: intro.halved,
            switches: true,
            dithers: true,
            allocation: true,
            fast_gains: true,
            deltas: true,
            skips: true,
            ..Frame::default()
        };
        if frame.enhanced {
            frame.enhanced(intro, bits);
            if bits.over() {
                return Err(Error::Invalid("a syncframe cut short"));
            }
        }
        Ok(frame)
    }

    fn enhanced(&mut self, intro: &Intro, bits: &mut Bits) {
        let six = self.blocks == 6;
        let (each, hybrid) = if six { (bits.bit(), bits.bit()) } else { (true, false) };
        let offsets = bits.get(2);
        let transients = bits.bit();
        self.switches = bits.bit();
        self.dithers = bits.bit();
        self.allocation = bits.bit();
        self.fast_gains = bits.bit();
        self.deltas = bits.bit();
        self.skips = bits.bit();
        let notches = bits.bit();
        if self.mode > 1 {
            for block in 0..self.blocks {
                self.news[block] = block == 0 || bits.bit();
                self.coupled[block] = if self.news[block] { bits.bit() } else { self.coupled[block - 1] };
            }
        }
        let coupled = self.coupled.iter().filter(|c| **c).count();
        self.strategies(each, coupled > 0, bits);
        if self.convertible && (six || bits.bit()) {
            // The strategies the AC-3 is to have.
            bits.skip(5 * self.full as u32);
        }
        if hybrid {
            self.hybrids(coupled == 6, bits);
        }
        self.offsets = match offsets {
            0 => {
                let coarse = bits.get(6);
                Offsets::Frame(offset(coarse, bits.get(4)))
            }
            1 => Offsets::Block,
            _ => Offsets::Channel,
        };
        if transients {
            for transient in &mut self.transients[1..=self.full] {
                if bits.bit() {
                    let at = bits.get(10) as usize * 4;
                    *transient = Some(Transient { at, len: bits.get(8) as usize });
                }
            }
        }
        if notches {
            for notch in &mut self.notches[1..=self.full] {
                *notch = bits.bit().then(|| bits.get(5) as u8);
            }
        }
        if self.blocks > 1 && bits.bit() {
            // Where each block starts.
            let words = intro.header.len / 2;
            let each = 4 + words.next_power_of_two().ilog2();
            bits.seek(bits.pos() + (self.blocks - 1) * each as usize);
        }
    }

    fn strategies(&mut self, each: bool, coupled: bool, bits: &mut Bits) {
        if each {
            for block in 0..self.blocks {
                for channel in usize::from(!self.coupled[block])..=self.full {
                    self.strategies[block][channel] = bits.get(2) as u8;
                }
            }
        } else {
            for channel in usize::from(!coupled)..=self.full {
                let six = FRAME_STRATEGIES[bits.get(5) as usize];
                self.strategies.iter_mut().zip(six).for_each(|(block, s)| block[channel] = s);
            }
        }
        if let Some(lfe) = self.lfe {
            for block in &mut self.strategies[..self.blocks] {
                block[lfe] = bits.get(1) as u8;
            }
        }
    }

    /// The hybrid transform is for channels whose exponents come once.
    fn hybrids(&mut self, coupled: bool, bits: &mut Bits) {
        for channel in usize::from(!coupled)..=self.channels {
            let news = |block: usize| channel == COUPLING && self.news[block];
            let once = (1..6).all(|block| self.strategies[block][channel] == 0 && !news(block));
            self.hybrid[channel] = once && self.strategies[0][channel] != 0 && bits.bit();
        }
    }
}

/// An offset between signal and noise out of its two parts.
pub fn offset(coarse: u32, fine: u32) -> i32 {
    (((coarse as i32 - 15) << 4) + fine as i32) << 2
}
