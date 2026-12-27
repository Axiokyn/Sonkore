//! The core: up to five channels and a bass one in 32 subbands, and the
//! extensions that build on them.
//!
//! After FFmpeg's `dca_core.c` (LGPL-2.1 or later; Copyright (C) 2016 foo86).

pub mod sound;
pub mod x96;
mod xbr;
pub mod xch;

use crate::Error;
use crate::bits::Bits;
use crate::exss::Parts;
use crate::header::{CHANNELS, CoreHeader};
use crate::number::Number;
use crate::speaker;
use crate::tables::adpcm::ADPCM;
use crate::tables::quant::{ADJUST, JOINT, LEVELS, SCALE_6, SCALE_7, STEP_LOSSLESS, STEP_LOSSY};
use crate::tables::vq::SHAPES;
use crate::tables::{BOOKS, QUANT_BIAS, QUANT_CHOICE_BITS};
use xch::Mix;

/// Channels of the core and of an extension after it.
pub const MOST: usize = 7;
/// Samples of each subband in a frame, at most.
pub const BLOCKS: usize = 128;
/// Samples before the frame that the prediction looks at.
pub const PAST: usize = 4;
/// Samples before the frame that the bass channel's filter looks at.
pub const BASS_PAST: usize = 8;

/// A subband: the last samples of the frame before and those of this one.
pub type Band<N> = [N; PAST + BLOCKS];

/// Quantisers.
const KINDS: u32 = 26;

const DAMAGED: Error = Error::Invalid("damaged DTS core frame");

/// How a channel is coded, for the frame and for the subframe being read.
#[derive(Clone)]
struct Channel {
    /// Subbands with something in them.
    bands: usize,
    /// First of those that are only shapes.
    shapes: usize,
    /// The channel, plus one, that the subbands above come from.
    joint: usize,
    transient_book: usize,
    scale_book: u32,
    alloc_book: u32,
    books: [u8; 10],
    adjust: [u32; 10],
    predicted: [bool; 64],
    predictor: [u16; 64],
    alloc: [u8; 64],
    /// Before and after a transient; those of the 64 subbands, two by two.
    scales: [[u32; 2]; 32],
    joint_scales: [u32; 64],
    /// Group of samples where a transient is, by subframe; 0 if none.
    transients: [[u8; 32]; 16],
}

impl Channel {
    const NEW: Channel = Channel {
        bands: 0,
        shapes: 0,
        joint: 0,
        transient_book: 0,
        scale_book: 0,
        alloc_book: 0,
        books: [0; 10],
        adjust: [0; 10],
        predicted: [false; 64],
        predictor: [0; 64],
        alloc: [0; 64],
        scales: [[0; 2]; 32],
        joint_scales: [0; 64],
        transients: [[0; 32]; 16],
    };
}

/// What extends the core in this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum More {
    Nothing,
    /// A centre channel behind (XCH).
    Centre,
    /// One or two channels anywhere (XXCH).
    Channels,
}

pub struct Core<N> {
    pub head: CoreHeader,
    /// Channels decoded in this frame, and the loudspeaker of each.
    pub count: usize,
    pub speakers: [usize; MOST],
    pub more: More,
    pub mix: Mix,
    /// There is a residual that makes the samples finer.
    pub finer: bool,
    /// Subbands above the core's in this frame, and how many channels have
    /// them.
    pub upper: usize,
    channels: [Channel; MOST],
    /// Groups of 8 samples in each subframe.
    groups: [usize; 16],
    subframes: usize,
    pub bands: Vec<[Band<N>; 32]>,
    /// The 64 subbands of the 96 kHz extension, added to those above.
    pub upper_bands: Vec<[Band<N>; 64]>,
    pub bass: [N; BASS_PAST + BLOCKS / 2],
    /// Of the noise that fills subbands over 24 kHz.
    random: u32,
}

/// Which part of the stream is being read: they differ in small things.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Core,
    /// Its extension with a centre channel behind (XCH).
    Centre,
    /// The one with other channels (XXCH).
    Channels,
}

