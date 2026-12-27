//! MPEG audio, ADTS, AC-3 and DTS: no container, one frame after another,
//! each saying how long it is. Nothing says where frame number so-and-so is,
//! and there may be anything between two of them (tags, damage, a cut).
//!
//! The frames are numbered by going from one to the next, and what was
//! walked is remembered, so a seek lands on the same frame as playing up to
//! it. A file of constant bit rate needs no walking: its frames are where
//! they have to be, which is checked in several places first.
//!
//! AC-3 and DTS also come dressed as the sound of a CD or a WAV, for a
//! receiver to take them out: each frame fills the time it lasts, after a
//! preamble or before some padding.

use sonkore_lossless::Result;
use sonkore_mp3::{Decoder, Header, Tag};

use crate::codec::{self, Made};
use crate::invalid;
use crate::reader::{Bytes, Reader};
use crate::track::{Found, Packet, Packets, Place};

/// How far the first frame is looked for.
const SEARCH: u64 = 4 << 20;
/// Bytes that hold any header, and those of one of MPEG audio.
const HEAD: usize = 24;
const SHORT: usize = 8;
/// One frame in so many is remembered.
const MARKS: u64 = 64;
/// The longest frame of MPEG audio.
const LONGEST: usize = 8191;
/// The first byte of any frame.
const STARTS: [u8; 7] = [0xff, 0x0b, 0x77, 0x7f, 0xfe, 0x1f, 0x64];
/// The furthest that frames dressed as sound are from each other.
const APART: u64 = 1 << 16;
/// How much of a WAV is looked into for them, besides silence at its start.
const DRESSED: u64 = 1 << 16;
const SILENCE: u64 = 1 << 20;
/// The blocks that AC-3 is counted in.
const BLOCK: u64 = 256;

/// What all the frames of the file have in common.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// `free`: the bytes of a frame, less its padding, where the header does
    /// not say them.
    Mpeg {
        first: Header,
        free: usize,
    },
    Adts {
        config: [u8; 2],
    },
    /// `every`: the bytes from one to the next, if they are dressed as sound.
    Ac3 {
        rate: u32,
        enhanced: bool,
        swapped: bool,
        every: u64,
    },
    Dts {
        /// 0 for extensions with no core.
        rate: u32,
        packing: sonkore_dts::Packing,
        every: u64,
    },
}

/// A frame's bytes up to the next one, those that are for the decoder, and
/// how many units of sound it holds (packets of AAC, blocks of AC-3).
#[derive(Clone, Copy)]
struct Size {
    len: u64,
    data: u64,
    units: u64,
}

impl Kind {
    /// The kind of a frame that starts like this, whatever its length.
    fn of(head: &[u8]) -> Option<Kind> {
        if let Some(first) = Header::parse(head) {
            return Some(Kind::Mpeg { first, free: 0 });
        }
        if let Some(header) = sonkore_ac3::Header::parse(head).filter(|h| h.starts()) {
            let sonkore_ac3::Header { rate, enhanced, swapped, .. } = header;
            return Some(Kind::Ac3 { rate, enhanced, swapped, every: 0 });
        }
        if let Some(header) = sonkore_dts::Header::parse(head) {
            let rate = if header.extension { 0 } else { header.rate };
            return Some(Kind::Dts { rate, packing: header.packing, every: 0 });
        }
        let header = sonkore_aac::adts::header(head).ok()?;
        Some(Kind::Adts { config: header.config })
    }

