//! Meridian Lossless Packing (DVD-Audio) and Dolby TrueHD (Blu-ray), one
//! access unit at a time, as Matroska and MP4 carry them.
//!
//! A unit of 1/1200 s holds up to four substreams: the first is a mix of two
//! channels, and each one after it has what is missing for more of them. All
//! up to the last are decoded, but the fourth, which has no channels but
//! objects. A sample is a Huffman code and two filters, and the channels are
//! undone from each other by matrices, exactly. Units that start with a sync
//! say everything; the rest need them. As FFmpeg's `mlpdec.c` does it
//! (`THIRD-PARTY.md`).

use crate::bits::HighBits;
use crate::{Result, invalid, unsupported};

/// Channels of a substream, with the two of noise that some matrices use.
const CHANNELS: usize = 8;
/// Samples of the longest unit: 192 kHz.
const LONGEST: usize = 160;
const SUBSTREAMS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub rate: u32,
    pub channels: usize,
    pub bits: u32,
    /// Samples in a unit (the last one may have fewer).
    pub unit: usize,
    pub truehd: bool,
    substreams: usize,
    /// How the substreams share the channels.
    shared: u8,
    /// Which channels there are, as WAV numbers them.
    mask: u64,
    /// MLP's number for them.
    arrangement: u8,
    /// Bytes of the sync.
    size: usize,
}

/// The unit cannot be decoded; it is as long as the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad;

/// The speakers that TrueHD names together, one bit each, as WAV numbers
/// them; and in the order that it counts them.
const PLACES: [&[u8]; 13] =
    [&[0, 1], &[2], &[3], &[9, 10], &[12, 14], &[6, 7], &[4, 5], &[8], &[11], &[33, 34], &[31, 32], &[13], &[35]];
/// The same for MLP's arrangements.
const ARRANGEMENTS: [u16; 21] = {
    let (stereo, surround, back, centre, low) = (0x3, 0x100, 0x30, 0x4, 0x8);
    let front = stereo | centre;
    let quad = stereo | back;
    [
        centre,
        stereo,
        stereo | surround,
        quad,
        stereo | low,
        stereo | surround | low,
        quad | low,
        front,
        front | surround,
        front | back,
        front | low,
        front | surround | low,
        front | back | low,
        front | surround,
        front | back,
        front | low,
        front | surround | low,
        front | back | low,
        quad | low,
        front | back,
        front | back | low,
    ]
};

fn rate(code: u64) -> u32 {
    if code == 15 { 0 } else { (if code & 8 != 0 { 44_100 } else { 48_000 }) << (code & 7) }
}

impl Config {
    /// The speaker of each channel, as in a WAV's header; 0 if it has some
    /// that a WAV does not.
    pub fn speakers(&self) -> u32 {
        u32::try_from(self.mask).unwrap_or(0)
    }

    /// From a unit that starts with a sync: None if it does not.
    pub fn parse(unit: &[u8]) -> Option<Result<Config>> {
        let sync = unit.get(4..)?;
        let truehd = match sync.first_chunk()? {
            [0xF8, 0x72, 0x6F, 0xBA] => true,
            [0xF8, 0x72, 0x6F, 0xBB] => false,
            _ => return None,
        };
        let extension = if truehd && sync.get(25)? & 1 != 0 { 2 + 2 * usize::from(sync.get(26)? >> 4) } else { 0 };
        let size = 28 + extension;
        let sync = sync.get(..size)?;
        let sum = |at: usize| u16::from_be_bytes([sync[at], sync[at + 1]]);
        if crc::<u16, 0x2D>(0, &sync[..size - 4]) ^ sum(size - 4) != sum(size - 2) {
            return Some(invalid("a damaged TrueHD sync"));
        }
        Some(Config::read(sync, truehd))
    }

