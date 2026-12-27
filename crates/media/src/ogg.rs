//! Ogg: Vorbis, Opus and FLAC in pages, several streams one after another
//! too (radio recordings, joined files).
//!
//! A page says how many frames there are up to its end; which are in a
//! packet, only the packet. So places are worked out from both.

use std::ops::Range;

use sonkore_lossless::Result;

use crate::codec::{self, Made};
use crate::reader::{Bytes, Reader};
use crate::track::{Codec, Found, Packet, Packets, Place};
use crate::{Info, invalid, unsupported};

const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;

struct Page {
    at: u64,
    size: u64,
    flags: u8,
    /// The frames up to the end of its last packet; none if no packet ends.
    granule: Option<i64>,
    serial: u32,
    sequence: u32,
    /// The sizes of the pieces of its body.
    laces: Vec<u8>,
}

impl Page {
    fn end(&self) -> u64 {
        self.at + self.size
    }

    fn body(&self) -> u64 {
        self.at + 27 + self.laces.len() as u64
    }

    /// The first whole page at `at` or after, before `end`.
    fn find(reader: &mut Reader, mut at: u64, end: u64) -> Result<Option<Page>> {
        let mut damaged = 0;
        while at + 27 <= end {
            let head = reader.get(at, 27 + 255)?;
            if head.get(..5) != Some(b"OggS\0") {
                let near = reader.get(at, 8 << 10)?;
                let found = near.get(1..).and_then(|near| near.windows(4).position(|w| w == b"OggS"));
                at += found.map_or(near.len().saturating_sub(3).max(1), |i| i + 1) as u64;
                continue;
            }
            let (Some(granule), Some(serial), Some(sequence), Some(crc), Some(&count)) =
                (head.le64(6), head.le32(14), head.le32(18), head.le32(22), head.get(26))
            else {
                return Ok(None);
            };
            let Some(laces) = head.piece(27, count.into()) else { return Ok(None) };
            let (flags, laces) = (head[5], laces.to_vec());
            let size = 27 + laces.len() + laces.iter().map(|&n| usize::from(n)).sum::<usize>();
            let whole = reader.get(at, size)?;
            if whole.len() == size && at + size as u64 <= end && checksum(whole) == crc {
                let granule = Some(granule as i64).filter(|&g| g != -1);
                return Ok(Some(Page { at, size: size as u64, flags, granule, serial, sequence, laces }));
            }
            // (One after another, all damaged: not looked into any more.)
            damaged += 1;
            at += if damaged > 64 { size as u64 } else { 4 };
        }
        Ok(None)
    }
}

/// CRC-32, high bit first, over a page with its own checksum taken as 0.
fn checksum(page: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                c = c << 1 ^ if c >> 31 != 0 { 0x04c1_1db7 } else { 0 };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let step = |crc: u32, &byte: &u8| crc << 8 ^ TABLE[(crc >> 24) as usize ^ usize::from(byte)];
    let crc = page[..22].iter().fold(0, step);
    page[26..].iter().fold([0; 4].iter().fold(crc, step), step)
}

/// One of the streams, one after another, that make up a file.
struct Link {
    /// Its first page with sound, and where it ends.
    data: u64,
    end: u64,
    serial: u32,
    headers: Vec<Vec<u8>>,
    /// Where its granule 0 lies among the frames of the whole file.
    origin: i64,
    heard: Range<i64>,
    /// Where its first packet starts (before what is heard, as a rule).
    first: i64,
    /// The granule of its last page.
    last: i64,
}

pub struct Ogg {
    reader: Reader,
    links: Vec<Link>,
    link: usize,
    /// Counts the frames of packets, apart from the decoder.
    counter: Box<dyn Codec>,
    /// The next page.
    at: u64,
    sequence: Option<u32>,
    /// The packets of the page read last, and the one that goes on after it.
    packets: Vec<Vec<u8>>,
    next: usize,
    partial: Option<Vec<u8>>,
    /// Where the packets are is known: they follow each other.
    placed: bool,
    /// The place of the page's first packet, when it had to be worked out.
    start: Option<i64>,
    /// The granule of the page before.
    before: Option<i64>,
    /// The decoder has to start anew.
    apart: bool,
    fresh: Option<Box<dyn Codec>>,
}

/// How far every page is looked at for the start of another stream.
const NEAR: u64 = 256 << 10;

/// How many pages may not say how far they go, one after another.
const MOST_UNPLACED: usize = 256;

