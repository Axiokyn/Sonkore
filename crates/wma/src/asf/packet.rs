//! What a data packet of ASF has: payloads, the parts of media objects.

use std::ops::Range;

use super::header::Header;

/// A part of a media object, or all of it.
pub struct Part {
    pub stream: u8,
    pub number: u32,
    /// Where in the object it goes.
    pub offset: usize,
    /// How long the object is. None: as long as this part.
    pub size: Option<usize>,
    /// In ms, with the preroll.
    pub time: u64,
    /// Its bytes in the packet.
    pub data: Range<usize>,
}

/// Several small objects in one payload: what they share.
struct Group {
    stream: u8,
    number: u32,
    time: u64,
    step: u64,
    end: usize,
}

/// The payloads of a packet that have not been read yet.
#[derive(Default)]
pub struct Payloads {
    at: usize,
    /// Where they end, and where the padding after them does: some files
    /// count too much of it.
    end: usize,
    limit: usize,
    left: u32,
    /// The lengths of the fields of each.
    fields: u8,
    /// That of the field that says how long a payload is. None when there is
    /// only one, that takes all there is.
    length: Option<u8>,
    group: Option<Group>,
}

/// Whether a packet starts with the error correction data that all known
/// writers put: two bytes that are zero.
pub fn marked(packet: &[u8]) -> bool {
    packet.starts_with(&[0x82, 0, 0])
}

/// Numbers of a packet whose length two bits tell: none, 1, 2 or 4 bytes.
struct Fields<'a> {
    packet: &'a [u8],
    at: usize,
}

impl Fields<'_> {
    fn number(&mut self, bytes: usize) -> Option<u32> {
        let field = self.packet.get(self.at..self.at + bytes)?;
        self.at += bytes;
        Some(field.iter().rev().fold(0, |value, &byte| value << 8 | u32::from(byte)))
    }

    /// Zero when it is not there.
    fn sized(&mut self, kind: u8) -> Option<u32> {
        self.number([0, 1, 2, 4][usize::from(kind & 3)])
    }
}

impl Payloads {
    /// Reads the start of a packet: its payloads, and how long it is. None if
    /// it is damaged.
    pub fn start(packet: &[u8], header: &Header) -> Option<(Payloads, usize)> {
        let mut fields = Fields { packet, at: 0 };
        let mut flags = fields.number(1)? as u8;
        if flags & 0x80 != 0 {
            if flags & 0x60 == 0 {
                fields.at += usize::from(flags & 15);
            }
            flags = fields.number(1)? as u8;
        }
        let property = fields.number(1)? as u8;
        let length = match fields.sized(flags >> 5)? as usize {
            0 => header.size,
            length => length,
        };
        fields.sized(flags >> 1)?;
        let padding = fields.sized(flags >> 3)? as usize;
        // When it is sent, and for how long.
        fields.number(4)?;
        fields.number(2)?;
        let (mut left, mut kind) = (1, None);
        if flags & 1 != 0 {
            let payloads = fields.number(1)? as u8;
            left = u32::from(payloads & 63);
            kind = Some(payloads >> 6);
        }
        let limit = length.min(packet.len());
        let end = length.checked_sub(padding)?.min(limit);
        if length > header.size || fields.at > end {
            return None;
        }
        Some((Payloads { at: fields.at, end, limit, left, fields: property, length: kind, group: None }, length))
    }

    /// The next one. None after the last, or at damage.
    pub fn next(&mut self, packet: &[u8]) -> Option<Part> {
        loop {
            if let Some(group) = &mut self.group {
                if self.at < group.end {
                    let from = self.at + 1;
                    let to = from + usize::from(*packet.get(self.at)?);
                    if to > group.end {
                        self.at = group.end;
                        continue;
                    }
                    self.at = to;
                    let time = group.time;
                    group.time += group.step;
                    // The number is that of the first; the others follow.
                    let number = group.number;
                    group.number = number.wrapping_add(1);
                    return Some(Part { stream: group.stream, number, offset: 0, size: None, time, data: from..to });
                }
                self.group = None;
            }
            if self.left == 0 || self.at >= self.end {
                return None;
            }
            self.left -= 1;
            let part = self.payload(packet);
            if part.is_none() && self.group.is_none() {
                self.left = 0;
                return None;
            }
            if part.is_some() {
                return part;
            }
        }
    }

    /// Reads a payload. None if it is damaged, or if it is a group of
    /// objects.
    fn payload(&mut self, packet: &[u8]) -> Option<Part> {
        let mut fields = Fields { packet, at: self.at };
        let stream = fields.number(1)? as u8 & 127;
        let number = fields.sized(self.fields >> 4)?;
        let offset = fields.sized(self.fields >> 2)?;
        let extra = fields.sized(self.fields)? as usize;
        let mut inner = Fields { packet, at: fields.at };
        fields.at = fields.at.checked_add(extra)?;
        let end = match self.length {
            Some(kind) => {
                let length = fields.sized(kind)? as usize;
                fields.at.checked_add(length).filter(|&end| end <= self.limit)?
            }
            None => self.end,
        };
        if fields.at > end {
            return None;
        }
        self.at = end;
        if extra == 1 {
            let step = u64::from(inner.number(1)?);
            self.at = fields.at;
            self.group = Some(Group { stream, number, time: u64::from(offset), step, end });
            return None;
        }
        let (mut size, mut time) = (None, 0);
        if extra >= 8 {
            size = Some(inner.number(4)? as usize);
            time = u64::from(inner.number(4)?);
        }
        Some(Part { stream, number, offset: offset as usize, size, time, data: fields.at..end })
    }
}