    fn read(sync: &[u8], truehd: bool) -> Result<Config> {
        let mut b = HighBits::new(&sync[4..]);
        let (mut bits, mut arrangement) = (24, 0);
        let (rate, code, mask);
        if truehd {
            code = b.get(4);
            rate = self::rate(code);
            b.get(4 + 4);
            let six = b.get(5);
            b.get(2);
            let eight = b.get(13);
            let places = if eight != 0 { eight } else { six };
            mask = (0..13).filter(|i| places >> i & 1 != 0).flat_map(|i| PLACES[i]).fold(0, |all, &p| all | 1u64 << p);
        } else {
            let depth = |code| [16, 20, 24].get(code as usize).copied().unwrap_or(0);
            bits = depth(b.get(4));
            let second = depth(b.get(4));
            code = b.get(4);
            rate = self::rate(code);
            let other = self::rate(b.get(4));
            b.get(11);
            arrangement = b.get(5) as u8;
            mask = ARRANGEMENTS.get(usize::from(arrangement)).map_or(0, |&m| m.into());
            if other != 0 && other != rate || second > bits {
                return unsupported("MLP with channels of two kinds");
            }
        }
        let mut b = HighBits::new(&sync[16..]);
        let substreams = b.get(4) as usize;
        let shared = sync[17];
        let channels = mask.count_ones() as usize;
        let unit = 40 << (code & 7);
        if rate == 0 || bits == 0 || unit > LONGEST || substreams == 0 || channels == 0 {
            return invalid("TrueHD that does not say its format");
        }
        if channels > CHANNELS || substreams > if truehd { 4 } else { 2 } {
            return unsupported(format!("TrueHD of {channels} channels in {substreams} parts"));
        }
        Ok(Config { rate, channels, bits, unit, truehd, substreams, shared, mask, arrangement, size: sync.len() })
    }

    /// The last substream to decode.
    fn last(&self) -> usize {
        self.substreams.min(SUBSTREAMS) - 1
    }

    /// Which channel of the file's a channel that comes out of the matrices
    /// is.
    fn place(&self, code: usize) -> Option<usize> {
        if !self.truehd {
            // (The arrangements with the back channels before the rest.)
            return Some(match (self.arrangement, code) {
                (18 | 19, 2 | 3) | (20, 2 | 3) => code + if self.arrangement == 20 { 2 } else { 1 },
                (18 | 19, 4) => 2,
                (20, 4 | 5) => code - 2,
                _ => code,
            });
        }
        let present = |p: &&u8| self.mask >> **p & 1 != 0;
        let place = PLACES.into_iter().flatten().filter(present).nth(code)?;
        Some((self.mask & ((1 << place) - 1)).count_ones() as usize)
    }
}

#[derive(Clone, Copy, Default)]
struct Filter {
    order: usize,
    weights: [i32; 8],
    /// What went through it, the last one first.
    past: [i32; 8],
}

#[derive(Clone, Copy, Default)]
struct Channel {
    /// Of the samples, and of what they were corrected by.
    filters: [Filter; 2],
    shift: u32,
    offset: i32,
    book: usize,
    /// Bits of a residual that are not in its Huffman code.
    low: u32,
}

#[derive(Clone, Copy, Default)]
struct Matrix {
    out: usize,
    /// Its lowest bits are written apart.
    lsbs: bool,
    weights: [i32; CHANNELS],
    noise: u32,
}

#[derive(Clone, Default)]
struct Substream {
    /// A restart was seen: what follows can be decoded.
    ready: bool,
    /// TrueHD's own kind of noise.
    quiet: bool,
    first: usize,
    last: usize,
    top: usize,
    /// The channel of the file that each one is.
    places: [usize; CHANNELS],
    noise_shift: u32,
    seed: u32,
    sizes: bool,
    /// Which parameters a block may change.
    may: u8,
    matrices: Vec<Matrix>,
    steps: [u32; CHANNELS],
    shifts: [u32; CHANNELS],
    block: usize,
    /// Samples decoded of this unit.
    done: usize,
    channels: [Channel; CHANNELS],
    /// All that came out since the restart, which the next one checks.
    check: Option<u32>,
}