    /// The frame at `at`; none if there is not another one of this file.
    fn size(&self, reader: &mut Reader, at: u64) -> Result<Option<Size>> {
        let head = reader.get(at, HEAD)?;
        let short = &head[..head.len().min(SHORT)];
        let (data, units, every) = match *self {
            Kind::Mpeg { first, free } => {
                let alike = |h: &Header| (h.layer, h.version, h.rate, h.bitrate.is_none());
                let Some(header) = Header::parse(short).filter(|h| alike(h) == alike(&first)) else { return Ok(None) };
                (header.len.unwrap_or(free + header.padding) as u64, 1, 0)
            }
            Kind::Adts { config } => {
                let Some(header) = sonkore_aac::adts::header(short).ok().filter(|h| h.config == config) else {
                    return Ok(None);
                };
                (header.frame as u64, header.blocks as u64, 0)
            }
            Kind::Ac3 { rate, enhanced, swapped, every } => {
                let alike = |h: &sonkore_ac3::Header| (h.rate, h.enhanced, h.swapped) == (rate, enhanced, swapped);
                let first = sonkore_ac3::Header::parse(head).filter(|h| h.starts() && alike(h));
                let Some(first) = first else { return Ok(None) };
                let mut len = first.len as u64;
                // Those that lean on it.
                while let Some(more) = sonkore_ac3::Header::parse(reader.get(at + len, HEAD)?)
                    && !more.starts()
                {
                    len += more.len.max(1) as u64;
                }
                (len, first.frames as u64 / BLOCK, every)
            }
            Kind::Dts { rate, packing, every } => {
                let alike = |h: &sonkore_dts::Header| {
                    h.packing == packing && if h.extension { rate == 0 } else { h.rate == rate }
                };
                let Some(first) = sonkore_dts::Header::parse(head).filter(alike) else { return Ok(None) };
                let mut len = first.len as u64;
                // Extensions, that start at a multiple of 4 bytes; and so may
                // the next frame.
                let whole = len.next_multiple_of(4);
                while rate > 0
                    && let from = len.next_multiple_of(4)
                    && let Some(more) = sonkore_dts::Header::parse(reader.get(at + from, HEAD)?)
                    && more.extension
                {
                    len = from + more.len.max(1) as u64;
                }
                if len < whole && every == 0 && reader.get(at + len, 1)?.first() == Some(&0) {
                    return Ok(Some(Size { len: whole, data: len, units: 1 }));
                }
                (len, 1, every)
            }
        };
        let len = if every > 0 { every } else { data };
        Ok((data > 4 && data <= len).then_some(Size { len, data, units }))
    }

    /// The same, dressed as sound.
    fn dressed(self, wide: u64) -> Kind {
        match self {
            Kind::Ac3 { rate, enhanced, swapped, .. } => Kind::Ac3 { rate, enhanced, swapped, every: wide },
            Kind::Dts { rate, packing, .. } => Kind::Dts { rate, packing, every: wide },
            other => other,
        }
    }
}

/// Frames all of one bit rate: number `n` is `n * bytes / parts` bytes after
/// the first, give or take what the encoder rounds.
#[derive(Clone, Copy)]
struct Constant {
    bytes: u64,
    parts: u64,
    /// The units of each one.
    units: u64,
    /// What a frame's length is a multiple of.
    slot: u64,
}

struct Frames {
    reader: Reader,
    kind: Kind,
    /// Where the first one is, and where there are no more.
    first: u64,
    end: u64,
    constant: Option<Constant>,
    /// Some of the spots walked by, in order.
    marks: Vec<Spot>,
    spot: Spot,
    /// Samples of a unit.
    unit: u64,
    lead: u64,
    length: u64,
}

/// Between two frames.
#[derive(Clone, Copy, Default)]
struct Spot {
    /// The next one's: the units before it, and where it is.
    number: u64,
    at: u64,
    /// The bytes and the units of the one before.
    last: u64,
    units: u64,
}

/// A frame that was walked past.
struct Step {
    number: u64,
    at: u64,
    /// The bytes for the decoder.
    data: u64,
    /// Something was missing before it.
    apart: bool,
}

/// What a file says to leave out of its sound: the frames before it, and how
/// many there are in it.
pub struct Trim {
    pub delay: u64,
    pub frames: u64,
}

