//! The extension substream: what follows the core frame, or stands alone.
//! It holds assets (programmes), and each of them its coding components.
//!
//! After FFmpeg's `dca_exss.c` (LGPL-2.1 or later; Copyright (C) 2016 foo86).

use std::ops::Range;

use crate::bits::Bits;
use crate::header::{EXTENSION, EXTENSION_RATES};
use crate::speaker;
use crate::{Error, lbr, xll};

/// Where each component of the asset is, counted from the start of the
/// substream.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Parts {
    pub core: Option<Range<usize>>,
    pub xbr: Option<Range<usize>>,
    pub xxch: Option<Range<usize>>,
    pub x96: Option<Range<usize>>,
    pub lbr: Option<Range<usize>>,
    pub xll: Option<Range<usize>>,
}

/// How Master Audio's data comes when its bit rate is smoothed: a frame may
/// begin in a packet and end in another.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Sync {
    /// Packets to wait before decoding.
    pub delay: u32,
    /// Bytes before the first frame that starts here.
    pub offset: usize,
}

/// What a substream says. The fields that hold for all of the stream come
/// only now and then, so the same one reads all the packets.
#[derive(Clone, Default, Debug)]
pub struct Substream {
    /// Bytes of it all.
    pub len: usize,
    pub parts: Parts,
    pub sync: Option<Sync>,
    /// Which Master Audio stream this is: with another, what was kept of the
    /// one before is of no use.
    pub stream: u32,
    /// Bits of the samples of the asset, and its highest rate.
    pub resolution: u32,
    pub rate: u32,
    /// Each channel is a loudspeaker's.
    pub one_to_one: bool,
    /// The two channels that are not: 2 when they are a surround matrix
    /// (Lt/Rt), 3 for headphones.
    pub representation: u32,
    embedded_stereo: bool,
    embedded_six: bool,
    channels: usize,
    mixing: bool,
    /// Channels of each mix that the metadata is for.
    mixes: Vec<u32>,
    assets: usize,
    /// Length of a packet in seconds, as a fraction.
    duration: Option<(u32, u32)>,
}

impl Substream {
    /// Bytes of the header and of all of the substream.
    pub fn lengths(bits: &mut Bits) -> Option<(usize, usize)> {
        if bits.get(32) != EXTENSION {
            return None;
        }
        bits.skip(8 + 2);
        let wide = u32::from(bits.bit());
        let header = bits.get(8 + 4 * wide) as usize + 1;
        let len = bits.get(16 + 4 * wide) as usize + 1;
        (!bits.over() && header <= len).then_some((header, len))
    }

    /// Reads the header of the substream that starts `data`.
    pub fn read(&mut self, data: &[u8]) -> Result<(), Error> {
        const DAMAGED: Error = Error::Invalid("damaged DTS extension header");
        let mut bits = Bits::new(data);
        let (header, len) = Substream::lengths(&mut bits.clone()).ok_or(DAMAGED)?;
        if !bits.sound(40, header * 8) {
            return Err(Error::Invalid("DTS extension header with a wrong checksum"));
        }
        self.len = len;
        self.parts = Parts::default();
        self.sync = None;
        bits.skip(40);
        let index = bits.get(2);
        let wide = u32::from(bits.bit());
        bits.skip(8 + 4 * wide);
        // Bits of the sizes.
        let wide = 16 + 4 * wide;
        bits.skip(wide);
        let fixed = bits.bit();
        if fixed {
            self.read_fixed(&mut bits, index);
        }
        let assets = self.assets.max(1);
        let mut at = header;
        let mut asset = 0..0;
        for i in 0..assets {
            let size = bits.get(wide) as usize + 1;
            if i == 0 {
                asset = at..at + size;
            }
            at += size;
        }
        if at > len || bits.over() {
            return Err(DAMAGED);
        }
        // Only the first asset is played, as nearly all streams have no more:
        // others are for mixing into it.
        self.read_asset(&mut bits, fixed, wide, asset).filter(|_| !bits.over()).ok_or(DAMAGED)
    }

    /// What holds for all of the stream.
    fn read_fixed(&mut self, bits: &mut Bits, index: u32) {
        let clock = bits.get(2);
        let duration = (bits.get(3) + 1) * 512;
        self.duration = [32000, 44100, 48000].get(clock as usize).map(|&clock| (duration, clock));
        if bits.bit() {
            bits.skip(32);
            bits.skip(4);
        }
        let presentations = bits.get(3) as usize + 1;
        self.assets = bits.get(3) as usize + 1;
        let mut active = [0; 8];
        active[..presentations].iter_mut().for_each(|a| *a = bits.get(index + 1));
        for a in active {
            bits.pass(a.count_ones() as usize * 8);
        }
        self.mixing = bits.bit();
        self.mixes.clear();
        if self.mixing {
            bits.skip(2);
            let wide = (bits.get(2) + 1) * 4;
            let mixes = bits.get(2) + 1;
            self.mixes.extend((0..mixes).map(|_| speaker::count_pairs(bits.get(wide))));
        }
    }