pub struct Decoder {
    config: Config,
    /// A sync was seen, and nothing was lost since.
    synced: bool,
    substreams: [Substream; SUBSTREAMS],
    samples: Box<[[i32; CHANNELS]; LONGEST]>,
    lsbs: Box<[[bool; CHANNELS]; LONGEST]>,
    checks: [u32; 2],
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        Decoder {
            config,
            synced: false,
            substreams: Default::default(),
            samples: Box::new([[0; CHANNELS]; LONGEST]),
            lsbs: Box::new([[false; CHANNELS]; LONGEST]),
            checks: [0; 2],
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Whether what comes next can be decoded: it went by a sync.
    pub fn ready(&self) -> bool {
        self.synced && self.substreams[self.config.last()].ready
    }

    /// The next unit does not follow the last one.
    pub fn reset(&mut self) {
        self.synced = false;
        for substream in &mut self.substreams {
            (substream.ready, substream.check) = (false, None);
        }
    }

    /// How many times the encoder's own check of what came out was right, and
    /// wrong.
    pub fn checks(&self) -> [u32; 2] {
        self.checks
    }

    /// Bytes of the unit that `data` starts with.
    pub fn length(data: &[u8]) -> usize {
        data.first_chunk().map_or(0, |&head| usize::from(u16::from_be_bytes(head) & 0xFFF) * 2)
    }

    /// How many frames a unit has: the last one of a recording may be cut.
    pub fn frames(&self, unit: &[u8]) -> usize {
        self.cut(unit).map_or(self.config.unit, |cut| self.config.unit - cut.min(self.config.unit))
    }

    /// What the end of a recording takes off its last unit.
    fn cut(&self, unit: &[u8]) -> Option<usize> {
        let unit = unit.get(..Decoder::length(unit)).filter(|_| self.config.truehd)?;
        let mut at = 4 + Config::parse(unit).map_or(0, |config| config.map_or(0, |config| config.size));
        let (mut end, mut checked) = (0, false);
        for index in 0..self.config.substreams {
            let word = u16::from_be_bytes(*unit.get(at..)?.first_chunk()?);
            at += if word >> 15 != 0 { 4 } else { 2 };
            if index <= self.config.last() {
                (end, checked) = (usize::from(word & 0xFFF) * 2, word >> 13 & 1 != 0);
            }
        }
        let tail = unit.get(at..)?.get(..end)?;
        let tail = &tail[..tail.len().checked_sub(if checked { 2 } else { 0 })?];
        let [.., 0xD2, 0x34, high, low] = tail else { return None };
        let word = usize::from(u16::from_be_bytes([*high, *low]));
        (word & 0x2000 != 0).then_some(word & 0x1FFF)
    }

    /// Appends one unit's sound to `out`, interleaved, s32 left-justified, and
    /// returns its frames. After a damaged one all are, up to the next sync.
    pub fn decode(&mut self, unit: &[u8], out: &mut Vec<i32>) -> std::result::Result<usize, Bad> {
        let done = self.unit(unit, out);
        if done.is_none() {
            self.reset();
        }
        done.ok_or(Bad)
    }

    fn unit(&mut self, unit: &[u8], out: &mut Vec<i32>) -> Option<usize> {
        let unit = unit.get(..Decoder::length(unit))?;
        let mut at = 4;
        let sync = Config::parse(unit);
        let is_sync = sync.is_some();
        if let Some(config) = sync {
            // (A change of format is another recording.)
            let config = config.ok()?;
            let like = Config { size: self.config.size, shared: self.config.shared, ..config };
            if like != self.config {
                return None;
            }
            (self.config, self.synced) = (config, true);
            self.substreams.iter_mut().for_each(|s| s.ready = false);
            at += config.size;
        }
        if !self.synced {
            return None;
        }
        // Where each substream ends.
        let head = at;
        let mut ends = [0; 4];
        let mut checked = [false; 4];
        for (end, checked) in ends.iter_mut().zip(&mut checked).take(self.config.substreams) {
            let word = u16::from_be_bytes(*unit.get(at..)?.first_chunk()?);
            at += if word >> 15 != 0 { 4 } else { 2 };
            if (word >> 14 & 1 != 0) == is_sync {
                return None;
            }
            (*end, *checked) = (usize::from(word & 0xFFF) * 2, word >> 13 & 1 != 0);
        }
        let parity = unit[..4].iter().chain(unit.get(head..at)?).fold(0, |all, b| all ^ b);
        if (parity >> 4 ^ parity) & 15 != 15 {
            return None;
        }
        let data = &unit[at..];
        let last = self.config.last();
        let (mut start, mut damaged) = (0, false);
        for index in 0..=last {
            let part = data.get(start..ends[index])?;
            start = ends[index];
            if self.substream(index, part, checked[index]).is_none() {
                self.substreams[index].ready = false;
                damaged = true;
            }
        }
        // (The last one may do without the others.)
        if !self.substreams[last].ready || damaged && self.substreams[last].first > 0 {
            return None;
        }
        let frames = self.finish(out);
        // After the end of a recording comes another one, or nothing.
        self.synced &= self.substreams[last].check.is_some();
        frames
    }

    /// Reads a substream's part of a unit.
    fn substream(&mut self, index: usize, data: &[u8], checked: bool) -> Option<()> {
        let mut data = data;
        if checked {
            let (rest, &[parity, sum]) = data.split_last_chunk::<2>()?;
            let (last, most) = rest.split_last()?;
            if rest.iter().fold(0xA9, |all, b| all ^ b) != parity || crc::<u8, 0x63>(0x3C, most) ^ last != sum {
                return None;
            }
            data = rest;
        }
        let mut bits = HighBits::new(data);
        self.substreams[index].done = 0;
        loop {
            if bits.get(1) != 0 {
                if bits.get(1) != 0 {
                    self.restart(index, data, &mut bits)?;
                }
                if !self.substreams[index].ready {
                    return None;
                }
                self.parameters(index, &mut bits)?;
            }
            if !self.substreams[index].ready {
                return None;
            }
            if self.is_apart(index) {
                return Some(());
            }
            self.block(index, &mut bits)?;
            if bits.position() >= data.len() * 8 {
                return None;
            }
            if bits.get(1) != 0 {
                break;
            }
        }
        bits.skip(bits.position().wrapping_neg() % 16);
        // The end of the recording, which may cut this unit short.
        if data.len() * 8 >= bits.position() + 32 {
            if bits.get(16) != 0xD234 {
                return None;
            }
            let word = bits.get(16) as usize;
            let substream = &mut self.substreams[index];
            if self.config.truehd && word & 0x2000 != 0 {
                substream.done -= (word & 0x1FFF).min(substream.done);
            } else if !self.config.truehd && word != 0xD234 {
                return None;
            }
            substream.check = None;
        }
        (bits.position() == data.len() * 8).then_some(())
    }

    /// Whether a substream is a mix that the last one does without.
    fn is_apart(&self, index: usize) -> bool {
        let last = self.config.last();
        if index == last {
            return false;
        }
        let own = &self.substreams[index];
        let together = match self.config.channels {
            6 => self.config.shared >> 2 & 3 == 3,
            8 => matches!(self.config.shared >> 4 & 7, 3 | 6 | 7),
            _ => true,
        };
        // (At a sync the last one is not known yet.)
        let last = &self.substreams[last];
        let overlaps = last.ready && own.first <= last.last && last.first <= own.last;
        overlaps || (index > 0 && !together && own.first <= self.substreams[index - 1].last)
    }

    /// What starts anew at a sync.
    fn restart(&mut self, index: usize, data: &[u8], bits: &mut HighBits) -> Option<()> {
        let start = bits.position();
        let word = bits.get(14);
        let quiet = word & 1 != 0;
        if word >> 1 != 0x31EA >> 1 || (quiet && !self.config.truehd) {
            return None;
        }
        bits.get(16); // when it is played
        let (first, last, top) = (bits.get(4) as usize, bits.get(4) as usize, bits.get(4) as usize);
        // (With the other noise its two channels are after the last one.)
        if top > if quiet { 7 } else { 5 } || last >= CHANNELS || last + 1 < first {
            return None;
        }
        let (noise_shift, seed) = (bits.get(4) as u32, bits.get(23) as u32);
        bits.get(19);
        let sizes = bits.get(1) != 0;
        let check = bits.get(8) as u8;
        bits.get(16);
        let own = &mut self.substreams[index];
        let is_last = index == self.config.last();
        if let Some(came) = own.check.filter(|_| is_last) {
            self.checks[usize::from(came.to_be_bytes().iter().fold(0, |all, b| all ^ b) != check)] += 1;
        }
        let mut places = [0; CHANNELS];
        for channel in 0..=top {
            let code = bits.get(6) as usize;
            if is_last {
                *places.get_mut(self.config.place(code).filter(|&p| p <= top)?)? = channel;
            }
        }
        let long = bits.position() - start;
        let sum = bits.get(8) as u8;
        if start == 2 && restart_sum(data, long) != Some(sum) {
            return None;
        }
        if is_last && top + 1 != self.config.channels {
            return None;
        }
        let mut channels = own.channels;
        for channel in channels.iter_mut().take(last + 1).skip(first) {
            channel.filters.iter_mut().for_each(|f| f.order = 0);
            (channel.shift, channel.offset, channel.book, channel.low) = (0, 0, 0, 24);
        }
        *own = Substream {
            ready: true,
            quiet,
            first,
            last,
            top,
            places,
            noise_shift,
            seed,
            sizes,
            may: 0xFF,
            matrices: Vec::new(),
            steps: [0; CHANNELS],
            shifts: [0; CHANNELS],
            block: 8,
            done: own.done,
            channels,
            check: Some(0),
        };
        Some(())
    }

    fn parameters(&mut self, index: usize, bits: &mut HighBits) -> Option<()> {
        let own = &mut self.substreams[index];
        if own.may & 1 != 0 && bits.get(1) != 0 {
            own.may = bits.get(8) as u8;
        }
        let may = own.may;
        if may & 0x80 != 0 && bits.get(1) != 0 {
            own.block = bits.get(9) as usize;
            if !(8..=self.config.unit).contains(&own.block) {
                return None;
            }
        }
        if may & 0x40 != 0 && bits.get(1) != 0 {
            own.matrices.clear();
            let count = bits.get(4);
            if count > if self.config.truehd { 8 } else { 6 } {
                return None;
            }
            for _ in 0..count {
                let out = bits.get(4) as usize;
                let point = bits.get(4) as u32;
                let mut matrix = Matrix { out, lsbs: bits.get(1) != 0, ..Matrix::default() };
                if out > own.top || point > 14 {
                    return None;
                }
                let inputs = own.top + if own.quiet { 0 } else { 2 };
                for weight in &mut matrix.weights[..=inputs] {
                    if bits.get(1) != 0 {
                        *weight = (bits.signed(point + 2) as i32) << (14 - point);
                    }
                }
                if own.quiet {
                    matrix.noise = bits.get(4) as u32;
                }
                own.matrices.push(matrix);
            }
        }
        if may & 0x20 != 0 && bits.get(1) != 0 {
            for shift in &mut own.shifts[..=own.top] {
                // (Below zero none is known.)
                *shift = bits.signed(4).max(0) as u32;
            }
        }
        if may & 0x10 != 0 && bits.get(1) != 0 {
            own.steps[..=own.last].fill_with(|| bits.get(4) as u32);
        }
        for channel in &mut own.channels[own.first..=own.last] {
            if bits.get(1) != 0 {
                channel.parameters(may, bits)?;
            }
        }
        // (A code never has fewer bits than are left out of its samples.)
        let wrong = |c: usize| own.channels[c].book > 0 && own.channels[c].low < own.steps[c];
        if (own.first..=own.last).any(wrong) { None } else { Some(()) }
    }

    /// The samples of a block, before the matrices.
    fn block(&mut self, index: usize, bits: &mut HighBits) -> Option<()> {
        let own = &mut self.substreams[index];
        let start = bits.position();
        let long = if own.sizes { bits.get(16) as usize } else { 0 };
        let end = own.done + own.block;
        if end > self.config.unit {
            return None;
        }
        let codes: [Code; CHANNELS] = std::array::from_fn(|c| own.channels[c].code(own.steps[c]));
        let samples = &mut self.samples[own.done..end];
        for (samples, lsbs) in samples.iter_mut().zip(&mut self.lsbs[own.done..end]) {
            *lsbs = [false; CHANNELS];
            for (lsb, matrix) in lsbs.iter_mut().zip(&own.matrices) {
                if matrix.lsbs {
                    *lsb = bits.get(1) != 0;
                }
            }
            for channel in own.first..=own.last {
                let code = &codes[channel];
                let mut value = 0;
                if let Some(book) = code.book {
                    bits.load();
                    let (symbol, long) = book[(bits.peek() >> 55) as usize];
                    if long == 0 {
                        return None;
                    }
                    bits.drop(long.into());
                    value = i32::from(symbol);
                }
                if code.low > 0 {
                    value = (value << code.low).wrapping_add(bits.get(code.low) as i32);
                }
                samples[channel] = value.wrapping_add(code.offset) << own.steps[channel];
            }
        }
        for channel in own.first..=own.last {
            own.channels[channel].filter(samples, channel, -1 << own.steps[channel]);
        }
        own.done = end;
        if own.sizes {
            if bits.position() != start + long {
                return None;
            }
            bits.get(8);
        }
        Some(())
    }

    /// Undoes the matrices of the last substream and hands its samples out.
    fn finish(&mut self, out: &mut Vec<i32>) -> Option<usize> {
        let own = &mut self.substreams[self.config.last()];
        let samples = &mut self.samples[..own.done];
        if samples.is_empty() {
            return None;
        }
        let mut noise = [0i32; 2 * 128 * 2];
        let turn = self.config.unit / 5 * 8;
        let mut seed = own.seed;
        if own.quiet {
            for noise in &mut noise[..turn] {
                let high = seed >> 15 & 0xFF;
                *noise = NOISE[high as usize].into();
                seed = seed << 8 ^ high ^ high << 5;
            }
        } else {
            for sample in samples.iter_mut() {
                let high = seed >> 7 & 0xFFFF;
                sample[own.top + 1] = i32::from((seed >> 15) as i8) << own.noise_shift;
                sample[own.top + 2] = i32::from(high as i8) << own.noise_shift;
                seed = seed << 16 ^ high ^ high << 5;
            }
        }
        own.seed = seed;
        for (i, matrix) in own.matrices.iter().enumerate() {
            let mask = -1i32 << own.steps[matrix.out];
            let step = 2 * (own.matrices.len() - i) + 1;
            let mut at = own.matrices.len() - i;
            for (sample, lsbs) in samples.iter_mut().zip(self.lsbs.iter()) {
                let mut sum: i64 = sample.iter().zip(&matrix.weights).map(|(&s, &w)| i64::from(s) * i64::from(w)).sum();
                if matrix.noise > 0 {
                    at &= turn - 1;
                    sum += i64::from(noise[at] << (matrix.noise + 7));
                    at += step;
                }
                sample[matrix.out] = ((sum >> 14) as i32 & mask).wrapping_add(lsbs[i].into());
            }
        }
        let mut check = own.check.unwrap_or(0);
        let places = &own.places[..=own.top];
        for sample in samples.iter() {
            out.extend(places.iter().map(|&channel| {
                let sample = sample[channel] << own.shifts[channel];
                check ^= (sample as u32 & 0xFF_FFFF) << channel;
                sample << 8
            }));
        }
        own.check = own.check.map(|_| check);
        Some(own.done)
    }
}

/// How the residuals of a channel are read in a block.
struct Code {
    book: Option<&'static [(u8, u8); 512]>,
    low: u32,
    offset: i32,
}

impl Channel {
    fn code(&self, step: u32) -> Code {
        let low = self.low.saturating_sub(step);
        let mut offset = self.offset;
        // The middle of what can be written is zero.
        let mut sign = low as i32 - 1;
        if self.book > 0 {
            offset = offset.wrapping_sub(7 << low);
            sign += 3 - self.book as i32;
        }
        if sign >= 0 && self.low >= step {
            offset = offset.wrapping_sub(1 << sign);
        }
        Code { book: self.book.checked_sub(1).map(|b| &BOOKS[b]), low, offset }
    }