/// How many streams, one after another, are looked for.
const MOST_LINKS: usize = 10_000;

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let mut links: Vec<Link> = Vec::new();
    let mut info: Option<Info> = None;
    let mut heard = 0;
    let mut at = start;
    while links.len() < MOST_LINKS {
        let (mut link, made) = match link(&mut reader, at) {
            Ok(Some(found)) => found,
            Ok(None) => break,
            Err(_) if !links.is_empty() => break,
            Err(e) => return Err(e),
        };
        match &info {
            None => info = Some(made.info),
            // (Another kind of sound cannot follow in the same track.)
            Some(i) if (i.codec, i.rate, i.channels) != (made.info.codec, made.info.rate, made.info.channels) => break,
            Some(_) => {}
        }
        let length = link.heard.end - link.heard.start;
        link.origin = heard - link.heard.start;
        link.first += link.origin;
        link.heard = heard..heard + length;
        heard += length;
        at = link.end;
        links.push(link);
    }
    let (Some(mut info), Some(first)) = (info, links.first()) else {
        return invalid("an Ogg file without sound");
    };
    info.frames = Some(heard as u64);
    let codec = make(&first.headers)?.codec;
    let counter = make(&first.headers)?.codec;
    let at = first.data;
    let mut packets = Ogg {
        reader,
        links,
        link: 0,
        counter,
        at,
        sequence: None,
        packets: Vec::new(),
        next: 0,
        partial: None,
        placed: true,
        start: None,
        before: None,
        apart: false,
        fresh: None,
    };
    packets.begin();
    Ok(Found { info, codec, packets: Box::new(packets) })
}