/// All of a file, or of the part of one that has sound.
pub fn open(reader: Reader, start: u64, end: u64) -> Result<Found> {
    open_trimmed(reader, start, end, None)
}

pub fn open_trimmed(mut reader: Reader, start: u64, end: u64, trim: Option<Trim>) -> Result<Found> {
    let end = end.min(reader.length());
    let end = before_tags(&mut reader, start, end)?;
    let Some((at, kind)) = first(&mut reader, start, end)? else { return invalid("not a known sound file") };
    open_kind(reader, kind, at, end, trim)
}

/// AC-3 or DTS dressed as the sound of a CD, if that is what it is.
pub fn open_dressed(mut reader: Reader, start: u64, end: u64) -> Result<std::result::Result<Found, Reader>> {
    let mut at = start;
    let quiet = end.min(start + SILENCE);
    while at < quiet {
        let piece = reader.get(at, 1024)?;
        match piece.iter().position(|&b| b != 0) {
            Some(skip) => {
                at += skip as u64;
                break;
            }
            None => at += 1024,
        }
    }
    let last = end.min(at + DRESSED);
    while let Some(place) = candidate(&mut reader, at, last)? {
        if let Some(kind @ (Kind::Ac3 { .. } | Kind::Dts { .. })) = Kind::of(reader.get(place, HEAD)?)
            && let Some(kind) = settle(&mut reader, kind, place, end)?
        {
            return open_kind(reader, kind, place, end, None).map(Ok);
        }
        at = place + 1;
    }
    Ok(Err(reader))
}

fn open_kind(reader: Reader, kind: Kind, at: u64, end: u64, trim: Option<Trim>) -> Result<Found> {
    let mut frames = Frames {
        reader,
        kind,
        first: at,
        end,
        constant: None,
        marks: Vec::new(),
        spot: Spot::default(),
        unit: 0,
        lead: 0,
        length: 0,
    };
    frames.rewind();
    let len = frames.kind.size(&mut frames.reader, at)?.map_or(0, |s| s.len);
    let (mut delay, mut padding, mut said, mut tagged) = (0, 0, None, None);
    let made = match kind {
        Kind::Mpeg { first, .. } => {
            let tag = Tag::parse(frames.reader.get(at, len as usize)?);
            if let Some(tag) = tag {
                // It is not sound: the file starts after it.
                frames.first += len;
                if let (Some(before), Some(after)) = (tag.delay, tag.padding) {
                    (delay, padding) = (u64::from(before), u64::from(after));
                    frames.lead = delay + u64::from(Decoder::DELAY);
                }
                // What it says counts unless the file was cut, or joined to
                // another.
                let bytes = u64::from(tag.bytes.unwrap_or(0));
                let whole = bytes..=bytes + LONGEST as u64;
                tagged = tag.frames.map(u64::from).filter(|&n| n > 0);
                said = tagged.filter(|_| whole.contains(&(end - at)));
            }
            codec::mpeg(first.layer, first.rate, first.channels)?
        }
        Kind::Adts { config } => {
            let packets = frames.few(codec::FIRST)?;
            codec::adts(&config, &packets)?
        }
        Kind::Ac3 { .. } => {
            let packets = frames.few(codec::FIRST)?;
            Made { unit: Some(BLOCK), ..codec::ac3(&packets)? }
        }
        Kind::Dts { .. } => {
            let packets = frames.few(codec::FIRST)?;
            codec::dts(&packets)?
        }
    };
    if let Some(trim) = &trim {
        delay = trim.delay;
        frames.lead = delay;
    }
    frames.unit = made.unit.unwrap_or(1);
    frames.rewind();
    frames.constant = frames.constant()?;
    let counted = match frames.constant {
        Some(constant) => constant.count(end - frames.first) * constant.units,
        None => match said {
            Some(said) => said,
            None => {
                while frames.step()?.is_some() {}
                frames.spot.number
            }
        },
    };
    frames.rewind();
    // (The tag's padding is that of the last frame it counts.)
    let whole = tagged.is_none_or(|frames| frames == counted);
    let cut = if whole { delay + padding } else { frames.lead };
    frames.length = (counted * frames.unit).saturating_sub(cut);
    if let Some(trim) = trim {
        frames.length = frames.length.min(trim.frames);
    }
    let mut info = made.info;
    info.frames = Some(frames.length);
    Ok(Found { info, codec: made.codec, packets: Box::new(frames) })
}

