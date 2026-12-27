//! ASF, the container of WMA (`.wma`, `.asf`, `.wmv`): the packets of its
//! first audio stream.
//!
//! The file is a list of objects, each with its GUID and size: first the
//! header and then the data, made of packets that are all as long as each
//! other. Every packet carries payloads: parts of the media objects of the
//! streams, that are put together again here. What is damaged is left out,
//! and reading goes on with the next packet.

mod header;
mod packet;

use std::io::{Read, Seek, SeekFrom};

use crate::Error;
use header::Header;
use packet::Payloads;

/// What the header says of the stream: a `WAVEFORMATEX`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Format {
    pub tag: u16,
    pub channels: u16,
    pub rate: u32,
    pub bytes_per_second: u32,
    pub block_align: u16,
    pub bits: u16,
    pub extra: Vec<u8>,
}

/// How the bytes of several blocks were mixed, so that a lost packet makes
/// many small gaps instead of a long one.
#[derive(Clone, Copy, Debug)]
struct Spread {
    span: usize,
    block: usize,
    chunk: usize,
}

/// A media object that has not come whole yet.
#[derive(Default)]
struct Object {
    data: Vec<u8>,
    number: u32,
    /// None: there is none, or it lost a part.
    size: Option<usize>,
    time: u64,
    /// The data packet it starts in.
    packet: u64,
}

pub struct Reader<R> {
    source: R,
    /// Where the source is.
    at: u64,
    header: Header,
    /// The data packet that is read next, and where it is.
    number: u64,
    next: u64,
    packet: Vec<u8>,
    payloads: Payloads,
    object: Object,
    /// Where the last media object given starts.
    place: u64,
    spare: Vec<u8>,
}

/// The longest media object: far more than any audio codec needs.
const LARGEST: usize = 1 << 24;

impl<R: Read + Seek> Reader<R> {
    /// Reads the header and gets ready for the first audio stream.
    pub fn open(mut source: R) -> Result<Reader<R>, Error> {
        let header = Header::read(&mut source)?;
        let at = source.stream_position()?;
        Ok(Reader {
            source,
            at,
            number: 0,
            next: header.first,
            header,
            packet: Vec::new(),
            payloads: Payloads::default(),
            object: Object::default(),
            place: 0,
            spare: Vec::new(),
        })
    }

    pub fn format(&self) -> &Format {
        &self.header.format
    }

    /// What the header says, in ms, without the time that players wait
    /// before they start (the preroll). None in a stream that was recorded
    /// live, whose header was never finished.
    pub fn duration(&self) -> Option<u64> {
        self.header.duration
    }

    /// The data packets there should be, if the header says.
    pub fn packets(&self) -> Option<u64> {
        self.header.count
    }

    /// The next media object of the stream, which goes to `data` whole, and
    /// its time in ms. For WMA it is a packet of the codec, or several of
    /// [`Format::block_align`] bytes, which the decoder tells apart. None at
    /// the end.
    pub fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<u64>, Error> {
        loop {
            while let Some(part) = self.payloads.next(&self.packet) {
                if part.stream != self.header.stream {
                    continue;
                }
                let object = &mut self.object;
                let bytes = &self.packet[part.data.clone()];
                if part.offset == 0 {
                    object.data.clear();
                    object.size = Some(part.size.unwrap_or(bytes.len())).filter(|&size| size <= LARGEST);
                    object.number = part.number;
                    object.time = part.time.saturating_sub(self.header.preroll);
                    object.packet = self.number - 1;
                } else if object.number != part.number || part.offset != object.data.len() {
                    object.size = None;
                }
                let Some(size) = object.size else { continue };
                if bytes.len() > size - object.data.len() {
                    object.size = None;
                    continue;
                }
                object.data.extend_from_slice(bytes);
                if object.data.len() == size && size > 0 {
                    object.size = None;
                    self.place = object.packet;
                    std::mem::swap(data, &mut object.data);
                    self.untangle(data);
                    return Ok(Some(self.object.time));
                }
            }
            if !self.load()? {
                return Ok(None);
            }
        }
    }

    /// The data packet in which the last object that [`next`](Reader::next)
    /// gave starts: a [`seek`](Reader::seek) to it finds it again, after the
    /// others that start there.
    pub fn place(&self) -> u64 {
        self.place
    }

    /// Goes to the start of a data packet. What comes next is the first
    /// object that starts in it, or after it.
    pub fn seek(&mut self, packet: u64) -> Result<(), Error> {
        self.payloads = Payloads::default();
        self.object.size = None;
        self.number = packet;
        self.next = self.header.first.saturating_add(packet.saturating_mul(self.header.size as u64));
        Ok(())
    }