impl<N: Number> Core<N> {
    /// `upper`: room for the subbands over 24 kHz.
    pub fn new(upper: bool) -> Core<N> {
        Core {
            head: CoreHeader::default(),
            count: 0,
            speakers: [0; MOST],
            more: More::Nothing,
            mix: Mix::default(),
            finer: false,
            upper: 0,
            channels: [Channel::NEW; MOST],
            groups: [0; 16],
            subframes: 0,
            bands: vec![[[N::default(); PAST + BLOCKS]; 32]; MOST],
            upper_bands: vec![[[N::default(); PAST + BLOCKS]; 64]; if upper { MOST } else { 0 }],
            bass: [N::default(); BASS_PAST + BLOCKS / 2],
            random: 1,
        }
    }

    /// Forgets the frames before.
    pub fn reset(&mut self) {
        self.bands.iter_mut().flatten().for_each(|band| band.fill(N::default()));
        self.upper_bands.iter_mut().flatten().for_each(|band| band.fill(N::default()));
        self.bass.fill(N::default());
        self.random = 1;
    }

    /// Reads the core of a frame. Its extensions come after, with
    /// [`extend`](Core::extend).
    pub fn read(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut bits = Bits::new(data);
        self.head = CoreHeader::read(&mut bits).ok_or(Error::Invalid("damaged DTS core header"))?;
        self.more = More::Nothing;
        self.finer = false;
        self.upper = 0;
        if !self.head.history {
            self.bands.iter_mut().flatten().for_each(|band| band[..PAST].fill(N::default()));
            self.upper_bands.iter_mut().flatten().for_each(|band| band[..PAST].fill(N::default()));
        }
        self.subframes = bits.get(4) as usize + 1;
        self.count = bits.get(3) as usize + 1;
        if self.count != CHANNELS[self.head.mode] {
            return Err(DAMAGED);
        }
        self.speakers[..self.count].copy_from_slice(speaker::CORE[self.head.mode]);
        self.read_coding(&mut bits, Part::Core, 0)?;
        self.read_subframes(&mut bits, Part::Core, 0)
    }

    /// Reads what extends the core just read: what comes in its own frame
    /// (`data`) and what comes in the extension substream. An extension that
    /// is damaged is left out.
    pub fn extend(&mut self, data: &[u8], substream: &[u8], parts: &Parts) {
        let core = self.count;
        let inside = |part: &Option<std::ops::Range<usize>>| substream.get(part.clone()?);
        let more = if let Some(data) = inside(&parts.xxch) {
            Some((More::Channels, self.read_channels(&mut Bits::new(data))))
        } else {
            match self.head.extension {
                Some(0) => self.find_centre(data).map(|mut bits| (More::Centre, self.read_centre(&mut bits))),
                Some(6) => xch::find_channels(data, self.head.size)
                    .map(|mut bits| (More::Channels, self.read_channels(&mut bits))),
                _ => None,
            }
        };
        match more {
            Some((more, Ok(()))) => self.more = more,
            Some(_) => {
                self.count = core;
                self.speakers[..core].copy_from_slice(speaker::CORE[self.head.mode]);
            }
            None => {}
        }
        // Channels that are no more leave no past behind.
        for band in self.bands[self.count..].iter_mut().flatten() {
            band.fill(N::default());
        }
        if let Some(data) = inside(&parts.xbr) {
            self.finer = self.read_finer(&mut Bits::new(data)).is_ok();
        }
    }

