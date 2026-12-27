//! WavPack 4 and 5: lossless, lossy ("hybrid") and lossy with its correction
//! file, which gives back the original; 8 to 32 bits, floating point, DSD, any
//! number of channels.
//!
//! A file is a run of blocks that decode on their own: a header, then pieces
//! of metadata (the predictors, the entropy coder's state, the coded
//! samples). More than two channels take several blocks for the same frames,
//! one or two channels each. Written after David Bryant's WavPack library
//! (`THIRD-PARTY.md`).

use crate::bits::Bits;
use crate::{Blocks, DSD_SILENCE, Format, Info, Input, Result, invalid, read_up_to, u16_at, u32_at};
use std::io::SeekFrom;

mod dsd;

const HEADER: usize = 32;
/// How far a block is searched for among other data.
const SEARCH: u64 = 1 << 20;

const MONO: u32 = 4;
const HYBRID: u32 = 8;
const JOINT_STEREO: u32 = 0x10;
const CROSS_DECORR: u32 = 0x20;
const HYBRID_SHAPE: u32 = 0x40;
const FLOAT: u32 = 0x80;
const INT32: u32 = 0x100;
const HYBRID_BITRATE: u32 = 0x200;
const HYBRID_BALANCE: u32 = 0x400;
const INITIAL_BLOCK: u32 = 0x800;
const FINAL_BLOCK: u32 = 0x1000;
const NEW_SHAPING: u32 = 0x2000_0000;
/// Two equal channels, coded once.
const FALSE_STEREO: u32 = 0x4000_0000;
const DSD: u32 = 0x8000_0000;
/// One channel is coded.
const MONO_DATA: u32 = MONO | FALSE_STEREO;

const RATES: [u32; 15] =
    [6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 192000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    /// Of the whole block.
    size: usize,
    version: u16,
    /// None when the encoder did not know.
    total: Option<u64>,
    index: u64,
    frames: u32,
    flags: u32,
    crc: u32,
}

impl Header {
    fn parse(b: &[u8; HEADER]) -> Option<Header> {
        let size = u32_at(b, 4) as usize;
        let version = u16_at(b, 8);
        let frames = u32_at(b, 20);
        let right = &b[..4] == b"wvpk"
            && size.is_multiple_of(2)
            && (HEADER - 8..1 << 20).contains(&size)
            && (0x402..=0x410).contains(&version)
            && frames < 3 << 16;
        let total = u32_at(b, 12);
        right.then(|| Header {
            size: size + 8,
            version,
            total: (total != u32::MAX).then(|| (u64::from(b[11]) << 32) + u64::from(total) - u64::from(b[11])),
            index: u64::from(b[10]) << 32 | u64::from(u32_at(b, 16)),
            frames,
            flags: u32_at(b, 24),
            crc: u32_at(b, 28),
        })
    }

    fn has(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    fn end(&self) -> u64 {
        self.index + u64::from(self.frames)
    }
}

/// The file's blocks, found one after another.
struct Reader {
    source: Input,
    start: u64,
    len: u64,
    pos: u64,
    /// Whether something that is no block came before the last one read.
    skipped: bool,
}

impl Reader {
    fn new(mut source: Input, start: u64) -> Result<Reader> {
        let len = source.seek(SeekFrom::End(0))?;
        Ok(Reader { source, start, len, pos: start, skipped: false })
    }

    fn read_at(&mut self, at: u64, buffer: &mut [u8]) -> Result<usize> {
        self.source.seek(SeekFrom::Start(at))?;
        Ok(read_up_to(&mut *self.source, buffer)?)
    }

    fn header_at(&mut self, at: u64) -> Result<Option<Header>> {
        let mut b = [0; HEADER];
        Ok(if self.read_at(at, &mut b)? == HEADER { Header::parse(&b) } else { None })
    }

    /// The first header at `from` or up to `SEARCH` after it, and where.
    fn find(&mut self, from: u64) -> Result<Option<(u64, Header)>> {
        // (Nearly always there: the blocks touch each other.)
        if let Some(header) = self.header_at(from)? {
            return Ok(Some((from, header)));
        }
        let mut chunk = vec![0; 1 << 16];
        let mut at = from;
        while at < from + SEARCH {
            let got = self.read_at(at, &mut chunk)?;
            if got < HEADER {
                return Ok(None);
            }
            for i in 0..=got - HEADER {
                if chunk[i] == b'w'
                    && let Some(header) = chunk[i..].first_chunk().and_then(Header::parse)
                {
                    return Ok(Some((at + i as u64, header)));
                }
            }
            at += (got - HEADER + 1) as u64;
        }
        Ok(None)
    }

    /// The next whole block, header included; None at the end.
    fn next(&mut self) -> Result<Option<(Header, Vec<u8>)>> {
        self.skipped = false;
        while let Some((at, header)) = self.find(self.pos)? {
            self.skipped |= at != self.pos;
            let mut data = vec![0; header.size];
            if self.read_at(at, &mut data)? < header.size {
                // Cut, or a size that is wrong: the search goes on after it.
                self.pos = at + 1;
                continue;
            }
            self.pos = at + header.size as u64;
            return Ok(Some((header, data)));
        }
        Ok(None)
    }

    /// Goes to the first block of the frames that hold `frame`.
    fn seek(&mut self, frame: u64) -> Result<()> {
        let (mut low, mut high) = (self.start, self.len);
        // `low` is always at a block that starts at or before `frame`.
        while high - low > 1 << 16 {
            let middle = low + (high - low) / 2;
            match self.find_first(middle, high)? {
                Some((at, header)) if header.index <= frame => {
                    low = at;
                    if frame < header.end() {
                        break;
                    }
                }
                _ => high = middle,
            }
        }
        self.pos = low;
        // The last steps, block by block.
        while let Some((at, header)) = self.find_first(self.pos, self.len)? {
            if header.index > frame {
                break;
            }
            low = at;
            if frame < header.end() {
                break;
            }
            self.pos = at + header.size as u64;
        }
        self.pos = low;
        Ok(())
    }

    /// The first block between `from` and `to` that starts a group of
    /// channels and has samples.
    fn find_first(&mut self, mut from: u64, to: u64) -> Result<Option<(u64, Header)>> {
        while from < to {
            match self.find(from)? {
                Some((at, header)) if at < to => {
                    if header.frames > 0 && header.has(INITIAL_BLOCK) {
                        return Ok(Some((at, header)));
                    }
                    from = at + header.size as u64;
                }
                _ => break,
            }
        }
        Ok(None)
    }

    /// The frame after the last one, for files that do not say how many
    /// there are.
    fn last_frame(&mut self) -> Result<Option<u64>> {
        let mut back = 1 << 16;
        loop {
            let from = self.len.saturating_sub(back).max(self.start);
            let mut last = None;
            let mut at = from;
            while let Some((found, header)) = self.find(at)? {
                if header.frames > 0 {
                    last = Some(header.end());
                }
                at = found + header.size as u64;
            }
            if last.is_some() || from == self.start {
                return Ok(last);
            }
            back *= 4;
        }
    }
}

/// The pieces of a block: (what it is, its bytes).
struct Pieces<'a>(&'a [u8]);

const OPTIONAL: u8 = 0x20;

