//! SBR, spectral band replication (4.6.18): the stream has the low half of
//! the sound at half the rate, and a few numbers from which the high half is
//! made out of the low one.

mod bands;
mod data;
mod high;
pub mod qmf;
pub mod tables;

use crate::bits::Bits;
use crate::ps::Ps;
use bands::{Bands, Header};
use data::{Read, Voice};
use high::{AHEAD, BEFORE, Maker, Memory, PAST, Told};
use qmf::{Bank, Joiner, Slots, Splitter};

/// The high band of an element, of one channel or two.
pub struct Sbr {
    /// Rate of what it gives, when it is not made to keep that of the core.
    rate: u32,
    /// Pairs of slots in a frame.
    slots: usize,
    header: Option<(Header, Bands)>,
    /// The one to start with.
    first: Option<(Header, Bands)>,
    /// The stream has changed its header at some point.
    varied: bool,
    /// The header was read since the start, and is not one of another place.
    sure: bool,
    voices: Vec<Voice>,
    coupled: bool,
    /// This packet has what is needed.
    ready: bool,
    /// The levels of the last frame are not known: only what does not lean
    /// on them can be read.
    stale: bool,
    ps: Option<Box<Ps>>,
    ps_seen: bool,
    bank: Bank,
    maker: Maker,
    channels: Vec<Channel>,
    /// What each channel is made of in the end, with some slots more that
    /// parametric stereo looks at.
    whole: Vec<Slots>,
    out: Vec<Joiner>,
}

struct Channel {
    split: Splitter,
    /// The low band, from [`BEFORE`] slots before the frame.
    low: Slots,
    /// The high one, with the last envelope whole.
    high: Slots,
    /// What of the last frame's went past its end.
    tail: Slots,
    /// Where the last frame's started.
    start: usize,
    memory: Memory,
}

/// Without SBR all of the core is the low band.
const ALL: usize = 32;

impl Sbr {
    /// `rate` is the core's, `frame` its samples in each packet, and `down`
    /// says that the output has to keep them.
    pub fn new(rate: u32, frame: usize, channels: usize, down: bool, ps: bool) -> Sbr {
        let slots = frame / 32;
        let bank = Bank::new(down);
        let count = if ps { 2 } else { channels };
        let channel = |_| Channel {
            split: Splitter::new(frame),
            low: Slots::new(slots + BEFORE),
            high: Slots::new(slots + PAST),
            tail: Slots::new(PAST),
            start: ALL,
            memory: Memory::new(),
        };
        Sbr {
            rate: 2 * rate,
            slots: slots / 2,
            header: None,
            first: None,
            varied: false,
            sure: false,
            voices: (0..channels).map(|_| Voice::new()).collect(),
            coupled: false,
            ready: false,
            stale: true,
            ps: ps.then(|| Box::new(Ps::new(slots))),
            ps_seen: false,
            maker: Maker::new(slots),
            channels: (0..channels).map(channel).collect(),
            whole: (0..count).map(|_| Slots::new(slots + PAST)).collect(),
            out: (0..count).map(|_| Joiner::new(&bank, slots)).collect(),
            bank,
        }
    }

    /// Reads a packet only to know whether there is parametric stereo; none
    /// until it can be known.
    pub fn look(&mut self, data: Bits, end: usize) -> Option<bool> {
        self.read(data, end);
        self.ready = false;
        self.header.as_ref().map(|_| self.ps_seen)
    }

    /// Reads what a packet has for this element. What is damaged is left out:
    /// the low band alone is still sound.
    pub fn read(&mut self, mut bits: Bits, end: usize) {
        if self.ready {
            return;
        }
        self.ready = self.try_read(&mut bits, end).unwrap_or_else(|| {
            self.stale = true;
            false
        });
    }

    /// None if it is damaged, and whether the high band can be made.
    fn try_read(&mut self, bits: &mut Bits, end: usize) -> Option<bool> {
        let mut new = None;
        let told = bits.bit();
        if told {
            let header = Header::read(bits);
            new = match &self.header {
                Some((old, _)) if *old == header => None,
                _ => Some((Bands::new(&header, self.rate)?, header)),
            };
        }
        let (header, bands) = match (&new, &self.header) {
            (Some((bands, header)), _) | (None, Some((header, bands))) => (header, bands),
            (None, None) => return Some(false),
        };
        self.sure |= told;
        let (read, coupled) = data::read(bits, header, bands, self.slots, &mut self.voices);
        let Read::Whole { leans, fine } = read else { return self.doubt() };
        self.coupled = coupled;
        if bits.pos() > end || (!fine && !(leans && self.stale)) {
            return self.doubt();
        }
        if let Some((bands, header)) = new {
            if self.header.as_ref().is_none_or(|(old, _)| old.spectrum != header.spectrum) {
                self.channels.iter_mut().for_each(|c| c.memory.restart());
            }
            self.varied |= self.header.is_some();
            self.header = Some((header, bands));
        }
        self.read_more(bits, end);
        if !self.sure && end.saturating_sub(bits.pos()) >= 8 {
            return self.doubt();
        }
        self.stale &= leans;
        Some(!self.stale)
    }

    /// What was read makes no sense. If the header is from another place of
    /// the stream, that is why: better none until one comes.
    fn doubt(&mut self) -> Option<bool> {
        if !self.sure {
            self.header = None;
        }
        None
    }