    fn parameters(&mut self, may: u8, bits: &mut HighBits) -> Option<()> {
        for (kind, (filter, most)) in self.filters.iter_mut().zip([8, 4]).enumerate() {
            if may & [8, 4][kind] == 0 || bits.get(1) == 0 {
                continue;
            }
            filter.order = bits.get(4) as usize;
            if filter.order > most {
                return None;
            }
            if filter.order == 0 {
                continue;
            }
            // (Both have the same, if there are two.)
            self.shift = bits.get(4) as u32;
            let (width, shift) = (bits.get(5) as u32, bits.get(3) as u32);
            if width == 0 || width + shift > 16 {
                return None;
            }
            filter.weights = [0; 8];
            filter.weights[..filter.order].fill_with(|| (bits.signed(width) as i32) << shift);
            if bits.get(1) != 0 {
                if kind == 0 {
                    return None;
                }
                let (width, shift) = (bits.get(4) as u32, bits.get(4) as u32);
                filter.past[..filter.order]
                    .fill_with(|| if width > 0 { (bits.signed(width) as i32) << shift } else { 0 });
            }
        }
        if self.filters[0].order + self.filters[1].order > 8 {
            return None;
        }
        if may & 2 != 0 && bits.get(1) != 0 {
            self.offset = bits.signed(15) as i32;
        }
        (self.book, self.low) = (bits.get(2) as usize, bits.get(5) as u32);
        (self.book == 0 || self.low <= 24).then_some(())
    }