impl<'a> Iterator for Pieces<'a> {
    /// None inside: the block is damaged.
    type Item = Option<(u8, &'a [u8])>;

    fn next(&mut self) -> Option<Self::Item> {
        let [id, size, rest @ ..] = self.0 else { return None };
        let mut size = usize::from(*size) * 2;
        let mut rest = rest;
        if id & 0x80 != 0 {
            let [low, high, after @ ..] = rest else { return None };
            size += usize::from(*low) << 9 | usize::from(*high) << 17;
            rest = after;
        }
        let odd = usize::from(id & 0x40 != 0);
        if size > rest.len() || size < odd {
            self.0 = &[];
            return Some(None);
        }
        let (data, after) = rest.split_at(size);
        self.0 = after;
        Some(Some((id & 0x3F, &data[..size - odd])))
    }
}

/// Whether the block's own checksum (WavPack 5) is right, or it has none.
fn block_is_sound(block: &[u8]) -> bool {
    let mut pieces = Pieces(&block[HEADER..]);
    loop {
        let before = block.len() - pieces.0.len();
        match pieces.next() {
            None => return true,
            Some(None) => return false,
            Some(Some((0x2F, sum))) => {
                let expected = block[..before]
                    .chunks_exact(2)
                    .fold(u32::MAX, |sum, w| sum.wrapping_mul(3).wrapping_add(u32::from(u16_at(w, 0))));
                return match sum.len() {
                    4 => u32_at(sum, 0) == expected,
                    2 => u32::from(u16_at(sum, 0)) == (expected ^ expected >> 16) & 0xFFFF,
                    _ => false,
                };
            }
            Some(Some(_)) => {}
        }
    }
}

/// What the first blocks say about the whole file.
#[derive(Default)]
struct Config {
    channels: Option<usize>,
    rate: Option<u32>,
    /// DSD: how many times the rate, as a power of two.
    times: u8,
}

impl Config {
    fn read(&mut self, block: &[u8]) {
        for (id, data) in Pieces(&block[HEADER..]).flatten() {
            match (id, data) {
                (0x0D, [low, _, high, _, _, _, ..]) => {
                    self.channels = Some((usize::from(*low) | usize::from(high & 0xF) << 8) + 1);
                }
                (0x0D, [channels, ..]) => self.channels = Some(usize::from(*channels)),
                (0x27, [a, b, c, rest @ ..]) => {
                    let high = rest.first().map_or(0, |d| d & 0x7F);
                    self.rate = Some(u32::from_le_bytes([*a, *b, *c, high]));
                }
                (0x0E, [times, ..]) => self.times = *times,
                _ => {}
            }
        }
    }
}

pub fn open(source: Input, start: u64, correction: Option<Input>) -> Result<(Info, Box<dyn Blocks>)> {
    let mut reader = Reader::new(source, start)?;
    let mut config = Config::default();
    // The first block with samples; what comes before may hold the settings.
    let mut damaged = None;
    let (header, block) = loop {
        let Some((header, block)) = reader.next()? else { return invalid("a WavPack file with no audio") };
        if !block_is_sound(&block) {
            // (It will be silent, but the audio starts there.)
            if header.frames > 0 && header.index == 0 {
                damaged = damaged.or(header.total);
            }
            continue;
        }
        config.read(&block);
        if header.frames > 0 {
            break (header, block);
        }
    };
    let channels = config.channels.unwrap_or(if header.has(MONO) { 1 } else { 2 });
    if channels == 0 {
        return invalid("a WavPack file with no channels");
    }
    let mut rate = match (header.flags >> 23 & 0xF) as usize {
        15 => config.rate.unwrap_or(44100),
        index => RATES[index],
    };
    if header.has(DSD) {
        let times = 1u32.checked_shl(config.times.into()).and_then(|times| rate.checked_mul(times));
        let Some(bytes) = times.filter(|&bytes| bytes <= u32::MAX / 8) else {
            return invalid("a WavPack file with a rate that makes no sense");
        };
        rate = bytes;
    }
    let total = if header.index == 0 { header.total } else { damaged };
    let (first, frames) = match total {
        Some(total) => (0, total),
        _ => (header.index, reader.last_frame()?.unwrap_or(header.end()).saturating_sub(header.index)),
    };
    let correction = match correction {
        Some(source) if header.has(HYBRID) => Some(Reader::new(source, 0)?),
        _ => None,
    };
    let silence = if header.has(DSD) { i32::from(DSD_SILENCE) } else { 0 };
    let mut blocks =
        WavPack { reader, correction, waiting: None, channels, silence, position: first, first, last: first + frames };
    let float = header.has(FLOAT);
    let bits = (header.flags & 3) * 8 + 8;
    // Lossless is what the first block shows: its correction is there, and
    // the low bits of 32-bit samples were kept.
    let corrected = blocks.corrected(&header)?;
    let mut state = State::default();
    let dsd = header.has(DSD);
    let kept = dsd || state.read_block(&header, &block, None) && !state.low_bits_missing(&header);
    let info = Info {
        format: Format::WavPack,
        rate,
        channels,
        bits: if dsd {
            1
        } else if float {
            32
        } else {
            bits.saturating_sub(header.flags >> 13 & 0x1F).max(1)
        },
        float,
        lossless: if header.has(HYBRID) { corrected } else { kept },
        dsd,
        frames,
    };
    blocks.seek(0)?;
    Ok((info, Box::new(blocks)))
}

struct WavPack {
    reader: Reader,
    correction: Option<Reader>,
    /// A block already read whose turn comes after a silence.
    waiting: Option<(Header, Vec<u8>)>,
    channels: usize,
    /// The sample of silence.
    silence: i32,
    /// The next frame to hand out, counted as the blocks do.
    position: u64,
    first: u64,
    last: u64,
}

/// The most frames of silence made at a time where blocks are missing.
const SILENCE: u64 = 1 << 15;

impl WavPack {
    fn silence(&mut self, frames: u64, out: &mut Vec<i32>) {
        out.clear();
        out.resize(frames as usize * self.channels, self.silence);
        self.position += frames;
    }

    /// Whether the correction file has the block that goes with `header`.
    fn corrected(&mut self, header: &Header) -> Result<bool> {
        let found = self.correction_of(header)?.is_some();
        if let Some(correction) = &mut self.correction {
            correction.pos = correction.start;
        }
        Ok(found)
    }

    /// The correction's block for the same frames and channels.
    fn correction_of(&mut self, header: &Header) -> Result<Option<(Header, Vec<u8>)>> {
        let Some(reader) = &mut self.correction else { return Ok(None) };
        let place = |h: &Header| i32::from(h.has(FINAL_BLOCK)) - i32::from(h.has(INITIAL_BLOCK));
        while let Some((at, found)) = reader.find(reader.pos)? {
            let same_frames = found.index == header.index && found.frames == header.frames;
            let same_place = found.flags == header.flags || place(&found) == place(header);
            if same_frames && same_place && (found.flags ^ header.flags) & MONO_DATA == 0 {
                reader.pos = at;
                return Ok(reader.next()?.filter(|(_, block)| block_is_sound(block)));
            }
            let behind = if same_frames { place(&found) < place(header) } else { found.index < header.index };
            if !behind {
                break;
            }
            reader.pos = at + found.size as u64;
        }
        Ok(None)
    }

