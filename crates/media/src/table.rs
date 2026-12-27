//! Packets whose places a file lists: MP4's sample tables, CAF's packet
//! table.

use sonkore_lossless::Result;

use crate::reader::Reader;
use crate::track::{Packet, Packets, Place};

/// Packets that lie together, one after another.
#[derive(Clone, Copy, Debug)]
pub struct Chunk {
    pub first: u64,
    pub offset: u64,
}

/// Packets that last the same.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub first: u64,
    /// When the first one starts, and what each lasts.
    pub start: u64,
    pub each: u32,
}

pub enum Sizes {
    All(u32),
    Each(Vec<u32>),
}

pub struct Index {
    pub count: u64,
    pub sizes: Sizes,
    pub chunks: Vec<Chunk>,
    pub runs: Vec<Run>,
    /// How many ticks of `runs` a second has.
    pub scale: u32,
}

impl Index {
    fn size(&self, packet: u64) -> u64 {
        match &self.sizes {
            Sizes::All(size) => u64::from(*size),
            Sizes::Each(sizes) => sizes.get(packet as usize).copied().unwrap_or(0).into(),
        }
    }

    fn run(&self, packet: u64) -> Option<&Run> {
        self.runs[..self.runs.partition_point(|r| r.first <= packet)].last()
    }

    /// When a packet starts, in ticks.
    fn start(&self, packet: u64) -> u64 {
        self.run(packet).map_or(0, |r| r.start.saturating_add((packet - r.first).saturating_mul(r.each.into())))
    }

    /// All of it, in ticks.
    pub fn ticks(&self) -> u64 {
        self.start(self.count)
    }

    /// The packet that sounds at `tick`.
    fn at(&self, tick: u64) -> u64 {
        let Some(r) = self.runs[..self.runs.partition_point(|r| r.start <= tick)].last() else { return 0 };
        r.first + (tick - r.start).checked_div(r.each.into()).unwrap_or(0)
    }

    /// Where a packet is, and how many follow it in its chunk (itself too).
    fn find(&self, packet: u64) -> Option<(u64, u64)> {
        let next = self.chunks.partition_point(|c| c.first <= packet);
        let chunk = self.chunks[..next].last()?;
        let end = self.chunks.get(next).map_or(self.count, |c| c.first.min(self.count));
        let before = match &self.sizes {
            Sizes::All(size) => (packet - chunk.first).saturating_mul(u64::from(*size)),
            Sizes::Each(_) => (chunk.first..packet).map(|p| self.size(p)).sum(),
        };
        Some((chunk.offset.checked_add(before)?, end.saturating_sub(packet)))
    }
}

/// The bytes of the first packets, for a decoder to look into.
pub fn few(reader: &mut Reader, index: &Index, count: u64) -> Result<Vec<Vec<u8>>> {
    (0..count.min(index.count)).map(|packet| one(reader, index, packet)).collect()
}

/// The bytes of a packet.
pub fn one(reader: &mut Reader, index: &Index, packet: u64) -> Result<Vec<u8>> {
    let at = index.find(packet).map_or(u64::MAX, |(at, _)| at);
    Ok(reader.get(at, index.size(packet).min(1 << 16) as usize)?.to_vec())
}

/// `ticks` of `scale` to a second as frames of `rate`.
pub fn frames(ticks: u64, rate: u32, scale: u32) -> u64 {
    let scale = u128::from(scale.max(1));
    ((u128::from(ticks) * u128::from(rate) + scale / 2) / scale) as u64
}

pub struct Table {
    pub reader: Reader,
    pub index: Index,
    pub rate: u32,
    /// The frames of each packet, when all are alike.
    pub unit: Option<u64>,
    /// The frames before the first one heard.
    pub lead: i64,
    pub length: u64,
    /// Packets handed out as one (PCM lists every frame).
    pub together: u64,
    next: u64,
    /// The next packet's place in the file, and those left in its chunk.
    at: u64,
    left: u64,
}

impl Table {
    pub fn new(reader: Reader, index: Index, rate: u32, unit: Option<u64>, lead: u64, length: u64) -> Table {
        let lead = lead as i64;
        Table { reader, index, rate, unit, lead, length, together: 1, next: 0, at: 0, left: 0 }
    }

    /// The first frame of a packet.
    fn place(&self, packet: u64) -> i64 {
        let frame = match self.unit {
            Some(unit) => packet.saturating_mul(unit),
            None => frames(self.index.start(packet), self.rate, self.index.scale),
        };
        frame as i64 - self.lead
    }
}

impl Packets for Table {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        if self.next >= self.index.count {
            return Ok(None);
        }
        if self.left == 0 {
            let Some((at, left)) = self.index.find(self.next) else { return Ok(None) };
            (self.at, self.left) = (at, left.max(1));
        }
        if self.at >= self.reader.length() {
            // Cut short: nothing after this either, unless it is elsewhere.
            return Ok(None);
        }
        let n = self.together.min(self.left);
        let size = self.index.size(self.next) * n;
        data.extend_from_slice(self.reader.get(self.at, usize::try_from(size).unwrap_or(usize::MAX))?);
        let place = Place::Start(self.place(self.next));
        self.at += size;
        self.left -= n;
        self.next += n;
        Ok(Some(Packet::at(place, 0..self.length as i64)))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let frame = (frame + self.lead).max(0) as u64;
        let packet = match self.unit {
            Some(unit) => frame / unit.max(1),
            None => self.index.at(frames(frame, self.index.scale, self.rate)),
        };
        // (Ticks are rounded: the one before may hold the frame.)
        let mut packet = packet.min(self.index.count.saturating_sub(1));
        while packet > 0 && self.place(packet) > frame as i64 - self.lead {
            packet -= 1;
        }
        self.next = packet;
        self.left = 0;
        Ok(())
    }
}
