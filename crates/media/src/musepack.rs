//! Musepack files. Those of SV7 are frames one after another, with no whole
//! bytes between them; those of SV8, packets with a name and a size.

use std::ops::Range;

use sonkore_lossless::Result;
use sonkore_musepack::{Config, DELAY, Decoder, FRAME, Frame, Scales, Version};

use crate::codec::floats;
use crate::reader::{Bytes, Reader};
use crate::track::{Codec, Found, Packet, Packets, Place, Samples};
use crate::{Error, Info, invalid};

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let head = reader.get(start, 4)?;
    match head {
        [b'M', b'P', b'+', version] if version & 15 == 7 => open7(reader, start),
        b"MPCK" => open8(reader, start),
        _ => Err(Error::Unsupported("an old version of Musepack".into())),
    }
}

fn found(config: Config, frames: u64, packets: Box<dyn Packets>) -> Found {
    let info = Info {
        codec: "MPC",
        rate: config.rate,
        channels: config.channels,
        bits: 0,
        float: true,
        lossless: false,
        frames: Some(frames),
    };
    Found { info, codec: Box::new(Musepack(Decoder::new(config))), packets }
}

fn wrong(e: sonkore_musepack::Error) -> Error {
    Error::Invalid(format!("damaged Musepack: {e}"))
}

struct Musepack(Decoder);

/// What the packets have before their data: where in the first byte a frame
/// starts and its bits (SV7), or how many frames there are (SV8).
const HEAD: usize = 5;

impl Codec for Musepack {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let frames = self.frames(packet);
        let Some((&[skip, a, b, c, d], data)) = packet.split_first_chunk::<HEAD>() else { return 0 };
        let number = u32::from_le_bytes([a, b, c, d]) as usize;
        let config = *self.0.config();
        floats(out, config.channels, frames, |out| {
            match config.version {
                Version::Seven => self.0.frame(&Frame { data, skip: skip.into(), len: number }, out),
                Version::Eight(_) => self.0.packet(data, number, out),
            }
            .ok()
            .map(|()| frames)
        })
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        match self.0.config().version {
            Version::Seven => FRAME,
            Version::Eight(_) => FRAME * packet.le32(1).unwrap_or(0) as usize,
        }
    }

    fn preroll(&self) -> u64 {
        // What the filter bank keeps of the sound before.
        DELAY as u64
    }

    fn reset(&mut self) {
        self.0.reset(Scales::default());
    }
}

/// A frame of SV7, by the bits of the file, each word of 32 the other way
/// round.
struct Frames {
    reader: Reader,
    config: Config,
    /// Where the header starts.
    start: u64,
    /// How many frames the header counts. One more may follow, with the end
    /// of what the filter bank delays.
    counted: u64,
    length: i64,
    /// Every so many frames, where one starts and the scales before it.
    marks: Vec<(u64, Scales)>,
    number: u64,
    /// The bit where the next frame starts, from the start of the header.
    at: u64,
    scales: Scales,
    /// The next packet is not the one after the last.
    moved: bool,
}

const MARKS: u64 = 64;
/// The first frame's place: after the header, in bits.
const FIRST: u64 = 25 * 8;

fn open7(mut reader: Reader, start: u64) -> Result<Found> {
    let head = reader.exact(start, 28)?;
    let word = |at| head.le32(at).unwrap_or(0);
    let config = Config::seven(word(8)).map_err(wrong)?;
    let said = u64::from(word(4));
    // How much of the last frame is sound, if the encoder took care of it.
    let end = word(20);
    let last = (end >> 31 != 0).then_some(u64::from(end >> 20 & 0x7ff));
    let mut frames = Frames {
        reader,
        config,
        start,
        counted: u64::MAX,
        length: 0,
        marks: Vec::new(),
        number: 0,
        at: FIRST,
        scales: Scales::default(),
        moved: false,
    };
    frames.counted = if said > 0 {
        said
    } else {
        // Written to where the header could not be completed.
        while frames.step()?.is_some() {}
        let count = frames.number;
        frames.rewind(0);
        count
    };
    let whole = frames.counted * FRAME as u64;
    let length = match last {
        Some(0) => whole,
        Some(last) => (whole + last).saturating_sub(FRAME as u64),
        None => whole.saturating_sub(DELAY as u64),
    };
    frames.length = length as i64;
    frames.moved = false;
    Ok(found(config, length, Box::new(frames)))
}

/// A frame's bits, from the start of the header.
type Bits = Range<u64>;

impl Frames {
    /// The bits of the file in order, by whole words.
    fn words(&mut self, bits: &Bits) -> Result<Option<Vec<u8>>> {
        let (from, to) = (bits.start / 32, bits.end.div_ceil(32));
        let wanted = ((to - from) * 4) as usize;
        let mut words = self.reader.get(self.start + from * 4, wanted)?.to_vec();
        // (The last word may be cut where the bits that matter end.)
        if words.len() + 3 < wanted {
            return Ok(None);
        }
        words.resize(wanted, 0);
        words.as_chunks_mut::<4>().0.iter_mut().for_each(|word| word.reverse());
        Ok(Some(words))
    }