    /// Whether `header`, further on than expected, is really there: what
    /// follows it goes on from its end (or is another channel of it).
    fn leads_on(&mut self, header: &Header) -> Result<bool> {
        Ok(match self.reader.header_at(self.reader.pos)? {
            Some(next) => next.frames == 0 || next.index == header.end() || next.index == header.index,
            None => header.end() == self.last,
        })
    }
}

impl Blocks for WavPack {
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        out.clear();
        if self.position >= self.last {
            return Ok(false);
        }
        let (header, block) = loop {
            let Some((header, block)) = (match self.waiting.take() {
                Some(block) => Some(block),
                None => self.reader.next()?,
            }) else {
                // The file ends before its audio does.
                return Ok(false);
            };
            if header.frames == 0 || header.end() <= self.position || !header.has(INITIAL_BLOCK) {
                continue;
            }
            if header.index > self.position {
                if header.index < self.last && self.leads_on(&header)? {
                    let missing = (header.index - self.position).min(SILENCE);
                    self.waiting = Some((header, block));
                    self.silence(missing, out);
                    return Ok(true);
                }
                continue;
            }
            break (header, block);
        };
        let frames = header.frames as usize;
        // A block that starts before where it should is cut to fit.
        let early = (self.position - header.index) as usize;
        out.resize(frames * self.channels, self.silence);
        let mut channel = 0;
        let mut current = Some((header, block));
        let mut state = State::default();
        let mut samples = Vec::new();
        while let Some((header, block)) = current.take() {
            let correction = if header.has(HYBRID) { self.correction_of(&header)? } else { None };
            let wide = if header.has(MONO) { 1 } else { 2 };
            // (Never one kind among the other.)
            let alike = header.has(DSD) == (self.silence != 0);
            if channel + wide <= self.channels && alike {
                state.decode(&header, &block, correction.as_ref(), &mut samples);
                for (frame, decoded) in out.chunks_exact_mut(self.channels).zip(samples.chunks_exact(wide)) {
                    frame[channel..channel + wide].copy_from_slice(decoded);
                }
            }
            channel += wide;
            if header.has(FINAL_BLOCK) {
                break;
            }
            // The rest of the channels: if one is lost, which are the ones
            // after it is not known, and they stay silent.
            let Some((next, data)) = self.reader.next()? else { break };
            let same_frames = next.index == header.index && next.frames == header.frames;
            if !same_frames || next.has(INITIAL_BLOCK) || self.reader.skipped {
                self.waiting = Some((next, data));
                break;
            }
            current = Some((next, data));
        }
        out.drain(..early * self.channels);
        self.position += (frames - early) as u64;
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<u64> {
        let frame = self.first + frame;
        self.waiting = None;
        self.reader.seek(frame)?;
        // What comes next: it may be a silence, if the blocks there are lost.
        self.position = match self.reader.find_first(self.reader.pos, self.reader.len)? {
            Some((_, header)) if (header.index..header.end()).contains(&frame) => header.index.max(self.first),
            _ => frame,
        };
        if let Some(correction) = &mut self.correction {
            correction.seek(frame)?;
        }
        Ok(self.position - self.first)
    }
}

/// One of the predictors, run one after another over the whole block.
#[derive(Clone, Copy, Default)]
struct Pass {
    /// 1 to 8: the sample so many frames back; 17 and 18: the line through
    /// the last two; below 0: the other channel.
    term: i32,
    delta: i32,
    weight: [i32; 2],
    /// The samples before the block, for each channel.
    before: [[i32; 8]; 2],
}

/// The entropy coder's state for a channel.
#[derive(Clone, Copy, Default)]
struct Entropy {
    median: [u32; 3],
    slow_level: u32,
    error_limit: u32,
}

/// How far down each median moves the next one, and how fast it follows.
const MEDIAN_SPEED: [u32; 3] = [128, 64, 32];

impl Entropy {
    #[inline(always)]
    fn median(&self, i: usize) -> u32 {
        (self.median[i] >> 4) + 1
    }
    #[inline(always)]
    fn raise(&mut self, i: usize) {
        let speed = MEDIAN_SPEED[i];
        self.median[i] = self.median[i].wrapping_add((self.median[i].wrapping_add(speed) / speed).wrapping_mul(5));
    }
    #[inline(always)]
    fn lower(&mut self, i: usize) {
        let speed = MEDIAN_SPEED[i];
        self.median[i] = self.median[i].wrapping_sub((self.median[i].wrapping_add(speed - 2) / speed).wrapping_mul(2));
    }

    /// The range (first value, how many more) that `ones` stands for.
    #[inline(always)]
    fn range(&mut self, ones: u32) -> (u32, u32) {
        let mut low = 0u32;
        for i in 0..2 {
            let median = self.median(i);
            if ones == i as u32 {
                self.lower(i);
                return (low, median - 1);
            }
            low = low.wrapping_add(median);
            self.raise(i);
        }
        let median = self.median(2);
        if ones == 2 {
            self.lower(2);
        } else {
            low = low.wrapping_add((ones - 2).wrapping_mul(median));
            self.raise(2);
        }
        (low, median - 1)
    }
}

/// Everything a block carries besides its coded samples.
#[derive(Clone, Default)]
struct State {
    passes: Vec<Pass>,
    entropy: [Entropy; 2],
    bitrate: [u32; 2],
    bitrate_delta: [u32; 2],
    holding_one: bool,
    holding_zero: bool,
    zeros: u32,
    // Noise shaping of the lossy part.
    error: [i32; 2],
    shaping: [i32; 2],
    shaping_delta: [i32; 2],
    /// 32-bit integers: low bits sent apart, and low bits all zero, all one
    /// or all like the last.
    int32: [u32; 4],
    int32_width: u32,
    float_flags: u8,
    float_shift: u32,
    float_exponent: i32,
    float_scale: i32,
    float_zeros: u32,
    float_ones: u32,
    /// Where the coded samples are in the block (or the correction).
    main: std::ops::Range<usize>,
    correction: std::ops::Range<usize>,
    /// The low bits sent apart, with their checksum; in the correction's
    /// block when it has them.
    low: std::ops::Range<usize>,
    low_in_correction: bool,
    low_crc: Option<u32>,
    low_new: bool,
}

fn s16_log(data: &[u8], at: usize) -> i32 {
    exp2s(i32::from(u16_at(data, at) as i16))
}

fn restore_weight(byte: u8) -> i32 {
    let weight = i32::from(byte as i8) * 8;
    if weight > 0 { weight + ((weight + 64) >> 7) } else { weight }
}

const FLOAT_SHIFT_ONES: u8 = 1;
const FLOAT_SHIFT_SAME: u8 = 2;
const FLOAT_SHIFT_SENT: u8 = 4;
const FLOAT_ZEROS_SENT: u8 = 8;
const FLOAT_NEG_ZEROS: u8 = 0x10;
const FLOAT_EXCEPTIONS: u8 = 0x20;

impl State {
    /// Reads the metadata of a block and of its correction; false when it is
    /// damaged.
    fn read_block(&mut self, header: &Header, block: &[u8], correction: Option<&[u8]>) -> bool {
        *self = State { passes: std::mem::take(&mut self.passes), ..State::default() };
        self.passes.clear();
        // (One channel cannot be both mono and a pair of equal ones.)
        header.flags & MONO_DATA != MONO_DATA
            && self.read_pieces(header, block, false)
            && correction.is_none_or(|c| self.read_pieces(header, c, true))
            && !self.main.is_empty()
    }