    fn filter(&mut self, samples: &mut [[i32; CHANNELS]], channel: usize, mask: i32) {
        // The past of each filter is written backwards, towards the start.
        const ROOM: usize = LONGEST + 8;
        let mut past = [[0i32; ROOM]; 2];
        let mut at = samples.len();
        for (past, filter) in past.iter_mut().zip(&self.filters) {
            past[at..at + 8].copy_from_slice(&filter.past);
        }
        let [whole, parts] = &self.filters;
        for sample in samples {
            let sample = &mut sample[channel];
            let sum = |past: &[i32; ROOM], filter: &Filter| -> i64 {
                let past = past[at..].iter().zip(&filter.weights[..filter.order]);
                past.map(|(&p, &w)| i64::from(p) * i64::from(w)).sum()
            };
            let near = (sum(&past[0], whole) + sum(&past[1], parts)) >> self.shift;
            *sample = (near as i32).wrapping_add(*sample) & mask;
            at -= 1;
            past[0][at] = *sample;
            past[1][at] = sample.wrapping_sub(near as i32);
        }
        for (past, filter) in past.iter().zip(&mut self.filters) {
            filter.past.copy_from_slice(&past[..8]);
        }
    }
}

/// The three Huffman codes: by their first nine bits, the value and how many
/// they are.
static BOOKS: [[(u8, u8); 512]; 3] = {
    // Zeros and a one for the lowest, and the same after a one for the
    // highest; in the middle, what is left.
    let mut books = [[(0, 0); 512]; 3];
    let middle: [&[(usize, u8)]; 3] = [&[(4, 3), (5, 3), (6, 3), (7, 3)], &[(2, 2), (3, 2)], &[(1, 1)]];
    let mut b = 0;
    while b < 3 {
        let count = middle[b].len();
        let mut symbol = 0;
        while symbol < 14 + count {
            let (code, long) = if symbol < 7 {
                (1, 9 - symbol as u8)
            } else if symbol < 7 + count {
                middle[b][symbol - 7]
            } else {
                let more = symbol - 7 - count;
                ((1 << (more + 1)) | 1, 3 + more as u8)
            };
            let spare = 9 - long;
            let mut i = 0;
            while i < 1 << spare {
                books[b][code << spare | i] = (symbol as u8, long);
                i += 1;
            }
            symbol += 1;
        }
        b += 1;
    }
    books
};

/// What TrueHD's noise is made of.
const NOISE: [i8; 256] = [
    30, 51, 22, 54, 3, 7, -4, 38, 14, 55, 46, 81, 22, 58, -3, 2, 52, 31, -7, 51, 15, 44, 74, 30, 85, -17, 10, 33, 18,
    80, 28, 62, 10, 32, 23, 69, 72, 26, 35, 17, 73, 60, 8, 56, 2, 6, -2, -5, 51, 4, 11, 50, 66, 76, 21, 44, 33, 47, 1,
    26, 64, 48, 57, 40, 38, 16, -10, -28, 92, 22, -18, 29, -10, 5, -13, 49, 19, 24, 70, 34, 61, 48, 30, 14, -6, 25, 58,
    33, 42, 60, 67, 17, 54, 17, 22, 30, 67, 44, -9, 50, -11, 43, 40, 32, 59, 82, 13, 49, -14, 55, 60, 36, 48, 49, 31,
    47, 15, 12, 4, 65, 1, 23, 29, 39, 45, -2, 84, 69, 0, 72, 37, 57, 27, 41, -15, -16, 35, 31, 14, 61, 24, 0, 27, 24,
    16, 41, 55, 34, 53, 9, 56, 12, 25, 29, 53, 5, 20, -20, -8, 20, 13, 28, -3, 78, 38, 16, 11, 62, 46, 29, 21, 24, 46,
    65, 43, -23, 89, 18, 74, 21, 38, -12, 19, 12, -19, 8, 15, 33, 4, 57, 9, -8, 36, 35, 26, 28, 7, 83, 63, 79, 75, 11,
    3, 87, 37, 47, 34, 40, 39, 19, 20, 42, 27, 34, 39, 77, 13, 42, 59, 64, 45, -1, 32, 37, 45, -5, 53, -6, 7, 36, 50,
    23, 6, 32, 9, -21, 18, 71, 27, 52, -25, 31, 35, 42, -1, 68, 63, 52, 26, 43, 66, 37, 41, 25, 40, 70,
];

trait Sum: Copy {
    fn add(self, byte: u8, polynomial: u32) -> Self;
}

impl Sum for u8 {
    fn add(self, byte: u8, polynomial: u32) -> u8 {
        (0..8).fold(self ^ byte, |sum, _| sum << 1 ^ if sum >> 7 != 0 { polynomial as u8 } else { 0 })
    }
}

impl Sum for u16 {
    fn add(self, byte: u8, polynomial: u32) -> u16 {
        let sum = self ^ u16::from(byte) << 8;
        (0..8).fold(sum, |sum, _| sum << 1 ^ if sum >> 15 != 0 { polynomial as u16 } else { 0 })
    }
}

fn crc<S: Sum, const POLYNOMIAL: u32>(start: S, data: &[u8]) -> S {
    data.iter().fold(start, |sum, &byte| sum.add(byte, POLYNOMIAL))
}

/// Of a restart's `long` bits, from the third of `data` on.
fn restart_sum(data: &[u8], long: usize) -> Option<u8> {
    let (bytes, rest) = ((long + 2) / 8, (long + 2) % 8);
    let last = *data.get(bytes)?;
    let mut sum = crc::<u8, 0x1D>(0, &[data[0] & 0x3F]);
    sum = crc::<u8, 0x1D>(sum, &data[1..bytes - 1]) ^ data[bytes - 1];
    for i in 0..rest {
        sum = sum << 1 ^ if sum >> 7 != 0 { 0x1D } else { 0 } ^ (last >> (7 - i) & 1);
    }
    Some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_leave_none_out() {
        // (All but nine zeros, which is none.)
        for book in &BOOKS {
            assert_eq!(book.iter().filter(|b| b.1 == 0).count(), 2);
        }
        let at = |code: usize, long: u32| code << (9 - long);
        assert_eq!((BOOKS[0][at(0b100, 3)], BOOKS[1][at(0b011, 3)], BOOKS[2][at(1, 1)]), ((7, 3), (9, 3), (7, 1)));
    }
}