    /// The part of the header that says how each channel from `base` on is
    /// coded.
    fn read_coding(&mut self, bits: &mut Bits, part: Part, base: usize) -> Result<(), Error> {
        let count = self.count;
        let channels = &mut self.channels[base..count];
        for c in &mut *channels {
            c.bands = bits.get(5) as usize + 2;
            if c.bands > 32 {
                return Err(DAMAGED);
            }
        }
        for c in &mut *channels {
            c.shapes = bits.get(5) as usize + 1;
        }
        for c in &mut *channels {
            c.joint = bits.get(3) as usize;
            if c.joint > 0 && part == Part::Channels {
                c.joint += base - 1;
            }
            if c.joint > count {
                return Err(DAMAGED);
            }
        }
        for c in &mut *channels {
            c.transient_book = bits.get(2) as usize;
        }
        for c in &mut *channels {
            c.scale_book = bits.get(3);
        }
        for c in &mut *channels {
            c.alloc_book = bits.get(3);
            if c.scale_book == 7 || c.alloc_book == 7 {
                return Err(DAMAGED);
            }
        }
        for (n, &wide) in QUANT_CHOICE_BITS.iter().enumerate() {
            for c in &mut *channels {
                c.books[n] = bits.get(wide) as u8;
            }
        }
        for (n, books) in BOOKS.quant.iter().enumerate() {
            for c in &mut *channels {
                if usize::from(c.books[n]) < books.len() {
                    c.adjust[n] = ADJUST[bits.get(2) as usize];
                }
            }
        }
        if part != Part::Channels && self.head.checksums {
            bits.skip(16);
        }
        Ok(())
    }

    fn read_subframes(&mut self, bits: &mut Bits, part: Part, base: usize) -> Result<(), Error> {
        let (mut at, mut bass) = (0, BASS_PAST);
        for subframe in 0..self.subframes {
            if part == Part::Core {
                self.groups[subframe] = bits.get(2) as usize + 1;
                // Samples of a last group that is not whole: there are none
                // in the frames that are supported.
                bits.skip(3);
            }
            self.read_side(bits, part, base, subframe)?;
            let samples = self.groups[subframe] * 8;
            if at + samples > self.head.blocks {
                return Err(DAMAGED);
            }
            self.read_samples(bits, part, base, subframe, at, &mut bass)?;
            at += samples;
        }
        let blocks = self.head.blocks;
        for ch in base..self.count {
            let c = &self.channels[ch];
            let bands = if c.joint > 0 { c.bands.max(self.channels[c.joint - 1].bands) } else { c.bands };
            for band in &mut self.bands[ch][..bands] {
                band[PAST + at..PAST + blocks].fill(N::default());
                band.copy_within(blocks..blocks + PAST, 0);
            }
            for band in &mut self.bands[ch][bands..] {
                band.fill(N::default());
            }
        }
        Ok(())
    }

    /// What a subframe says before its samples.
    fn read_side(&mut self, bits: &mut Bits, part: Part, base: usize, subframe: usize) -> Result<(), Error> {
        if bits.over() {
            return Err(DAMAGED);
        }
        let channels = &mut self.channels[..self.count];
        read_predictors(&mut channels[base..], bits, 0);
        for c in &mut channels[base..] {
            for alloc in &mut c.alloc[..c.shapes] {
                *alloc = match BOOKS.alloc.get(c.alloc_book as usize) {
                    Some(book) => book.read(bits) as u8 + 1,
                    None => bits.get(c.alloc_book - 1) as u8,
                };
                if u32::from(*alloc) > KINDS {
                    return Err(DAMAGED);
                }
            }
        }
        for c in &mut channels[base..] {
            let transients = &mut c.transients[subframe];
            transients.fill(0);
            if self.groups[subframe] > 1 {
                let book = &BOOKS.transient[c.transient_book];
                for (transient, _) in transients.iter_mut().zip(&c.alloc[..c.shapes]).filter(|(_, a)| **a > 0) {
                    *transient = book.read(bits) as u8;
                }
            }
        }
        for c in &mut channels[base..] {
            let mut index = 0;
            for band in 0..c.shapes.max(c.bands) {
                let scales = &mut c.scales[band];
                if band >= c.shapes {
                    scales[0] = read_scale(bits, c.scale_book, &mut index)?;
                } else if c.alloc[band] > 0 {
                    scales[0] = read_scale(bits, c.scale_book, &mut index)?;
                    if c.transients[subframe][band] > 0 {
                        scales[1] = read_scale(bits, c.scale_book, &mut index)?;
                    }
                } else {
                    scales[0] = 0;
                }
            }
        }
        read_joint(channels, bits, base)?;
        if part == Part::Core && self.head.dynamic_range {
            bits.skip(8);
        }
        if self.head.checksums {
            bits.skip(16);
        }
        Ok(())
    }