    fn read_pieces(&mut self, header: &Header, block: &[u8], correction: bool) -> bool {
        let start = block.as_ptr() as usize;
        Pieces(&block[HEADER..]).all(|piece| {
            piece.is_some_and(|(id, data)| {
                let at = data.as_ptr() as usize - start;
                self.read_piece(header, id, data, at..at + data.len(), correction).is_some()
            })
        })
    }

    fn read_piece(
        &mut self,
        header: &Header,
        id: u8,
        data: &[u8],
        range: std::ops::Range<usize>,
        correction: bool,
    ) -> Option<()> {
        let mono = header.has(MONO_DATA);
        let coded = if mono { 1 } else { 2 };
        let sure = |right: bool| right.then_some(());
        match id {
            // Predictors, the last one first.
            0x2 => {
                sure(data.len() <= 16)?;
                self.passes.clear();
                for &b in data.iter().rev() {
                    let term = i32::from(b & 0x1F) - 5;
                    sure(matches!(term, 1..=8 | 17 | 18) || (matches!(term, -3..=-1) && !mono))?;
                    self.passes.push(Pass { term, delta: i32::from(b >> 5), ..Pass::default() });
                }
            }
            0x3 => {
                sure(data.len() / coded <= self.passes.len())?;
                for pass in &mut self.passes {
                    pass.weight = [0; 2];
                }
                for (pass, weights) in self.passes.iter_mut().rev().zip(data.chunks_exact(coded)) {
                    for (weight, &b) in pass.weight.iter_mut().zip(weights) {
                        *weight = restore_weight(b);
                    }
                }
            }
            0x4 => {
                let mut values = data.chunks_exact(2).map(|b| s16_log(b, 0));
                sure(data.len().is_multiple_of(2))?;
                if header.version == 0x402 && header.has(HYBRID) {
                    for error in &mut self.error[..coded] {
                        *error = values.next()?;
                    }
                }
                for pass in &mut self.passes {
                    pass.before = [[0; 8]; 2];
                }
                for pass in self.passes.iter_mut().rev() {
                    if values.len() == 0 {
                        break;
                    }
                    match pass.term {
                        17 | 18 => {
                            for before in &mut pass.before[..coded] {
                                before[0] = values.next()?;
                                before[1] = values.next()?;
                            }
                        }
                        ..0 => {
                            pass.before[0][0] = values.next()?;
                            pass.before[1][0] = values.next()?;
                        }
                        term => {
                            for i in 0..term as usize {
                                for before in &mut pass.before[..coded] {
                                    before[i] = values.next()?;
                                }
                            }
                        }
                    }
                }
                sure(values.len() == 0)?;
            }
            0x5 => {
                sure(data.len() == 6 * coded)?;
                for (entropy, data) in self.entropy.iter_mut().zip(data.chunks_exact(6)) {
                    // (Unsigned: read as signed they would be negative.)
                    entropy.median = [0, 2, 4].map(|at| exp2s(i32::from(u16_at(data, at))) as u32);
                }
            }
            0x6 => {
                let mut values = data.chunks_exact(2).map(|b| u16_at(b, 0));
                if header.has(HYBRID_BITRATE) {
                    for entropy in &mut self.entropy[..coded] {
                        entropy.slow_level = exp2s(i32::from(values.next()?)) as u32;
                    }
                }
                for bitrate in &mut self.bitrate[..coded] {
                    *bitrate = u32::from(values.next()?) << 16;
                }
                self.bitrate_delta = [0; 2];
                if values.len() > 0 {
                    for delta in &mut self.bitrate_delta[..coded] {
                        *delta = exp2s(i32::from(values.next()? as i16)) as u32;
                    }
                }
                sure(values.len() == 0)?;
            }
            0x7 => match data {
                [a, b] => self.shaping = [*a, *b].map(|b| restore_weight(b) << 16),
                _ => {
                    sure(data.len() >= 4 * coded)?;
                    for c in 0..coded {
                        self.error[c] = s16_log(data, 4 * c);
                        self.shaping[c] = s16_log(data, 4 * c + 2);
                    }
                    if data.len() == 6 * coded {
                        for c in 0..coded {
                            self.shaping_delta[c] = s16_log(data, 4 * coded + 2 * c);
                        }
                    }
                }
            },
            0x8 => {
                let [flags, shift, exponent, scale] = data else { return None };
                self.float_flags = *flags;
                self.float_shift = u32::from(shift & 0x1F);
                self.float_exponent = i32::from(*exponent);
                self.float_scale = 127 - i32::from(*scale);
            }
            0x9 => {
                let [sent, zeros, ones, same] = data else { return None };
                self.int32 = [*sent, *zeros, *ones, *same].map(|b| u32::from(b & 0x1F));
            }
            0xA => {
                sure(!data.is_empty() && data.len().is_multiple_of(2) && !correction)?;
                self.main = range;
            }
            0xB => {
                sure(!data.is_empty() && data.len().is_multiple_of(2) && correction)?;
                self.correction = range;
            }
            0xC | 0x2C => {
                sure(data.len() > 4 && data.len().is_multiple_of(2))?;
                self.low_crc = Some(u32_at(data, 0));
                self.low = range.start + 4..range.end;
                self.low_in_correction = correction;
                self.low_new = id == 0x2C;
            }
            0xE => return None,
            // What it is not, but may be left out; and the settings, read
            // when the file was opened.
            0x0 | 0x1 | 0xD => {}
            _ => sure(id & OPTIONAL != 0)?,
        }
        Some(())
    }

    /// Whether the encoder left out the lowest bits of 32-bit samples.
    fn low_bits_missing(&self, header: &Header) -> bool {
        let sent = FLOAT_EXCEPTIONS | FLOAT_ZEROS_SENT | FLOAT_SHIFT_SENT | FLOAT_SHIFT_SAME;
        self.low_crc.is_none()
            && ((header.has(INT32) && self.int32[0] > 0) || (header.has(FLOAT) && self.float_flags & sent != 0))
    }

    /// The block's samples, silent if it is damaged.
    fn decode(
        &mut self,
        header: &Header,
        block: &[u8],
        correction: Option<&(Header, Vec<u8>)>,
        samples: &mut Vec<i32>,
    ) {
        let wide = if header.has(MONO) { 1 } else { 2 };
        if header.has(DSD) {
            let coded = if header.has(MONO_DATA) { 1 } else { 2 };
            let piece = Pieces(&block[HEADER..]).flatten().find_map(|(id, data)| (id == 0xE).then_some(data));
            let right = block_is_sound(block)
                && piece.and_then(|p| dsd::decode(p, header.crc, header.frames as usize, coded, samples)).is_some();
            if !right {
                samples.clear();
                samples.resize(header.frames as usize * coded, i32::from(DSD_SILENCE));
            }
            if header.has(FALSE_STEREO) {
                *samples = samples.iter().flat_map(|&s| [s; 2]).collect();
            }
            return;
        }
        samples.clear();
        // The correction's header has the checksum of the original.
        let (header, corrected) = match correction {
            Some((header, block)) => (header, Some(&block[..])),
            None => (header, None),
        };
        samples.resize(header.frames as usize * if header.has(MONO_DATA) { 1 } else { 2 }, 0);
        let right = block_is_sound(block)
            && self.read_block(header, block, corrected)
            && match corrected {
                Some(corrected) => self.unpack_corrected(header, block, corrected, samples),
                None => self.unpack(header, block, samples),
            }
            && self.finish(header, block, corrected, samples);
        if header.has(FALSE_STEREO) {
            let coded = samples.len();
            samples.resize(coded * 2, 0);
            for i in (0..coded).rev() {
                samples[2 * i] = samples[i];
                samples[2 * i + 1] = samples[i];
            }
        }
        if !right {
            samples.fill(0);
        }
        debug_assert_eq!(samples.len(), header.frames as usize * wide);
    }