    /// Past the next frame: its bits, and the words that have them.
    fn step(&mut self) -> Result<Option<(Bits, Vec<u8>)>> {
        // (The number of samples of the last one comes after it.)
        let head = self.at + if self.number == self.counted { 11 } else { 0 };
        if self.number > self.counted {
            return Ok(None);
        }
        let Some(words) = self.words(&(head..head + 20))? else { return Ok(None) };
        let word = words.iter().take(8).fold(0u64, |w, &b| w << 8 | u64::from(b)) << (8 * (8 - words.len().min(8)));
        let len = word << (head % 32) >> 44;
        let bits = head + 20..head + 20 + len;
        if len == 0 {
            return Ok(None);
        }
        let Some(data) = self.words(&bits)? else { return Ok(None) };
        if self.number >= self.marks.len() as u64 * MARKS {
            self.marks.push((self.at, self.scales));
        }
        let frame = Frame { data: &data, skip: (bits.start % 32) as usize, len: len as usize };
        self.scales.follow(&self.config, &frame);
        self.number += 1;
        self.at = bits.end;
        Ok(Some((bits, data)))
    }

    /// To the last known place that is not after a frame.
    fn rewind(&mut self, number: u64) {
        let known = (number / MARKS).min((self.marks.len() as u64).saturating_sub(1));
        (self.at, self.scales) = self.marks.get(known as usize).copied().unwrap_or((FIRST, Scales::default()));
        self.number = known * MARKS;
        self.moved = true;
    }
}

impl Packets for Frames {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        let (number, scales) = (self.number, self.scales);
        let Some((bits, words)) = self.step()? else { return Ok(None) };
        data.push((bits.start % 32) as u8);
        data.extend(((bits.end - bits.start) as u32).to_le_bytes());
        data.extend(words);
        let place = Place::Start((number * FRAME as u64) as i64 - DELAY as i64);
        let mut packet = Packet::at(place, 0..self.length);
        if std::mem::take(&mut self.moved) {
            let mut decoder = Decoder::new(self.config);
            decoder.reset(scales);
            packet.codec = Some(Box::new(Musepack(decoder)));
        }
        Ok(Some(packet))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let number = (frame + DELAY as i64).max(0) as u64 / FRAME as u64;
        self.rewind(number);
        while self.number < number && self.step()?.is_some() {}
        Ok(())
    }
}

struct Chunks {
    reader: Reader,
    config: Config,
    /// The first packet of sound.
    first: u64,
    /// Frames of the codec in all, and before the first one heard.
    counted: u64,
    lead: i64,
    length: i64,
    /// Where some packets of sound are: one in so many, in order.
    marks: Vec<u64>,
    every: u64,
    number: u64,
    at: u64,
}

/// A chunk's name, where its body starts and where it ends.
struct Chunk {
    name: [u8; 2],
    body: u64,
    end: u64,
}