    /// `extended_data`: parametric stereo.
    fn read_more(&mut self, bits: &mut Bits, end: usize) {
        if !bits.bit() {
            return;
        }
        let mut count = bits.get(4) as usize;
        if count == 15 {
            count += bits.get(8) as usize;
        }
        let end = end.min(bits.pos() + 8 * count);
        while bits.pos() + 8 <= end {
            if bits.get(2) != 2 {
                break;
            }
            self.ps_seen = true;
            match &mut self.ps {
                Some(ps) => ps.read(bits, end),
                None => break,
            }
        }
        bits.seek(end);
    }

    /// Makes the sound of a frame: from each channel's own, or from the only
    /// one two if there is parametric stereo.
    pub fn play(&mut self, core: &[Vec<f64>], sound: &mut [Vec<f64>]) {
        let slots = 2 * self.slots;
        let made = self.header.as_ref().filter(|_| self.ready);
        let start = made.map_or(ALL, |(_, bands)| bands.start());
        for (i, channel) in self.channels.iter_mut().enumerate() {
            channel.low.back(slots);
            channel.split.run(&mut self.bank, &core[i], &mut channel.low, BEFORE);
            for part in [&mut channel.low.re, &mut channel.low.im] {
                part[BEFORE..].iter_mut().for_each(|row| row[start..].fill(0.0));
            }
            for (tail, high) in [(&mut channel.tail.re, &channel.high.re), (&mut channel.tail.im, &channel.high.im)] {
                tail.copy_from_slice(&high[slots..]);
            }
            // Until here the last frame's envelopes go.
            let mut before = 0;
            if let Some((header, bands)) = made {
                channel.high.clear();
                let voice = &self.voices[i];
                before = (2 * voice.before).saturating_sub(slots);
                let pair = match &self.voices[..] {
                    [levels, balance] if self.coupled => Some((levels, balance, i == 0)),
                    _ => None,
                };
                let told = Told { header, bands, voice, pair };
                self.maker.run(&told, &mut channel.memory, &channel.low, &mut channel.high);
            } else {
                if channel.start != ALL {
                    before = (2 * self.voices[i].grid.end()).saturating_sub(slots);
                    channel.high.clear();
                }
                channel.memory.quiet();
                channel.memory.pass(slots, self.header.as_ref().map_or(0, |(_, bands)| bands.width()));
            }
            channel.memory.cold = false;
            let whole = &mut self.whole[i];
            for (whole, (low, (high, tail))) in [
                (&mut whole.re, (&channel.low.re, (&channel.high.re, &channel.tail.re))),
                (&mut whole.im, (&channel.low.im, (&channel.high.im, &channel.tail.im))),
            ] {
                for (i, row) in whole.iter_mut().enumerate() {
                    row.copy_from_slice(&low[i + AHEAD]);
                    if i < before {
                        row[channel.start..].copy_from_slice(&tail[i][channel.start..]);
                    } else if i < slots {
                        row[start..].copy_from_slice(&high[i][start..]);
                    }
                }
            }
            channel.start = start;
        }
        if let (Some(ps), [left, right]) = (&mut self.ps, &mut self.whole[..]) {
            ps.run(left, right);
        }
        for ((out, whole), sound) in self.out.iter_mut().zip(&self.whole).zip(sound) {
            out.run(&mut self.bank, whole, sound);
        }
        if !self.ready {
            self.voices.iter_mut().for_each(Voice::quiet);
            self.stale = true;
        }
        self.ready = false;
    }
}

impl Sbr {
    /// Leaves it as new, to go on from another place of the stream. The header
    /// is seldom repeated, and most streams have only one: it is the first one
    /// until another comes, unless they are known to change.
    pub fn reset(&mut self) {
        self.lost();
        self.header = if self.varied { None } else { self.first.clone() };
        self.sure = false;
        self.coupled = false;
        self.voices.iter_mut().for_each(|v| *v = Voice::new());
        self.channels.iter_mut().for_each(|c| c.memory = Memory::new());
        self.ps.iter_mut().for_each(|ps| ps.reset());
    }

    pub fn keep(&mut self) {
        self.ready = false;
        self.first = self.first.take().or_else(|| self.header.clone());
        self.ps.iter_mut().for_each(|ps| ps.keep());
    }

    /// Nothing is missing for the high band and the stereo.
    pub fn settled(&self) -> bool {
        !self.stale && self.ps.as_ref().is_none_or(|ps| ps.settled())
    }

    /// What was half made does not match what comes; what the packets said
    /// that is still good (the header) is kept.
    pub fn lost(&mut self) {
        self.ready = false;
        self.stale = true;
        self.voices.iter_mut().for_each(Voice::quiet);
        for channel in &mut self.channels {
            channel.split.clear();
            for slots in [&mut channel.low, &mut channel.high, &mut channel.tail] {
                slots.clear();
            }
            channel.start = ALL;
            channel.memory.quiet();
            channel.memory.cold = true;
            channel.memory.pass(2 * self.slots, self.header.as_ref().map_or(0, |(_, bands)| bands.width()));
        }
        self.out.iter_mut().for_each(Joiner::clear);
        self.ps.iter_mut().for_each(|ps| ps.lost());
    }
}

/// Frames that the output is behind that of the core alone.
pub fn delay(double: bool) -> usize {
    if double { 962 } else { 481 }
}