    /// The last data packet in which an object of the stream starts that is
    /// not later than `ms`: from there on, playing gets to that time. It goes
    /// by the times in the packets themselves, a few of which are read; the
    /// index some files have only knows about their video. Any reading in
    /// course is left: a [`seek`](Reader::seek) has to follow.
    pub fn packet_at(&mut self, ms: u64) -> Result<u64, Error> {
        let mut low = 0;
        let mut high = self.last()?;
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            // The first object from there on, whichever packet it is in.
            self.seek(middle)?;
            let mut found = None;
            while found.is_none() && self.number <= high && self.load()? {
                let mut starts = std::iter::from_fn(|| self.payloads.next(&self.packet));
                found = starts.find(|p| p.stream == self.header.stream && p.offset == 0).map(|p| p.time);
            }
            match found {
                Some(time) if time.saturating_sub(self.header.preroll) <= ms => low = middle.max(self.number - 1),
                _ => high = middle - 1,
            }
        }
        self.seek(low)?;
        Ok(low)
    }

    /// The number of the last data packet.
    fn last(&mut self) -> Result<u64, Error> {
        let end = self.source.seek(SeekFrom::End(0))?;
        self.at = end;
        let end = end.min(self.header.end.unwrap_or(u64::MAX));
        Ok((end.saturating_sub(self.header.first) / self.header.size as u64).saturating_sub(1))
    }

    /// Reads the next data packet that makes sense. False at the end.
    fn load(&mut self) -> Result<bool, Error> {
        loop {
            if self.header.end.is_some_and(|end| self.next >= end) {
                return Ok(false);
            }
            self.fill(self.next)?;
            if self.packet.is_empty() || header::after_data(&self.packet) {
                return Ok(false);
            }
            // Bytes that were lost or are too many put the rest out of place.
            if self.header.marked && !packet::marked(&self.packet) && !self.look()? {
                return Ok(false);
            }
            let from = self.next;
            self.number += 1;
            self.next = from + self.header.size as u64;
            if let Some((payloads, length)) = Payloads::start(&self.packet, &self.header) {
                self.payloads = payloads;
                if self.header.varies() {
                    self.next = from + length as u64;
                }
                return Ok(true);
            }
        }
    }

    /// The bytes at a place: as many as a packet has, or those there are.
    fn fill(&mut self, from: u64) -> Result<(), Error> {
        self.packet.clear();
        // No file is longer, and systems take it for an error.
        if from > i64::MAX as u64 {
            return Ok(());
        }
        if self.at != from {
            self.at = self.source.seek(SeekFrom::Start(from))?;
        }
        let mut part = (&mut self.source).take(self.header.size as u64);
        let read = part.read_to_end(&mut self.packet)?;
        self.at += read as u64;
        Ok(())
    }

    /// Looks for the start of a packet from the one that was read on, and
    /// reads it. False if there is none in the rest of the file.
    fn look(&mut self) -> Result<bool, Error> {
        let mut from = self.next;
        let mut skip = 1;
        loop {
            for i in skip..self.packet.len() {
                if !packet::marked(&self.packet[i..]) {
                    continue;
                }
                let place = from + i as u64;
                // The mark is short: it counts when the next packet has one.
                let mut after = Vec::with_capacity(16);
                self.source.seek(SeekFrom::Start(place + self.header.size as u64))?;
                self.at = u64::MAX;
                (&mut self.source).take(16).read_to_end(&mut after)?;
                if after.is_empty() || packet::marked(&after) || header::after_data(&after) {
                    self.next = place;
                    self.number = (place - self.header.first).div_ceil(self.header.size as u64);
                    self.fill(place)?;
                    return Ok(true);
                }
            }
            if self.packet.len() < 3 {
                return Ok(false);
            }
            // The mark may be cut in two.
            from += self.packet.len() as u64 - 2;
            skip = 0;
            if self.header.end.is_some_and(|end| from >= end) {
                return Ok(false);
            }
            self.fill(from)?;
        }
    }

    /// Puts the bytes of an object in their order.
    fn untangle(&mut self, data: &mut [u8]) {
        let Some(Spread { span, block, chunk }) = self.header.spread else { return };
        if data.len() != span * block {
            return;
        }
        self.spare.clear();
        for row in 0..block / chunk {
            for column in 0..span {
                let from = (row + column * (block / chunk)) * chunk;
                self.spare.extend_from_slice(&data[from..from + chunk]);
            }
        }
        data.copy_from_slice(&self.spare);
    }
}