/// Where the sound ends: before the tags that programs leave at the end.
fn before_tags(reader: &mut Reader, start: u64, mut end: u64) -> Result<u64> {
    if end >= start + 128 && reader.get(end - 128, 3)? == b"TAG" {
        end -= 128;
    }
    if end >= start + 32 {
        let foot = reader.get(end - 32, 32)?;
        if foot.starts_with(b"APETAGEX") {
            let size = u64::from(foot.le32(12).unwrap_or(0));
            let head = if foot.le32(20).unwrap_or(0) >> 31 != 0 { 32 } else { 0 };
            end = end.saturating_sub(size + head).max(start);
        }
    }
    Ok(end)
}

/// The bytes of a tag in the middle of the sound: files joined together.
fn tag_len(head: &[u8]) -> Option<u64> {
    if head.starts_with(b"ID3") {
        let size = head.get(6..10)?;
        let long = size.iter().fold(0u64, |n, &b| n << 7 | u64::from(b & 0x7f));
        return Some(10 + long + if head.get(5)? & 0x10 != 0 { 10 } else { 0 });
    }
    if head.starts_with(b"APETAGEX") {
        return Some(32 + u64::from(head.le32(12)?));
    }
    head.starts_with(b"TAG").then_some(128)
}

/// The next byte that a frame may start with.
fn candidate(reader: &mut Reader, mut at: u64, end: u64) -> Result<Option<u64>> {
    while at + 4 <= end {
        let piece = reader.get(at, 1024)?;
        match piece.iter().position(|b| STARTS.contains(b)) {
            Some(skip) => return Ok(Some(at + skip as u64).filter(|at| at + 4 <= end)),
            None => at += 1024,
        }
    }
    Ok(None)
}

/// The first frame: one followed by others like it.
fn first(reader: &mut Reader, start: u64, end: u64) -> Result<Option<(u64, Kind)>> {
    let mut at = start;
    while let Some(place) = candidate(reader, at, end.min(start + SEARCH))? {
        if let Some(kind) = Kind::of(reader.get(place, HEAD)?)
            && let Some(kind) = settle(reader, kind, place, end)?
        {
            return Ok(Some((place, kind)));
        }
        at = place + 1;
    }
    Ok(None)
}

/// The kind, with all that the frames after the first one tell, if there are
/// some.
fn settle(reader: &mut Reader, kind: Kind, at: u64, end: u64) -> Result<Option<Kind>> {
    let kind = match kind {
        Kind::Mpeg { first: Header { len: None, .. }, .. } => free(reader, at, end, kind)?,
        _ => kind,
    };
    if chain(reader, &kind, at, end, 4)? {
        return Ok(Some(kind));
    }
    if !matches!(kind, Kind::Ac3 { .. } | Kind::Dts { .. }) {
        return Ok(None);
    }
    let Some(size) = kind.size(reader, at)? else { return Ok(None) };
    // The first one after it, and then all at the same distance.
    let mut next = at + size.data;
    while let Some(place) = candidate(reader, next, end.min(at + APART + HEAD as u64))? {
        if kind.size(reader, place)?.is_some() {
            let kind = kind.dressed(place - at);
            return Ok(chain(reader, &kind, at, end, 4)?.then_some(kind));
        }
        next = place + 1;
    }
    Ok(None)
}

