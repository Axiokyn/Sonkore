//! DTS-HD Master Audio (XLL): the samples to the last bit, whole or as what
//! has to be added to the core.
//!
//! After FFmpeg's `dca_xll.c` (LGPL-2.1 or later; Copyright (C) 2016 foo86).

mod header;
mod restore;
mod segment;

use crate::Error;
use crate::bits::Bits;
use crate::core::sound::Sound;
use crate::exss::Sync;
use header::{Frame, Set};
use restore::Work;
use segment::Samples;

const SYNC: u32 = 0x41a29547;

/// Most that is kept of the frames that come before their time.
const KEPT: usize = 240 << 10;

const DAMAGED: Error = Error::Invalid("damaged DTS-HD Master Audio frame");

/// What came of a packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Found {
    /// A frame, of which this many segments are sound.
    Frame { sound: usize },
    /// Nothing yet: the frames start later.
    Wait,
}

/// The kind of samples of a stream, for who asks before decoding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    pub bits: u32,
    pub rate: u32,
    /// The rate of the lowest band, which the core's sound has to have.
    pub base_rate: u32,
    pub frames: usize,
}

#[derive(Default)]
pub struct Xll {
    frame: Frame,
    /// The channel sets, as the last sound frame said they are.
    sets: Vec<Set>,
    /// Where the headers of a new frame are read.
    spare: Vec<Set>,
    /// Bytes of each segment of each set, in the order of the stream.
    sizes: Vec<usize>,
    samples: Samples,
    work: Work,
    /// Frames that did not fit the packets they belong to, when the bit rate
    /// is smoothed over several.
    kept: Vec<u8>,
    /// Packets to wait before using them.
    delay: u32,
    stream: u32,
}

impl Xll {
    pub fn reset(&mut self) {
        self.kept.clear();
        self.delay = 0;
    }

    /// What the frames read so far are; `None` before the first one.
    pub fn shape(&self) -> Option<Shape> {
        let first = self.sets.first()?;
        let double = first.bands.len() - 1;
        Some(Shape {
            bits: first.width(),
            rate: first.rate << double,
            base_rate: first.rate,
            frames: self.frame.samples() << double,
        })
    }

    /// The loudspeakers of the last frame read.
    pub fn layout(&self) -> Vec<usize> {
        self.sets.iter().flat_map(|s| s.speakers.iter().copied()).collect()
    }

    /// Reads the frame of a packet. `data` is what the packet brings, which
    /// may be part of a frame, or of several.
    pub fn read(&mut self, data: &[u8], sync: Option<Sync>, stream: u32, one_to_one: bool) -> Result<Found, Error> {
        if self.stream != stream {
            self.reset();
            self.stream = stream;
        }
        if self.kept.is_empty() {
            return self.read_whole(data, sync, one_to_one);
        }
        let mut kept = std::mem::take(&mut self.kept);
        let found = self.read_kept(&mut kept, data, one_to_one);
        if found.is_err() {
            kept.clear();
            self.delay = 0;
        }
        self.kept = kept;
        found
    }

    fn read_whole(&mut self, mut data: &[u8], sync: Option<Sync>, one_to_one: bool) -> Result<Found, Error> {
        if !data.starts_with(&SYNC.to_be_bytes()) {
            // The end of a frame whose beginning was not seen.
            let Some(sync) = sync else { return Ok(Found::Wait) };
            data = data.get(sync.offset..).filter(|d| !d.is_empty()).ok_or(DAMAGED)?;
            if sync.delay > 0 {
                self.keep(data)?;
                self.delay = sync.delay;
                return Ok(Found::Wait);
            }
        }
        let found = self.read_frame(data, one_to_one)?;
        self.keep(&data[self.frame.len..])?;
        Ok(found)
    }