    /// The loudest a right sample can be: more is a damaged block.
    fn mute_limit(header: &Header, corrected: bool) -> i64 {
        let limit = (1i64 << (header.flags >> 18 & 0x1F)) + 2;
        if header.has(HYBRID) && !corrected { limit * 3 + 128 } else { limit }
    }

    fn unpack(&mut self, header: &Header, block: &[u8], samples: &mut [i32]) -> bool {
        let mono = header.has(MONO_DATA);
        let mut bits = Bits::new(&block[self.main.clone()]);
        let read = if header.has(HYBRID) {
            let coded = if mono { 1 } else { 2 };
            samples.chunks_exact_mut(coded).all(|frame| {
                frame.iter_mut().enumerate().all(|(channel, sample)| {
                    self.word(header, &mut bits, None, channel).map(|(word, _)| *sample = word).is_some()
                })
            })
        } else if mono {
            self.words::<false>(&mut bits, samples).is_some()
        } else {
            self.words::<true>(&mut bits, samples).is_some()
        };
        if !read {
            return false;
        }
        for pass in &mut self.passes {
            if mono { pass.mono(samples) } else { pass.stereo(samples) }
        }
        let limit = Self::mute_limit(header, false);
        let mut crc = u32::MAX;
        if mono {
            for &s in &*samples {
                crc = crc.wrapping_mul(3).wrapping_add(s as u32);
            }
        } else {
            for frame in samples.as_chunks_mut::<2>().0 {
                if header.has(JOINT_STEREO) {
                    frame[1] = frame[1].wrapping_sub(frame[0] >> 1);
                    frame[0] = frame[0].wrapping_add(frame[1]);
                }
                crc = stereo_crc(crc, *frame);
            }
        }
        crc == header.crc && samples.iter().all(|&s| i64::from(s).abs() <= limit)
    }

    /// The lossy samples with what the correction adds: the original.
    fn unpack_corrected(&mut self, header: &Header, block: &[u8], corrected: &[u8], samples: &mut [i32]) -> bool {
        let mono = header.has(MONO_DATA);
        let mut bits = Bits::new(&block[self.main.clone()]);
        // (None where the lossy samples are already the right ones.)
        let mut more = (!self.correction.is_empty()).then(|| Bits::new(&corrected[self.correction.clone()]));
        let limit = Self::mute_limit(header, true);
        let mut crc = u32::MAX;
        let mut passes = std::mem::take(&mut self.passes);
        let mut m = 0;
        let mut right = true;
        for frame in samples.chunks_exact_mut(if mono { 1 } else { 2 }) {
            let Some((mut left, left_more)) = self.word(header, &mut bits, more.as_mut(), 0) else {
                right = false;
                break;
            };
            if mono {
                for pass in &mut passes {
                    left = pass.one(0, m, left);
                }
                let fixed = self.shape(header, 0, left, left.wrapping_add(left_more));
                crc = crc.wrapping_mul(3).wrapping_add(fixed as u32);
                frame[0] = fixed;
            } else {
                let Some((mut other, other_more)) = self.word(header, &mut bits, more.as_mut(), 1) else {
                    right = false;
                    break;
                };
                let joint = |mut a: i32, mut b: i32| {
                    if header.has(JOINT_STEREO) {
                        b = b.wrapping_sub(a >> 1);
                        a = a.wrapping_add(b);
                    }
                    (a, b)
                };
                let mut exact = (left.wrapping_add(left_more), other.wrapping_add(other_more));
                if header.has(CROSS_DECORR) {
                    for pass in &passes {
                        pass.predict_exact(m, &mut exact);
                    }
                }
                for pass in &mut passes {
                    (left, other) = pass.pair(m, left, other);
                }
                if !header.has(CROSS_DECORR) {
                    exact = (left.wrapping_add(left_more), other.wrapping_add(other_more));
                }
                let exact = joint(exact.0, exact.1);
                let (left, other) = joint(left, other);
                let fixed = [self.shape(header, 0, left, exact.0), self.shape(header, 1, other, exact.1)];
                crc = stereo_crc(crc, fixed);
                frame.copy_from_slice(&fixed);
            }
            m = (m + 1) & 7;
        }
        self.passes = passes;
        right && crc == header.crc && samples.iter().all(|&s| i64::from(s).abs() <= limit)
    }

    /// The original sample: `exact`, less the noise shaping that the lossy
    /// one was given.
    fn shape(&mut self, header: &Header, channel: usize, lossy: i32, exact: i32) -> i32 {
        if !header.has(HYBRID_SHAPE) {
            return exact;
        }
        let correction = exact.wrapping_sub(lossy);
        self.shaping[channel] = self.shaping[channel].wrapping_add(self.shaping_delta[channel]);
        let weight = self.shaping[channel] >> 16;
        let error = &mut self.error[channel];
        let mut shaped = apply(weight, *error).wrapping_neg();
        if header.has(NEW_SHAPING) && weight < 0 && shaped != 0 {
            if shaped == *error {
                shaped += if shaped < 0 { 1 } else { -1 };
            }
            *error = shaped.wrapping_sub(correction);
        } else {
            *error = correction.wrapping_neg();
        }
        exact.wrapping_sub(shaped)
    }

    /// The length of a run or of a very long code.
    fn long_count(bits: &mut Bits) -> Option<u32> {
        let ones = bits.ones(32)?;
        Some(if ones < 2 { ones } else { bits.get(ones - 1) | 1 << (ones - 1) })
    }

    /// How many ones there are before the next zero, long codes included.
    #[inline(always)]
    fn ones(bits: &mut Bits) -> Option<u32> {
        bits.load();
        let ones = (!bits.peek()).trailing_zeros();
        if ones < 16 {
            bits.drop(ones + 1);
            return Some(ones);
        }
        Self::many_ones(bits)
    }

    #[cold]
    fn many_ones(bits: &mut Bits) -> Option<u32> {
        // 16 ones and a zero: the count follows. More ones: the end.
        if bits.ones(16)? < 16 {
            return None;
        }
        Some(Self::long_count(bits)?.wrapping_add(16))
    }

    /// Which part of the medians' ranges the next sample is in. Each code
    /// carries half of the next one's.
    #[inline(always)]
    fn part(&mut self, bits: &mut Bits) -> Option<u32> {
        let ones = Self::ones(bits)?;
        let part = (ones >> 1).wrapping_add(u32::from(self.holding_one));
        self.holding_one = ones & 1 != 0;
        self.holding_zero = !self.holding_one;
        Some(part)
    }

    /// Whether the next sample is one of a run of zeros. None: the end.
    #[inline(always)]
    fn in_zeros(&mut self, bits: &mut Bits) -> Option<bool> {
        if self.entropy[0].median[0] >= 2 || self.holding_one || self.entropy[1].median[0] >= 2 {
            return Some(false);
        }
        if self.zeros > 0 {
            self.zeros -= 1;
            return Some(self.zeros > 0);
        }
        self.zeros = Self::long_count(bits)?;
        if self.zeros > 0 {
            self.entropy[0].median = [0; 3];
            self.entropy[1].median = [0; 3];
        }
        Some(self.zeros > 0)
    }