    /// The samples of a subframe, which go from `at` on in each subband.
    fn read_samples(
        &mut self,
        bits: &mut Bits,
        part: Part,
        base: usize,
        subframe: usize,
        at: usize,
        bass: &mut usize,
    ) -> Result<(), Error> {
        let groups = self.groups[subframe];
        let samples = groups * 8;
        let first = PAST + at;
        if bits.over() {
            return Err(DAMAGED);
        }
        for (c, bands) in self.channels[base..self.count].iter().zip(&mut self.bands[base..]) {
            for band in c.shapes..c.bands {
                let shape = &SHAPES[bits.get(10) as usize];
                for (x, &level) in bands[band][first..first + samples].iter_mut().zip(shape) {
                    *x = N::shape(level, c.scales[band][0]);
                }
            }
        }
        if part == Part::Core && self.head.bass > 0 {
            let mut levels = [0; 16];
            let levels = &mut levels[..2 * self.head.bass * groups];
            levels.iter_mut().for_each(|l| *l = bits.signed(8));
            let scale = *SCALE_7.get(bits.get(8) as usize).ok_or(DAMAGED)?;
            for (x, &level) in self.bass[*bass..].iter_mut().zip(&*levels) {
                *x = N::bass(level, scale);
            }
            *bass += levels.len();
        }
        let steps = if self.head.open { &STEP_LOSSLESS } else { &STEP_LOSSY };
        for group in 0..groups {
            let first = first + group * 8;
            for (c, bands) in self.channels[base..self.count].iter().zip(&mut self.bands[base..]) {
                if bits.over() {
                    return Err(DAMAGED);
                }
                for band in 0..c.shapes {
                    let alloc = usize::from(c.alloc[band]);
                    let out: &mut [N; 8] = (&mut bands[band][first..first + 8]).try_into().unwrap();
                    if alloc == 0 {
                        out.fill(N::default());
                        continue;
                    }
                    let mut levels = [0; 8];
                    let coded = read_levels(bits, &mut levels, alloc, &c.books)?;
                    let transient = usize::from(c.transients[subframe][band]);
                    let scale = c.scales[band][usize::from(transient > 0 && group >= transient)];
                    let step = N::step(steps[alloc], scale, coded.then(|| c.adjust[alloc - 1]));
                    for (x, level) in out.iter_mut().zip(levels) {
                        *x = N::quantised(level, step);
                    }
                }
            }
            if (group + 1 == groups || self.head.synced) && bits.get(16) != 0xffff {
                return Err(DAMAGED);
            }
        }
        predict(&self.channels[base..self.count], &mut self.bands[base..], 0, first, samples);
        share(&self.channels[..self.count], &mut self.bands, base, first, samples);
        Ok(())
    }
}

fn read_predictors(channels: &mut [Channel], bits: &mut Bits, from: usize) {
    for c in &mut *channels {
        for predicted in c.predicted[..c.bands].iter_mut().skip(from) {
            *predicted = bits.bit();
        }
    }
    for c in channels {
        for band in (from..c.bands).filter(|&b| c.predicted[b]) {
            c.predictor[band] = bits.get(12) as u16;
        }
    }
}

/// A scale factor: with codes, as the difference in steps from the last one.
fn read_scale(bits: &mut Bits, book: u32, index: &mut i32) -> Result<u32, Error> {
    match BOOKS.scale.get(book as usize) {
        Some(book) => *index += book.read(bits) as i32 - 64,
        None => *index = bits.get(book + 1) as i32,
    }
    let table: &[u32] = if book > 5 { &SCALE_7 } else { &SCALE_6 };
    usize::try_from(*index).ok().and_then(|i| table.get(i)).copied().ok_or(DAMAGED)
}