    /// The descriptor of the asset, whose data is at `asset`.
    fn read_asset(&mut self, bits: &mut Bits, fixed: bool, wide: u32, asset: Range<usize>) -> Option<()> {
        let end = bits.pos();
        let end = end + (bits.get(9) as usize + 1) * 8;
        bits.skip(3);
        if fixed {
            self.read_channels(bits)?;
        }
        let dynamic_range = bits.bit();
        if dynamic_range {
            bits.skip(8);
        }
        if bits.bit() {
            // The level of the voices.
            bits.skip(5);
        }
        if dynamic_range && self.embedded_stereo {
            bits.skip(8);
        }
        if self.mixing && bits.bit() {
            self.skip_mixing(bits)?;
        }
        let mut at = asset.start;
        let mut part = |len: usize| {
            let part = at..at + len;
            at = part.end;
            (at <= asset.end).then_some(part)
        };
        let mode = bits.get(2);
        let kinds = match mode {
            0 => bits.get(12),
            1 => 0x200,
            2 => 0x100,
            _ => 0,
        };
        // The parts are in the order of their sizes here.
        if kinds & 0x10 != 0 {
            self.parts.core = Some(part(bits.get(14) as usize + 1)?);
            if bits.bit() {
                bits.skip(2);
            }
        }
        if kinds & 0x20 != 0 {
            self.parts.xbr = Some(part(bits.get(14) as usize + 1)?);
        }
        if kinds & 0x40 != 0 {
            self.parts.xxch = Some(part(bits.get(14) as usize + 1)?);
        }
        if kinds & 0x80 != 0 {
            self.parts.x96 = Some(part(bits.get(12) as usize + 1)?);
        }
        if kinds & 0x100 != 0 {
            self.parts.lbr = Some(part(bits.get(14) as usize + 1)?);
            if bits.bit() {
                bits.skip(2);
            }
        }
        if kinds & 0x200 != 0 {
            let xll = part(bits.get(wide) as usize + 1)?;
            if bits.bit() {
                bits.skip(4);
                let n = bits.get(5) + 1;
                let delay = bits.get(n);
                let offset = bits.get(wide) as usize;
                self.sync = Some(Sync { delay, offset });
            }
            self.parts.xll = Some(xll);
            self.stream = bits.get(3);
        }
        bits.reach(end).then_some(())
    }

    /// What the asset's channels are.
    fn read_channels(&mut self, bits: &mut Bits) -> Option<()> {
        if bits.bit() {
            bits.skip(4);
        }
        if bits.bit() {
            // Its language.
            bits.skip(24);
        }
        if bits.bit() {
            let text = bits.get(10) as usize + 1;
            bits.pass(text * 8);
        }
        self.resolution = bits.get(5) + 1;
        self.rate = EXTENSION_RATES[bits.get(4) as usize];
        self.channels = bits.get(8) as usize + 1;
        self.one_to_one = bits.bit();
        self.embedded_stereo = false;
        self.embedded_six = false;
        self.representation = 0;
        if !self.one_to_one {
            self.representation = bits.get(3);
            return Some(());
        }
        self.embedded_stereo = self.channels > 2 && bits.bit();
        self.embedded_six = self.channels > 6 && bits.bit();
        let mut wide = 0;
        if bits.bit() {
            wide = (bits.get(2) + 1) * 4;
            bits.skip(wide);
        }
        let layouts = bits.get(3) as usize;
        if layouts > 0 && wide == 0 {
            return None;
        }
        let mut speakers = [0; 7];
        speakers[..layouts].iter_mut().for_each(|s| *s = speaker::count_pairs(bits.get(wide)));
        for &speakers in &speakers[..layouts] {
            let channels = bits.get(5) + 1;
            for _ in 0..speakers {
                let used = bits.get(channels).count_ones();
                bits.pass(used as usize * 5);
            }
        }
        Some(())
    }

    /// Gains for mixing the asset with others.
    fn skip_mixing(&self, bits: &mut Bits) -> Option<()> {
        bits.skip(1 + 6);
        if bits.get(2) == 3 {
            bits.skip(8);
        } else {
            bits.skip(3);
        }
        let each = bits.bit();
        for &channels in &self.mixes {
            bits.pass(6 * if each { channels as usize } else { 1 });
        }
        let channels = self.channels + 6 * usize::from(self.embedded_six) + 2 * usize::from(self.embedded_stereo);
        for &outputs in &self.mixes {
            if outputs == 0 {
                return None;
            }
            for _ in 0..channels {
                let used = bits.get(outputs).count_ones();
                bits.pass(used as usize * 6);
            }
        }
        Some(())
    }

    /// Frames of sound in the substream that starts `data`, and their rate.
    pub fn duration(&mut self, data: &[u8]) -> Option<(usize, u32)> {
        self.read(data).ok()?;
        let of = |part: &Option<Range<usize>>| data.get(part.as_ref()?.start..);
        if let Some(found) = of(&self.parts.lbr).and_then(lbr::duration) {
            return Some(found);
        }
        if self.sync.is_some_and(|s| s.offset == 0)
            && let Some(frames) = of(&self.parts.xll).and_then(xll::duration)
        {
            // Over 96 kHz the count is of each of two bands.
            return Some((if self.rate > 96000 { frames * 2 } else { frames }, self.rate));
        }
        let (duration, clock) = self.duration?;
        let rate = if self.rate > 0 { self.rate } else { return None };
        Some(((u64::from(duration) * u64::from(rate) / u64::from(clock)) as usize, rate))
    }
}