/// The length of a free format frame: up to the next one like it.
fn free(reader: &mut Reader, at: u64, end: u64, kind: Kind) -> Result<Kind> {
    let Kind::Mpeg { first, .. } = kind else { return Ok(kind) };
    for len in 24..LONGEST {
        if at + len as u64 + 4 > end {
            break;
        }
        if reader.get(at + len as u64, 1)? != [0xff] {
            continue;
        }
        let kind = Kind::Mpeg { first, free: len - first.padding };
        if chain(reader, &kind, at, end, 3)? {
            return Ok(kind);
        }
    }
    Ok(kind)
}

/// Whether `count` frames follow one another from `at`, or fewer up to the
/// end of the file.
fn chain(reader: &mut Reader, kind: &Kind, mut at: u64, end: u64, count: usize) -> Result<bool> {
    // (Any sound may have a couple by chance.)
    let least = if matches!(kind, Kind::Ac3 { every: 1.., .. } | Kind::Dts { every: 1.., .. }) { 3 } else { 1 };
    for done in 0..count {
        if at + 4 > end {
            return Ok(done >= least);
        }
        match kind.size(reader, at)? {
            Some(size) => at += size.len,
            None => return Ok(false),
        }
        // The last one, cut.
        if at > end {
            return Ok(done >= least);
        }
    }
    Ok(true)
}

impl Frames {
    fn rewind(&mut self) {
        self.spot = Spot { at: self.first, ..Spot::default() };
    }

    /// The first frames, for a decoder to look into.
    fn few(&mut self, count: usize) -> Result<Vec<Vec<u8>>> {
        let mut all = Vec::new();
        while all.len() < count
            && let Some(step) = self.step()?
        {
            all.push(self.reader.get(step.at, step.data as usize)?.to_vec());
        }
        Ok(all)
    }

    /// Past the next frame.
    fn step(&mut self) -> Result<Option<Step>> {
        let mut apart = false;
        loop {
            let Spot { number, at, last, units } = self.spot;
            if at + 4 > self.end {
                return Ok(None);
            }
            if let Some(size) = self.kind.size(&mut self.reader, at)? {
                if at + size.data > self.end {
                    return Ok(None);
                }
                if number >= self.marks.last().map_or(0, |mark| mark.number + MARKS) {
                    self.marks.push(self.spot);
                }
                self.spot = Spot { number: number + size.units, at: at + size.len, last: size.len, units: size.units };
                return Ok(Some(Step { number, at, data: size.data, apart }));
            }
            if let Some(len) = tag_len(self.reader.get(at, 16)?) {
                self.spot.at += len;
                continue;
            }
            let Some(next) = self.next_after(at + 1)? else { return Ok(None) };
            // What cannot be read lasts as long as frames of its size.
            self.spot.number += (next - at + last / 2).checked_div(last).unwrap_or(0) * units;
            self.spot.at = next;
            apart = true;
        }
    }

    /// Where frames start again.
    fn next_after(&mut self, mut at: u64) -> Result<Option<u64>> {
        while let Some(place) = candidate(&mut self.reader, at, self.end)? {
            if chain(&mut self.reader, &self.kind, place, self.end, 3)? {
                return Ok(Some(place));
            }
            at = place + 1;
        }
        Ok(None)
    }