    /// All the coded samples of a lossless block.
    fn words<const STEREO: bool>(&mut self, bits: &mut Bits, samples: &mut [i32]) -> Option<()> {
        for (i, sample) in samples.iter_mut().enumerate() {
            let channel = if STEREO { i & 1 } else { 0 };
            let part = if self.holding_zero {
                self.holding_zero = false;
                0
            } else {
                if self.in_zeros(bits)? {
                    *sample = 0;
                    continue;
                }
                self.part(bits)?
            };
            let (low, more) = self.entropy[channel].range(part);
            let value = low.wrapping_add(code(bits, more));
            *sample = (value ^ (bits.bit() as u32).wrapping_neg()) as i32;
        }
        Some(())
    }

    /// The next coded sample of a lossy block, and what the correction
    /// (`more`) adds to it. None at the end.
    fn word(
        &mut self,
        header: &Header,
        bits: &mut Bits,
        more: Option<&mut Bits>,
        channel: usize,
    ) -> Option<(i32, i32)> {
        let part = if self.holding_zero {
            self.holding_zero = false;
            0
        } else {
            if self.in_zeros(bits)? {
                let entropy = &mut self.entropy[channel];
                entropy.slow_level = entropy.slow_level.wrapping_sub(entropy.slow_level.wrapping_add(128) >> 8);
                return Some((0, 0));
            }
            self.part(bits)?
        };
        if channel == 0 {
            self.update_error_limit(header);
        }
        let entropy = &mut self.entropy[channel];
        let (low, span) = entropy.range(part);
        let mut low = low & 0x7FFF_FFFF;
        let mut high = (low.wrapping_add(span) & 0x7FFF_FFFF).max(low);
        let mut middle = (high + low + 1) >> 1;
        if entropy.error_limit == 0 {
            middle = code(bits, high - low) + low;
        } else {
            while high - low > entropy.error_limit {
                if bits.bit() {
                    low = middle;
                } else {
                    high = middle - 1;
                }
                middle = (high + low + 1) >> 1;
            }
        }
        let negative = bits.bit();
        let mut correction = 0;
        if let Some(more) = more
            && entropy.error_limit > 0
        {
            let value = code(more, high - low) + low;
            correction = (value as i32).wrapping_sub(middle as i32);
            if negative {
                correction = correction.wrapping_neg();
            }
        }
        if header.has(HYBRID_BITRATE) {
            entropy.slow_level = entropy.slow_level.wrapping_sub(entropy.slow_level.wrapping_add(128) >> 8);
            entropy.slow_level = entropy.slow_level.wrapping_add(log2(middle));
        }
        Some((if negative { !middle } else { middle } as i32, correction))
    }

    /// How far from the original the next samples may be, from the bitrate
    /// asked for and how loud it is.
    fn update_error_limit(&mut self, header: &Header) {
        let mono = header.has(MONO_DATA);
        let mut rate = [0i32; 2];
        for ((rate, sum), delta) in rate.iter_mut().zip(&mut self.bitrate).zip(self.bitrate_delta) {
            *sum = sum.wrapping_add(delta);
            *rate = (*sum >> 16) as i32;
        }
        let level = self.entropy.map(|e| (e.slow_level.wrapping_add(128) >> 8) as i32);
        if header.has(HYBRID_BITRATE) && header.has(HYBRID_BALANCE) && !mono {
            let balance = (level[1].wrapping_sub(level[0]).wrapping_add(rate[1]).wrapping_add(1)) >> 1;
            rate = if balance > rate[0] {
                [0, rate[0] * 2]
            } else if balance.wrapping_neg() > rate[0] {
                [rate[0] * 2, 0]
            } else {
                [rate[0] - balance, rate[0] + balance]
            };
        }
        for channel in 0..if mono { 1 } else { 2 } {
            self.entropy[channel].error_limit = if header.has(HYBRID_BITRATE) {
                let over = level[channel].wrapping_sub(rate[channel]);
                if over > -0x100 { exp2s(over + 0x100) as u32 } else { 0 }
            } else {
                exp2s(rate[channel]) as u32
            };
        }
    }

    /// From the predictors' samples to the file's: low bits sent apart,
    /// floating point, clipping of the lossy ones; left-justified.
    fn finish(&mut self, header: &Header, block: &[u8], corrected: Option<&[u8]>, samples: &mut [i32]) -> bool {
        let mut low = self.low_crc.map(|_| {
            let from = if self.low_in_correction { corrected.unwrap_or(block) } else { block };
            let mut bits = Bits::new(&from[self.low.clone()]);
            if self.low_new && header.has(FLOAT) {
                self.float_zeros = bits.get(5);
                self.float_ones = bits.get(5);
            } else if self.low_new {
                self.int32_width = bits.get(5);
            }
            bits
        });
        let crc = if header.has(FLOAT) {
            let crc = self.floats(low.as_mut(), samples);
            if self.float_scale != 0 {
                // (Files made from other than ±1.0 floating point.)
                let scale = 2f32.powi(self.float_scale);
                for s in samples.iter_mut() {
                    *s = (f32::from_bits(*s as u32) * scale).to_bits() as i32;
                }
            }
            crc
        } else {
            self.integers(header, low.as_mut(), corrected.is_some(), samples)
        };
        self.low_crc.is_none_or(|expected| expected == crc)
    }

    fn integers(&self, header: &Header, low: Option<&mut Bits>, corrected: bool, samples: &mut [i32]) -> u32 {
        let lossy = header.has(HYBRID) && !corrected;
        let stored = header.flags & 3;
        let mut shift = header.flags >> 13 & 0x1F;
        let mut crc = u32::MAX;
        if header.has(INT32) {
            let [sent, mut zeros, mut ones, mut same] = self.int32;
            // The low bits that need not be sent.
            let fill = |s: i32, zeros: u32, ones: u32, same: u32| {
                if zeros > 0 {
                    s << zeros
                } else if ones > 0 {
                    (s.wrapping_add(1) << ones).wrapping_sub(1)
                } else if same > 0 {
                    (s.wrapping_add(s & 1) << same).wrapping_sub(s & 1)
                } else {
                    s
                }
            };
            if let Some(low) = low {
                for s in samples.iter_mut() {
                    if sent > 0 {
                        let magnitude = (*s ^ (*s >> 31)) as u32;
                        let width = 32 - magnitude.leading_zeros() + sent;
                        // (Louder samples may have lost some of them.)
                        let lost =
                            if self.int32_width > 0 { width.saturating_sub(self.int32_width).min(sent) } else { 0 };
                        let kept = sent - lost;
                        *s = ((*s << kept) | low.get(kept) as i32) << lost;
                    }
                    *s = fill(*s, zeros, ones, same);
                    crc = crc.wrapping_mul(9).wrapping_add((*s as u32 & 0xFFFF) * 3).wrapping_add(*s as u32 >> 16);
                }
            } else if sent == 0 && zeros + ones + same > 0 {
                while lossy && stored == 3 && shift < 8 {
                    let Some(n) = [&mut zeros, &mut ones, &mut same].into_iter().find(|n| **n > 0) else { break };
                    *n -= 1;
                    shift += 1;
                }
                for s in samples.iter_mut() {
                    *s = fill(*s, zeros, ones, same);
                }
            } else {
                shift += zeros + sent + ones + same;
            }
        }
        let shift = shift & 0x1F;
        if lossy {
            let (min, max) = (i32::MIN >> (24 - 8 * stored) >> shift, i32::MAX >> (24 - 8 * stored) >> shift);
            for s in samples.iter_mut() {
                *s = (*s).clamp(min, max);
            }
        }
        let shift = shift + 24 - 8 * stored;
        if shift > 0 {
            for s in samples.iter_mut() {
                *s = s.checked_shl(shift).unwrap_or(0);
            }
        }
        crc
    }