/// A number in bytes of 7 bits, the highest first.
fn varlen(data: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (i, &byte) in data.iter().take(9).enumerate() {
        value = value << 7 | u64::from(byte & 127);
        if byte & 128 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

fn chunk(reader: &mut Reader, at: u64) -> Result<Option<Chunk>> {
    let head = reader.get(at, 11)?;
    let Some((&[a, b], rest)) = head.split_first_chunk::<2>() else { return Ok(None) };
    let Some((size, len)) = varlen(rest) else { return Ok(None) };
    let head = 2 + len as u64;
    let named = a.is_ascii_uppercase() && b.is_ascii_uppercase();
    Ok((named && size >= head).then(|| Chunk { name: [a, b], body: at + head, end: at.saturating_add(size) }))
}

fn open8(mut reader: Reader, start: u64) -> Result<Found> {
    let mut at = start + 4;
    let mut header = None;
    let mut table = None;
    let first = loop {
        let Some(chunk) = chunk(&mut reader, at)? else { return invalid("a Musepack file with no sound") };
        match &chunk.name {
            b"SH" => header = Some(reader.get(chunk.body, 32.min((chunk.end - chunk.body) as usize))?.to_vec()),
            b"SO" => table = varlen(reader.get(chunk.body, 9)?).map(|(offset, _)| at.saturating_add(offset)),
            b"AP" => break at,
            b"SE" => return invalid("a Musepack file with no sound"),
            _ => {}
        }
        at = chunk.end;
    };
    let Some(header) = header else { return invalid("a Musepack file with no header") };
    // A checksum, the version, the samples and those of silence before them.
    let parse = || {
        let (version, rest) = header.get(4..)?.split_first()?;
        let (samples, a) = varlen(rest)?;
        let (silence, b) = varlen(&rest[a..])?;
        Some((*version, samples, silence, *rest[a + b..].first_chunk::<2>()?))
    };
    let Some((version, samples, silence, bytes)) = parse() else { return invalid("a damaged Musepack header") };
    if version != 8 {
        return Err(Error::Unsupported(format!("version {version} of Musepack")));
    }
    let config = Config::eight(bytes).map_err(wrong)?;
    let unit = config.unit() as u64;
    let mut chunks = Chunks {
        reader,
        config,
        first,
        counted: u64::MAX,
        lead: 0,
        length: 0,
        marks: Vec::new(),
        every: 1,
        number: 0,
        at: first,
    };
    let most = chunks.reader.length().saturating_mul(unit);
    let samples = if samples > 0 {
        samples.min(most)
    } else {
        while chunks.step()?.is_some() {}
        (chunks.number * unit).saturating_sub(DELAY as u64)
    };
    let silence = silence.min(samples);
    chunks.counted = (samples + DELAY as u64).div_ceil(FRAME as u64);
    chunks.lead = (DELAY as u64 + silence) as i64;
    chunks.length = (samples - silence) as i64;
    if let Some(table) = table {
        chunks.table(start, table)?;
    }
    (chunks.number, chunks.at) = (0, first);
    let length = samples - silence;
    Ok(found(config, length, Box::new(chunks)))
}

impl Chunks {
    /// Reads the table of places, if it is a good one.
    fn table(&mut self, start: u64, at: u64) -> Result<()> {
        let Some(chunk) = chunk(&mut self.reader, at)?.filter(|c| &c.name == b"ST") else { return Ok(()) };
        let size = chunk.end - chunk.body;
        if chunk.end > self.reader.length() || size > 1 << 24 {
            return Ok(());
        }
        let packets = (self.counted * FRAME as u64).div_ceil(self.config.unit() as u64);
        let data = self.reader.get(chunk.body, size as usize)?;
        if let Some((marks, every)) = places(data, start)
            && marks.len() as u64 == packets.div_ceil(every)
            && marks.first() == Some(&self.first)
            && marks.is_sorted()
        {
            (self.marks, self.every) = (marks, every);
        }
        Ok(())
    }

    /// Past the next packet of sound: its body.
    fn step(&mut self) -> Result<Option<Range<u64>>> {
        while let Some(chunk) = chunk(&mut self.reader, self.at)? {
            match &chunk.name {
                b"AP" => {
                    if self.number == self.marks.len() as u64 * self.every {
                        self.marks.push(self.at);
                    }
                    self.number += 1;
                    self.at = chunk.end;
                    return Ok(Some(chunk.body..chunk.end));
                }
                b"SE" => return Ok(None),
                _ => self.at = chunk.end,
            }
        }
        Ok(None)
    }
}

/// The places of a seek table, and how many packets there are from one to the
/// next.
fn places(data: &[u8], start: u64) -> Option<(Vec<u64>, u64)> {
    let mut at = 0;
    let mut get = |n: usize| {
        let value = (at..at + n).try_fold(0u64, |v, bit| {
            let byte = *data.get(bit / 8)?;
            Some(v << 1 | u64::from(byte >> (7 - bit % 8) & 1))
        });
        at += n;
        value
    };
    let varlen = |get: &mut dyn FnMut(usize) -> Option<u64>| {
        let mut value = 0u64;
        for _ in 0..9 {
            let byte = get(8)?;
            value = value << 7 | byte & 127;
            if byte & 128 == 0 {
                return Some(value);
            }
        }
        None
    };
    let count = varlen(&mut get)?;
    let every = 1 << get(4)?;
    let mut marks = Vec::new();
    for i in 0..count {
        let place = if i < 2 {
            i64::try_from(varlen(&mut get)?.checked_add(start)?).ok()?
        } else {
            // How much its distance changes: zeros and a one, then 12 bits, of
            // which the last is the sign.
            let mut high = 0;
            while get(1)? == 0 {
                high += 1;
                if high > 32 {
                    return None;
                }
            }
            let code = (high << 12 | get(12)?) as i64;
            let change = if code & 1 != 0 { -(code >> 1) } else { code >> 1 };
            let last = marks.len() - 1;
            let before = |i: usize| marks.get(i).map(|&m: &u64| m as i64);
            change.checked_add(before(last)?.checked_mul(2)?)? - before(last - 1)?
        };
        marks.push(u64::try_from(place).ok()?);
    }
    Some((marks, every))
}

impl Packets for Chunks {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        let Version::Eight(unit) = self.config.version else { return Ok(None) };
        let before = self.number * unit as u64;
        if before >= self.counted {
            return Ok(None);
        }
        let Some(body) = self.step()? else { return Ok(None) };
        let frames = (self.counted - before).min(unit as u64);
        data.push(0);
        data.extend((frames as u32).to_le_bytes());
        data.extend_from_slice(self.reader.get(body.start, (body.end - body.start) as usize)?);
        let place = Place::Start((before * FRAME as u64) as i64 - self.lead);
        Ok(Some(Packet::at(place, 0..self.length)))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let number = (frame + self.lead).max(0) as u64 / self.config.unit() as u64;
        let mark = (number / self.every).min((self.marks.len() as u64).saturating_sub(1));
        (self.number, self.at) = (0, self.first);
        if let Some(&at) = self.marks.get(mark as usize)
            && chunk(&mut self.reader, at)?.is_some_and(|c| &c.name == b"AP")
        {
            (self.number, self.at) = (mark * self.every, at);
        }
        while self.number < number && self.step()?.is_some() {}
        Ok(())
    }
}