/// The scales of the subbands that channels from `base` on take from others.
fn read_joint(channels: &mut [Channel], bits: &mut Bits, base: usize) -> Result<(), Error> {
    let mut books = [0; MOST];
    for (c, book) in channels[base..].iter().zip(&mut books) {
        if c.joint > 0 {
            *book = bits.get(3);
            if *book == 7 {
                return Err(DAMAGED);
            }
        }
    }
    for (ch, book) in (base..channels.len()).zip(books) {
        if channels[ch].joint == 0 {
            continue;
        }
        let end = channels[channels[ch].joint - 1].bands;
        for band in channels[ch].bands..end {
            let index = match BOOKS.scale.get(book as usize) {
                Some(book) => book.read(bits),
                None => bits.get(book + 1) as usize + 64,
            };
            channels[ch].joint_scales[band] = *JOINT.get(index).ok_or(DAMAGED)?;
        }
    }
    Ok(())
}

/// Eight levels of a quantiser. True if they had a code of variable length,
/// for which the scale factor is corrected.
fn read_levels(bits: &mut Bits, levels: &mut [i32; 8], alloc: usize, books: &[u8; 10]) -> Result<bool, Error> {
    if let Some(books_of) = BOOKS.quant.get(alloc - 1)
        && let Some(book) = books_of.get(usize::from(books[alloc - 1]))
    {
        let bias = QUANT_BIAS[alloc - 1];
        levels.iter_mut().for_each(|l| *l = book.read(bits) as i32 - bias);
        return Ok(true);
    }
    if alloc <= 7 {
        read_blocks(bits, levels, alloc)?;
    } else {
        levels.iter_mut().for_each(|l| *l = bits.signed(alloc as u32 - 3));
    }
    Ok(false)
}

/// Eight levels, four by four in numbers with one digit for each.
fn read_blocks(bits: &mut Bits, levels: &mut [i32; 8], alloc: usize) -> Result<(), Error> {
    const WIDE: [u32; 7] = [7, 10, 12, 13, 15, 17, 19];
    let count = LEVELS[alloc];
    // Both numbers are read before either is taken apart.
    let codes = [(); 2].map(|()| bits.get(WIDE[alloc - 1]));
    for (mut code, levels) in codes.into_iter().zip(levels.chunks_exact_mut(4)) {
        for level in levels {
            *level = (code % count) as i32 - (count as i32 - 1) / 2;
            code /= count;
        }
        if code != 0 {
            return Err(DAMAGED);
        }
    }
    Ok(())
}

/// Adds to the samples what the ones before them foretell.
fn predict<N: Number, const B: usize>(
    channels: &[Channel],
    bands: &mut [[Band<N>; B]],
    from: usize,
    first: usize,
    samples: usize,
) {
    for (c, bands) in channels.iter().zip(bands) {
        for band in (from..c.bands).filter(|&b| c.predicted[b]) {
            let by = &ADPCM[usize::from(c.predictor[band])];
            let mut last = *bands[band][first - PAST..].first_chunk::<PAST>().unwrap();
            for x in &mut bands[band][first..first + samples] {
                *x = x.predicted(&last, by);
                last = [last[1], last[2], last[3], *x];
            }
        }
    }
}

/// Fills the subbands that a channel takes from another.
fn share<N: Number, const B: usize>(
    channels: &[Channel],
    bands: &mut [[Band<N>; B]],
    base: usize,
    first: usize,
    samples: usize,
) {
    for (ch, c) in channels.iter().enumerate().skip(base).filter(|(_, c)| c.joint > 0) {
        for band in c.bands..channels[c.joint - 1].bands {
            let from = bands[c.joint - 1][band];
            for (x, y) in bands[ch][band][first..first + samples].iter_mut().zip(&from[first..]) {
                *x = y.shared(c.joint_scales[band]);
            }
        }
    }
}