    /// Samples to the bits of f32, with what integers cannot hold (tiny
    /// values, infinities, the sign of zero) from the low bits.
    fn floats(&self, mut low: Option<&mut Bits>, samples: &mut [i32]) -> u32 {
        let mut crc = u32::MAX;
        for sample in samples.iter_mut() {
            let mut exponent = self.float_exponent;
            let (mut mantissa, mut top, mut sign) = (0u32, 0u32, false);
            if *sample == 0 {
                if let Some(low) = &mut low
                    && self.float_flags & FLOAT_ZEROS_SENT != 0
                {
                    if low.bit() {
                        mantissa = low.get(23);
                        if exponent >= 25 {
                            top = low.get(8);
                        }
                        sign = low.bit();
                    } else if self.float_flags & FLOAT_NEG_ZEROS != 0 {
                        sign = low.bit();
                    }
                }
            } else {
                let value = *sample << self.float_shift;
                sign = value < 0;
                let mut value = value.unsigned_abs();
                if low.is_some() && value == 0x100_0000 {
                    if low.as_mut().is_some_and(|low| low.bit()) {
                        mantissa = low.as_mut().map_or(0, |low| low.get(23));
                    }
                    top = 255;
                } else {
                    let mut shifted = 0u32;
                    if low.is_none() && value >= 0x100_0000 {
                        while value & 0xF00_0000 != 0 {
                            value >>= 1;
                            exponent += 1;
                        }
                    } else if exponent != 0 {
                        while value & 0x80_0000 == 0 {
                            exponent -= 1;
                            if exponent == 0 {
                                break;
                            }
                            shifted += 1;
                            value <<= 1;
                        }
                    }
                    shifted &= 0x1F;
                    if shifted > 0 {
                        let mask = (1u32 << shifted) - 1;
                        if self.float_flags & FLOAT_SHIFT_ONES != 0 {
                            value |= mask;
                        } else if let Some(low) = &mut low {
                            if self.float_flags & FLOAT_SHIFT_SAME != 0 && low.bit() {
                                value |= mask;
                            } else if self.float_flags & FLOAT_SHIFT_SENT != 0 {
                                let mut zeros =
                                    if self.float_ones > 0 { shifted.saturating_sub(self.float_ones) } else { 0 };
                                if self.float_zeros > zeros {
                                    zeros = self.float_zeros.min(shifted);
                                }
                                if shifted > zeros {
                                    value |= low.get(shifted - zeros) << zeros & mask;
                                }
                            }
                        }
                    }
                    mantissa = value & 0x7F_FFFF;
                    top = exponent as u32 & 0xFF;
                }
            }
            crc = crc.wrapping_mul(27).wrapping_add(mantissa * 9).wrapping_add(top * 3).wrapping_add(u32::from(sign));
            *sample = (u32::from(sign) << 31 | top << 23 | mantissa) as i32;
        }
        crc
    }
}

#[inline(always)]
fn stereo_crc(crc: u32, frame: [i32; 2]) -> u32 {
    crc.wrapping_mul(9).wrapping_add((frame[0] as u32).wrapping_mul(3)).wrapping_add(frame[1] as u32)
}

/// A value from 0 to `max`, in as few bits as they need.
#[inline(always)]
fn code(bits: &mut Bits, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    let width = 32 - max.leading_zeros();
    let short = ((1u64 << width) - u64::from(max) - 1) as u32;
    let value = bits.get(width - 1);
    if value >= short { (value << 1).wrapping_sub(short).wrapping_add(u32::from(bits.bit())) } else { value }
}

#[inline(always)]
fn apply(weight: i32, sample: i32) -> i32 {
    ((i64::from(weight) * i64::from(sample) + 512) >> 10) as i32
}

/// Moves a weight towards what would have predicted better.
#[inline(always)]
fn learn(weight: &mut i32, delta: i32, source: i32, result: i32) {
    if source != 0 && result != 0 {
        let sign = (source ^ result) >> 31;
        *weight = weight.wrapping_add((delta ^ sign) - sign);
    }
}

/// The same, never past ±1.
#[inline(always)]
fn learn_clipped(weight: &mut i32, delta: i32, source: i32, result: i32) {
    if source != 0 && result != 0 {
        let sign = (source ^ result) >> 31;
        let moved = (*weight ^ sign).wrapping_add(delta - sign).min(1024);
        *weight = (moved ^ sign).wrapping_sub(sign);
    }
}

/// What the last two samples (the newest first) lead to.
#[inline(always)]
fn line(term: i32, last: i32, before: i32) -> i32 {
    if term & 1 != 0 {
        last.wrapping_mul(2).wrapping_sub(before)
    } else {
        last.wrapping_mul(3).wrapping_sub(before) >> 1
    }
}

impl Pass {
    fn mono(&mut self, samples: &mut [i32]) {
        match self.term {
            17 => self.lines::<17, 1>(samples),
            18 => self.lines::<18, 1>(samples),
            _ => self.back::<1>(samples),
        }
    }

    fn stereo(&mut self, samples: &mut [i32]) {
        match self.term {
            17 => self.lines::<17, 2>(samples),
            18 => self.lines::<18, 2>(samples),
            1.. => self.back::<2>(samples),
            _ => {
                for frame in samples.as_chunks_mut::<2>().0 {
                    let (a, b) = self.pair(0, frame[0], frame[1]);
                    *frame = [a, b];
                }
            }
        }
    }

    fn lines<const TERM: i32, const CHANNELS: usize>(&mut self, samples: &mut [i32]) {
        let delta = self.delta;
        let mut weight = self.weight;
        let mut before = self.before.map(|b| [b[0], b[1]]);
        for frame in samples.as_chunks_mut::<CHANNELS>().0 {
            for c in 0..CHANNELS {
                let guess = line(TERM, before[c][0], before[c][1]);
                let value = apply(weight[c], guess).wrapping_add(frame[c]);
                learn(&mut weight[c], delta, guess, frame[c]);
                before[c] = [value, before[c][0]];
                frame[c] = value;
            }
        }
    }

    fn back<const CHANNELS: usize>(&mut self, samples: &mut [i32]) {
        let term = self.term as usize;
        let delta = self.delta;
        let mut weight = self.weight;
        let frames = samples.as_chunks_mut::<CHANNELS>().0;
        for i in 0..frames.len() {
            let guess: [i32; CHANNELS] =
                if i < term { std::array::from_fn(|c| self.before[c][i]) } else { frames[i - term] };
            let frame = &mut frames[i];
            for c in 0..CHANNELS {
                let value = apply(weight[c], guess[c]).wrapping_add(frame[c]);
                learn(&mut weight[c], delta, guess[c], frame[c]);
                frame[c] = value;
            }
        }
    }