    /// Whether every frame is as long as the first: looked at all over the
    /// file. A short one is walked instead.
    fn constant(&mut self) -> Result<Option<Constant>> {
        let head = self.reader.get(self.first, HEAD)?;
        let constant = match self.kind {
            // (The tag's frame may be of another bit rate.)
            Kind::Mpeg { first, .. } => {
                let Some(header) = Header::parse(head) else { return Ok(None) };
                let Some(bitrate) = header.bitrate else { return Ok(None) };
                Constant {
                    bytes: header.frames as u64 * u64::from(bitrate),
                    parts: 8 * u64::from(header.rate),
                    units: 1,
                    slot: if first.layer == 1 { 4 } else { 1 },
                }
            }
            Kind::Adts { .. } => return Ok(None),
            // (At 44.1 kHz some frames have a word more.)
            Kind::Ac3 { rate, enhanced: false, every: 0, .. } => {
                let Some(header) = sonkore_ac3::Header::parse(head) else { return Ok(None) };
                let units = header.frames as u64 / BLOCK;
                Constant {
                    bytes: header.frames as u64 * u64::from(header.bit_rate),
                    parts: 8 * u64::from(rate),
                    units,
                    slot: 2,
                }
            }
            Kind::Ac3 { .. } | Kind::Dts { .. } => {
                let Some(size) = self.kind.size(&mut self.reader, self.first)? else { return Ok(None) };
                Constant { bytes: size.len, parts: 1, units: size.units, slot: 1 }
            }
        };
        if constant.bytes == 0 || constant.units == 0 {
            return Ok(None);
        }
        let count = constant.count(self.end - self.first);
        if count < 256 {
            return Ok(None);
        }
        for part in 1..=12 {
            // The last one too: it has to end where the file does.
            let number = if part == 12 { count - 1 } else { count * part / 12 };
            if self.find(&constant, number)?.is_none() {
                return Ok(None);
            }
        }
        Ok(Some(constant))
    }

    /// Where frame `number` is, if it is where it should be.
    fn find(&mut self, constant: &Constant, number: u64) -> Result<Option<u64>> {
        let exact = self.first + number * constant.bytes / constant.parts;
        let exact = exact - (exact - self.first) % constant.slot;
        for at in [exact, exact.saturating_sub(constant.slot), exact + constant.slot] {
            let Some(size) = self.kind.size(&mut self.reader, at)? else { continue };
            let head = self.reader.get(at, HEAD)?;
            let same = |frames: usize, rate: u32, bitrate: u32| {
                frames as u64 * u64::from(bitrate) == constant.bytes && 8 * u64::from(rate) == constant.parts
            };
            let same = match self.kind {
                Kind::Mpeg { .. } => Header::parse(head)
                    .is_some_and(|h| h.bitrate.is_some_and(|bitrate| same(h.frames, h.rate, bitrate))),
                Kind::Ac3 { enhanced: false, every: 0, .. } => {
                    sonkore_ac3::Header::parse(head).is_some_and(|h| same(h.frames, h.rate, h.bit_rate))
                }
                _ => size.len == constant.bytes && size.units == constant.units,
            };
            let next = at + size.len;
            if same
                && (next + 4 > self.end && at + size.data <= self.end
                    || self.kind.size(&mut self.reader, next)?.is_some())
            {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }
}

impl Constant {
    /// The frames in so many bytes.
    fn count(&self, bytes: u64) -> u64 {
        (bytes + self.slot) * self.parts / self.bytes
    }
}

impl Packets for Frames {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        let Some(step) = self.step()? else { return Ok(None) };
        data.extend_from_slice(self.reader.get(step.at, step.data as usize)?);
        let place = Place::Start((step.number * self.unit) as i64 - self.lead as i64);
        let mut packet = Packet::at(place, 0..self.length as i64);
        packet.apart = step.apart;
        Ok(Some(packet))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let number = (frame + self.lead as i64).max(0) as u64 / self.unit;
        if let Some(constant) = self.constant
            && let Some(at) = self.find(&constant, number / constant.units)?
        {
            let last = constant.bytes / constant.parts;
            let number = number - number % constant.units;
            self.spot = Spot { number, at, last, units: constant.units };
            return Ok(());
        }
        let known = self.marks.partition_point(|mark| mark.number <= number);
        self.rewind();
        if let Some(&mark) = self.marks[..known].last() {
            self.spot = mark;
        }
        loop {
            let before = self.spot;
            if before.number >= number {
                return Ok(());
            }
            match self.step()? {
                // (Several units in a frame: it is the one before.)
                Some(_) if self.spot.number > number => {
                    self.spot = before;
                    return Ok(());
                }
                Some(_) => {}
                None => return Ok(()),
            }
        }
    }
}