/// How many packets of headers a stream has, from the first one. None for
/// what is not sound known here.
fn headers(first: &[u8]) -> Option<usize> {
    match first {
        [1, b'v', b'o', b'r', b'b', b'i', b's', ..] => Some(3),
        [b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', ..] => Some(2),
        // (0: it does not say, and the sound starts where the first sync is.)
        [0x7f, b'F', b'L', b'A', b'C', _, _, high, low, ..] => {
            Some(usize::from(u16::from_be_bytes([*high, *low])) + 1).filter(|&n| n > 1).or(Some(usize::MAX))
        }
        _ => None,
    }
}

fn make(headers: &[Vec<u8>]) -> Result<Made> {
    let first = headers.first().map_or(&[][..], |h| h.as_slice());
    match first {
        [1, b'v', ..] => codec::vorbis(first, headers.get(2).map_or(&[], |h| h.as_slice())),
        [b'O', ..] => codec::opus(first),
        // The mapping's own 13 bytes, then a block header and STREAMINFO.
        _ => codec::flac(first.get(17..).unwrap_or_default()),
    }
}

/// The stream that starts at `at`: what is in it, and where it ends.
fn link(reader: &mut Reader, at: u64) -> Result<Option<(Link, Made)>> {
    let length = reader.length();
    let mut serials = Vec::new();
    let mut chosen: Option<(u32, usize)> = None;
    let mut other = None;
    let mut found: Vec<Vec<u8>> = Vec::new();
    let mut partial = Vec::new();
    let mut at = at;
    // The first pages of every stream, then the headers of the chosen one.
    let data = loop {
        let Some(page) = Page::find(reader, at, length)? else {
            if serials.is_empty() {
                return Ok(None);
            }
            return invalid("an Ogg file with nothing but headers");
        };
        at = page.end();
        if page.flags & FIRST != 0 {
            if chosen.is_some() && !found.is_empty() && serials.contains(&page.serial) {
                return invalid("an Ogg file with nothing but headers");
            }
            serials.push(page.serial);
            let body = reader.get(page.body(), 64)?;
            match headers(body) {
                Some(count) if chosen.is_none() => chosen = Some((page.serial, count)),
                _ => other = Some(body.get(..8).unwrap_or(body).escape_ascii().to_string()),
            }
        } else if serials.is_empty() {
            // (Cut at the front: a later stream may be whole.)
            continue;
        }
        let Some((serial, count)) = chosen else {
            if page.flags & FIRST == 0 {
                return unsupported(format!("Ogg with {}", other.unwrap_or_default()));
            }
            continue;
        };
        if page.serial != serial {
            continue;
        }
        if count == usize::MAX && found.len() > 1 && first_byte(reader, &page)? == Some(0xff) {
            break page.at;
        }
        for piece in pieces(&page) {
            partial.extend_from_slice(reader.get(page.body() + piece.start as u64, piece.len())?);
            if piece.whole {
                found.push(std::mem::take(&mut partial));
            }
        }
        if partial.len() > 32 << 20 {
            return invalid("an Ogg file with endless headers");
        }
        if found.len() >= count {
            break page.end();
        }
    };
    let (serial, _) = chosen.unwrap_or_default();
    let mut made = make(&found)?;
    let end = end(reader, data, &serials)?;

    // The first page that says how far it goes, and the packets up to there.
    let (mut at, mut counted) = (data, 0i64);
    let mut partial: Option<Vec<u8>> = Some(Vec::new());
    let (granule, closing) = loop {
        let Some(page) = Page::find(reader, at, end)? else { return invalid("an Ogg file with nothing but headers") };
        at = page.end();
        if page.serial != serial {
            continue;
        }
        for piece in pieces(&page) {
            if let Some(partial) = &mut partial {
                partial.extend_from_slice(reader.get(page.body() + piece.start as u64, piece.len())?);
            }
            if piece.whole {
                counted += partial.take().map_or(0, |packet| made.codec.frames(&packet)) as i64;
                partial = Some(Vec::new());
            }
        }
        if let Some(granule) = page.granule {
            break (granule, page.flags & LAST != 0);
        }
    };
    made.codec.reset();
    let last = last_granule(reader, data, end, serial)?.unwrap_or(granule).max(granule);
    // Fewer frames than the packets have: those at the front are left out,
    // or at the end if this is also the last page.
    let first = if closing && granule < counted { 0 } else { granule - counted };
    let from = first.max(0) + made.lead as i64;
    let heard = from..last.max(from);
    Ok(Some((Link { data, end, serial, headers: found, origin: 0, heard, first, last }, made)))
}

fn first_byte(reader: &mut Reader, page: &Page) -> Result<Option<u8>> {
    Ok(reader.get(page.body(), 1)?.first().copied())
}

struct Piece {
    start: usize,
    end: usize,
    /// The packet ends here (or goes on in the next page).
    whole: bool,
}

impl Piece {
    fn len(&self) -> usize {
        self.end - self.start
    }
}

/// The packets, or parts of them, in a page.
fn pieces(page: &Page) -> Vec<Piece> {
    let mut out = Vec::new();
    let (mut start, mut end) = (0, 0);
    for &lace in &page.laces {
        end += usize::from(lace);
        if lace < 255 {
            out.push(Piece { start, end, whole: true });
            start = end;
        }
    }
    if page.laces.last() == Some(&255) {
        out.push(Piece { start, end, whole: false });
    }
    out
}

/// Where the streams with these serial numbers end: the file, as a rule, or
/// the first page of the next ones (which may have the same numbers, against
/// the rules).
fn end(reader: &mut Reader, data: u64, serials: &[u32]) -> Result<u64> {
    let length = reader.length();
    let mut back = 64 << 10;
    let last = loop {
        let from = length.saturating_sub(back).max(data);
        let mut at = from;
        let mut last = None;
        while let Some(page) = Page::find(reader, at, length)? {
            at = page.end();
            last = Some((page.serial, page.sequence));
        }
        if last.is_some() || from == data {
            break last;
        }
        back *= 4;
    };
    if last.is_none_or(|(serial, _)| serials.contains(&serial)) {
        // Its pages are numbered: where the count starts again there is
        // another stream. The first ones are looked at one by one, then one
        // at half as far again each time: past the start of another stream,
        // that one's count is always the lower.
        let mut at = data;
        let mut before = None;
        while at < data + NEAR
            && let Some(page) = Page::find(reader, at, length)?
        {
            if page.flags & FIRST != 0 {
                return Ok(page.at);
            }
            at = page.end();
            before = Some(page.sequence);
        }
        let near = at;
        let mut again = false;
        while !again
            && at < length
            && let Some(page) = Page::find(reader, at, length)?
        {
            again = before.is_some_and(|before| page.sequence <= before);
            before = Some(page.sequence);
            at = page.end().max(data + (at - data) / 2 * 3);
        }
        again |= last.zip(before).is_some_and(|((_, number), before)| number < before);
        at = near;
        while again && let Some(page) = Page::find(reader, at, length)? {
            if page.flags & FIRST != 0 {
                return Ok(page.at);
            }
            at = page.end();
        }
        return Ok(length);
    }
    let (mut low, mut high) = (data, length);
    while high - low > 64 << 10 {
        let middle = low + (high - low) / 2;
        match Page::find(reader, middle, high)? {
            Some(page) if serials.contains(&page.serial) => low = page.end(),
            _ => high = middle,
        }
    }
    while let Some(page) = Page::find(reader, low, length)? {
        if !serials.contains(&page.serial) {
            return Ok(page.at);
        }
        low = page.end();
    }
    Ok(length)
}

fn last_granule(reader: &mut Reader, data: u64, end: u64, serial: u32) -> Result<Option<i64>> {
    let mut back = 64 << 10;
    loop {
        let from = end.saturating_sub(back).max(data);
        let mut at = from;
        let mut last = None;
        while let Some(page) = Page::find(reader, at, end)? {
            at = page.end();
            if page.serial == serial {
                last = page.granule.or(last);
            }
        }
        if last.is_some() || from == data {
            return Ok(last);
        }
        back *= 4;
    }
}

impl Ogg {
    /// Goes to the start of the current link.
    fn begin(&mut self) {
        let link = &self.links[self.link];
        self.at = link.data;
        self.start = Some(link.first);
        self.sequence = None;
        self.before = None;
        self.partial = Some(Vec::new());
        self.packets.clear();
        self.next = 0;
        self.placed = true;
        self.counter.reset();
    }

    /// Reads a page, or those that it takes to know where their packets are;
    /// false at the end of the link.
    fn page(&mut self) -> Result<bool> {
        self.packets.clear();
        self.next = 0;
        let mut counted = 0;
        for _ in 0..MOST_UNPLACED {
            let link = &self.links[self.link];
            let page = loop {
                let Some(page) = Page::find(&mut self.reader, self.at, link.end)? else {
                    return Ok(!self.packets.is_empty());
                };
                self.at = page.end();
                if page.serial == link.serial {
                    break page;
                }
            };
            if self.sequence.is_some_and(|before| page.sequence != before.wrapping_add(1)) {
                // Pages are missing: where the next packets are has to be
                // found out again.
                self.partial = None;
                self.placed = false;
                self.apart = true;
                self.counter.reset();
                self.packets.clear();
                counted = 0;
            }
            self.sequence = Some(page.sequence);
            if page.flags & CONTINUED == 0 {
                self.partial = Some(Vec::new());
            }
            for piece in pieces(&page) {
                // (None: a packet whose start is not here.)
                if let Some(partial) = &mut self.partial {
                    partial.extend_from_slice(self.reader.get(page.body() + piece.start as u64, piece.len())?);
                }
                if piece.whole
                    && let Some(packet) = self.partial.replace(Vec::new())
                {
                    if !self.placed {
                        counted += self.counter.frames(&packet) as i64;
                    }
                    self.packets.push(packet);
                }
            }
            if !self.placed && !self.packets.is_empty() {
                let granule = match (page.granule, self.before) {
                    // (The last page may count less than it has.)
                    (Some(granule), Some(before)) if granule == link.last => Some(granule.max(before + counted)),
                    (granule, _) => granule,
                };
                if let Some(granule) = granule {
                    self.start = Some(link.origin + granule - counted);
                    self.placed = true;
                }
            }
            self.before = page.granule.or(self.before);
            if self.placed {
                break;
            }
        }
        Ok(true)
    }
}

impl Packets for Ogg {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        while self.next >= self.packets.len() {
            if self.page()? {
                continue;
            }
            if self.link + 1 >= self.links.len() {
                return Ok(None);
            }
            self.link += 1;
            let headers = &self.links[self.link].headers;
            self.counter = make(headers)?.codec;
            self.fresh = Some(make(headers)?.codec);
            self.begin();
        }
        data.append(&mut self.packets[self.next]);
        self.next += 1;
        let place = match self.start.take() {
            Some(start) => Place::Start(start),
            None if self.placed => Place::Follows,
            None => Place::Unknown,
        };
        let mut packet = Packet::at(place, self.links[self.link].heard.clone());
        packet.codec = self.fresh.take();
        packet.apart = std::mem::take(&mut self.apart);
        Ok(Some(packet))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let link = self.links.partition_point(|l| l.heard.end <= frame).min(self.links.len() - 1);
        if link != self.link {
            self.link = link;
            let headers = &self.links[link].headers;
            self.counter = make(headers)?.codec;
            self.fresh = Some(make(headers)?.codec);
        }
        self.begin();
        let link = &self.links[self.link];
        let wanted = frame - link.origin;
        // The last page that ends at the frame or before it.
        let (mut low, mut high) = (link.data, link.end);
        let mut best = None;
        while low < high {
            let near = high - low <= 32 << 10;
            let from = if near { low } else { low + (high - low) / 2 };
            let mut at = from;
            let page = loop {
                match Page::find(&mut self.reader, at, link.end)? {
                    Some(page) if page.at >= high => break None,
                    Some(page) if page.serial == link.serial && page.granule.is_some() => break Some(page),
                    Some(page) => at = page.end(),
                    None => break None,
                }
            };
            match page {
                Some(page) if page.granule.is_some_and(|granule| granule <= wanted) => {
                    low = page.end();
                    best = Some(page.at);
                }
                _ if near => break,
                _ => high = from,
            }
        }
        if let Some(at) = best {
            self.at = at;
            self.start = None;
            self.partial = None;
            self.placed = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_oggs() {
        // The first page of a stream that ffmpeg wrote.
        let mut page = b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\x01\x01x".to_vec();
        let crc = checksum(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(checksum(&page), crc, "its own checksum counts as 0");
        page[28] ^= 1;
        assert_ne!(checksum(&page), crc);
    }
}