    fn read_kept(&mut self, kept: &mut Vec<u8>, data: &[u8], one_to_one: bool) -> Result<Found, Error> {
        if kept.len() + data.len() > KEPT {
            return Err(DAMAGED);
        }
        kept.extend_from_slice(data);
        self.delay = self.delay.saturating_sub(1);
        if self.delay > 0 {
            return Ok(Found::Wait);
        }
        let found = self.read_frame(kept, one_to_one)?;
        // The next one comes right after it. If not, some packet between them
        // was lost, and this is made of pieces of two.
        let next = kept[self.frame.len..].first_chunk();
        if next.is_some_and(|next| ![SYNC, 0].contains(&u32::from_be_bytes(*next))) {
            return Err(DAMAGED);
        }
        kept.drain(..self.frame.len);
        Ok(found)
    }

    fn keep(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.len() > KEPT {
            return Err(DAMAGED);
        }
        if !data.is_empty() && self.kept.capacity() < KEPT {
            self.kept.reserve_exact(KEPT);
        }
        self.kept.extend_from_slice(data);
        Ok(())
    }

    /// Reads the frame that starts `data`.
    fn read_frame(&mut self, data: &[u8], one_to_one: bool) -> Result<Found, Error> {
        let mut bits = Bits::new(data);
        let frame = Frame::read(&mut bits)?;
        if frame.len > data.len() {
            return Err(DAMAGED);
        }
        let data = &data[..frame.len];
        header::read_sets(&mut bits, &frame, one_to_one, &mut self.spare)?;
        let at = header::read_sizes(&mut bits, &frame, &self.spare, &mut self.sizes)?;
        self.frame = frame;
        std::mem::swap(&mut self.sets, &mut self.spare);
        let sound = self.samples.read(&data[at..], &self.frame, &self.sets, &self.sizes);
        Ok(Found::Frame { sound })
    }

    /// Works out the sound of the frame just read. `core`: what the core gives
    /// for the residuals to be added to, and its rate. `settled`: the core has
    /// its past; with several sets, what comes out without it is the core's
    /// own sound, as in the standard's decoder. Gives how many samples of the
    /// lowest band are right: the rest has to come from the core.
    pub fn restore(&mut self, sound: usize, core: Option<(&Sound<i32>, u32)>, settled: bool) -> usize {
        let wants = self.sets.iter().any(Set::needs_core);
        let sound = if wants && !settled && self.sets.len() > 1 { 0 } else { sound };
        match self.work.restore(&self.frame, &self.sets, &mut self.samples, sound, core) {
            Ok(()) => sound * self.frame.segment,
            Err(_) => 0,
        }
    }

    /// Makes the sound of the frame that was restored up to the sample `from`.
    /// The rest is the core's sound, or silence without one.
    pub fn finish(&mut self, from: usize, core: Option<&Sound<i32>>) {
        // Without a frame of its own, or with one that is for another, it is
        // as long as the core's.
        let count = core.filter(|_| from == 0).map_or(self.frame.samples(), |core| core.frames);
        let core = core.filter(|core| core.frames == count);
        self.samples.start(&self.sets, count);
        if from < count {
            restore::use_core(&self.sets, &mut self.samples, core, from);
        }
        self.work.finish(&self.sets, &mut self.samples, count);
    }

    /// The sound of the frame, by loudspeaker.
    pub fn channel(&self, speaker: usize) -> Option<&[i32]> {
        self.work.channel(speaker)
    }

    /// The loudspeakers of the sound.
    pub fn speakers(&self) -> &[usize] {
        &self.work.speakers
    }

    pub fn frames(&self) -> usize {
        self.work.frames
    }
}

/// Samples of the lowest band in the frame that starts `data`.
pub fn duration(data: &[u8]) -> Option<usize> {
    let mut bits = Bits::new(data);
    if bits.get(32) != SYNC || bits.get(4) != 0 {
        return None;
    }
    bits.skip(8);
    let n = bits.get(5) + 1;
    bits.skip(n);
    bits.skip(4);
    let log = bits.get(4) + bits.get(4);
    (!bits.over() && log <= 16).then_some(1 << log)
}