    /// One sample of a channel, for the terms that only look at it; `m`
    /// counts the frames, modulo 8.
    #[inline]
    fn one(&mut self, channel: usize, m: usize, sample: i32) -> i32 {
        let before = &mut self.before[channel];
        let guess = if self.term > 8 { line(self.term, before[0], before[1]) } else { before[m] };
        let value = apply(self.weight[channel], guess).wrapping_add(sample);
        learn(&mut self.weight[channel], self.delta, guess, sample);
        if self.term > 8 {
            before[1] = before[0];
            before[0] = value;
        } else {
            before[(m + self.term as usize) & 7] = value;
        }
        value
    }

    /// One frame of two channels.
    #[inline(always)]
    fn pair(&mut self, m: usize, left: i32, right: i32) -> (i32, i32) {
        let delta = self.delta;
        let [wa, wb] = &mut self.weight;
        let [a, b] = &mut self.before;
        match self.term {
            1.. => (self.one(0, m, left), self.one(1, m, right)),
            -1 => {
                let l = left.wrapping_add(apply(*wa, a[0]));
                learn_clipped(wa, delta, a[0], left);
                let r = right.wrapping_add(apply(*wb, l));
                learn_clipped(wb, delta, l, right);
                a[0] = r;
                (l, r)
            }
            -2 => {
                let r = right.wrapping_add(apply(*wb, b[0]));
                learn_clipped(wb, delta, b[0], right);
                let l = left.wrapping_add(apply(*wa, r));
                learn_clipped(wa, delta, r, left);
                b[0] = l;
                (l, r)
            }
            _ => {
                let r = right.wrapping_add(apply(*wb, b[0]));
                learn_clipped(wb, delta, b[0], right);
                let l = left.wrapping_add(apply(*wa, a[0]));
                learn_clipped(wa, delta, a[0], left);
                a[0] = r;
                b[0] = l;
                (l, r)
            }
        }
    }

    /// Adds to the exact samples what is predicted from the lossy ones.
    fn predict_exact(&self, m: usize, exact: &mut (i32, i32)) {
        let [wa, wb] = self.weight;
        let [a, b] = &self.before;
        let (left, right) = exact;
        match self.term {
            9.. => {
                *left = left.wrapping_add(apply(wa, line(self.term, a[0], a[1])));
                *right = right.wrapping_add(apply(wb, line(self.term, b[0], b[1])));
            }
            1.. => {
                *left = left.wrapping_add(apply(wa, a[m]));
                *right = right.wrapping_add(apply(wb, b[m]));
            }
            -1 => {
                *left = left.wrapping_add(apply(wa, a[0]));
                *right = right.wrapping_add(apply(wb, *left));
            }
            term => {
                *right = right.wrapping_add(apply(wb, b[0]));
                *left = left.wrapping_add(apply(wa, if term == -3 { a[0] } else { *right }));
            }
        }
    }
}

/// log2 of 1 + i/256, in 256ths; and 2^(i/256) - 1.
#[rustfmt::skip]
const LOG2: [u8; 256] = [
      0,   1,   3,   4,   6,   7,   9,  10,  11,  13,  14,  16,  17,  18,  20,  21,
     22,  24,  25,  26,  28,  29,  30,  32,  33,  34,  36,  37,  38,  40,  41,  42,
     44,  45,  46,  47,  49,  50,  51,  52,  54,  55,  56,  57,  59,  60,  61,  62,
     63,  65,  66,  67,  68,  69,  71,  72,  73,  74,  75,  77,  78,  79,  80,  81,
     82,  84,  85,  86,  87,  88,  89,  90,  92,  93,  94,  95,  96,  97,  98,  99,
    100, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 116, 117,
    118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133,
    134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149,
    150, 151, 152, 153, 154, 155, 155, 156, 157, 158, 159, 160, 161, 162, 163, 164,
    165, 166, 167, 168, 169, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 178,
    179, 180, 181, 182, 183, 184, 185, 185, 186, 187, 188, 189, 190, 191, 192, 192,
    193, 194, 195, 196, 197, 198, 198, 199, 200, 201, 202, 203, 203, 204, 205, 206,
    207, 208, 208, 209, 210, 211, 212, 212, 213, 214, 215, 216, 216, 217, 218, 219,
    220, 220, 221, 222, 223, 224, 224, 225, 226, 227, 228, 228, 229, 230, 231, 231,
    232, 233, 234, 234, 235, 236, 237, 238, 238, 239, 240, 241, 241, 242, 243, 244,
    244, 245, 246, 247, 247, 248, 249, 249, 250, 251, 252, 252, 253, 254, 255, 255,
];
#[rustfmt::skip]
const EXP2: [u8; 256] = [
      0,   1,   1,   2,   3,   3,   4,   5,   6,   6,   7,   8,   8,   9,  10,  11,
     11,  12,  13,  14,  14,  15,  16,  16,  17,  18,  19,  19,  20,  21,  22,  22,
     23,  24,  25,  25,  26,  27,  28,  29,  29,  30,  31,  32,  32,  33,  34,  35,
     36,  36,  37,  38,  39,  40,  40,  41,  42,  43,  44,  44,  45,  46,  47,  48,
     48,  49,  50,  51,  52,  53,  53,  54,  55,  56,  57,  58,  58,  59,  60,  61,
     62,  63,  64,  65,  65,  66,  67,  68,  69,  70,  71,  72,  72,  73,  74,  75,
     76,  77,  78,  79,  80,  81,  81,  82,  83,  84,  85,  86,  87,  88,  89,  90,
     91,  92,  93,  94,  94,  95,  96,  97,  98,  99, 100, 101, 102, 103, 104, 105,
    106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121,
    122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 135, 136, 137, 138,
    139, 140, 141, 142, 143, 144, 145, 146, 147, 149, 150, 151, 152, 153, 154, 155,
    156, 157, 159, 160, 161, 162, 163, 164, 165, 166, 168, 169, 170, 171, 172, 173,
    175, 176, 177, 178, 179, 180, 182, 183, 184, 185, 186, 188, 189, 190, 191, 192,
    194, 195, 196, 197, 198, 200, 201, 202, 203, 205, 206, 207, 208, 210, 211, 212,
    214, 215, 216, 217, 219, 220, 221, 222, 224, 225, 226, 228, 229, 230, 232, 233,
    234, 236, 237, 238, 240, 241, 242, 244, 245, 246, 248, 249, 250, 252, 253, 255,
];

/// The logarithm the encoder keeps large numbers as, with 8 bits after the
/// point.
fn log2(value: u32) -> u32 {
    let value = value.wrapping_add(value >> 9);
    let width = 32 - value.leading_zeros();
    let top = if width < 9 { value << (9 - width) } else { value >> (width - 9) };
    (width << 8) + u32::from(LOG2[top as usize & 0xFF])
}

/// The number back from its logarithm, both signed.
fn exp2s(log: i32) -> i32 {
    if log < 0 {
        return exp2s(-log).wrapping_neg();
    }
    let value = u32::from(EXP2[log as usize & 0xFF]) | 0x100;
    let width = log >> 8;
    (if width <= 9 { value >> (9 - width) } else { value << ((width - 9) & 0x1F) }) as i32
}
