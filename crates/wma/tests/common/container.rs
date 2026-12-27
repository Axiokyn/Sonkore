//! Writes ASF, with what other writers do in one way or another.
#![allow(dead_code)]

/// How to write a file.
#[derive(Clone)]
pub struct Shape {
    /// Bytes of each data packet.
    pub size: usize,
    /// Several payloads in each packet, and not a single one.
    pub many: bool,
    /// Small objects together in one payload, 10 ms apart from each other.
    pub grouped: bool,
    /// The bytes of so many blocks, of so many bytes, mixed by chunks of so
    /// many.
    pub spread: Option<(usize, usize, usize)>,
    /// A recording that was never finished: nothing says how long it is.
    pub live: bool,
    /// The stream is described within its extended properties.
    pub extended: bool,
    /// There is another stream, that is not of sound.
    pub other: bool,
    pub locked: bool,
    /// The packets start with the mark of the error correction.
    pub marked: bool,
}

pub const PLAIN: Shape = Shape {
    size: 1000,
    many: true,
    grouped: false,
    spread: None,
    live: false,
    extended: false,
    other: false,
    locked: false,
    marked: true,
};

pub const PREROLL: u64 = 3000;

const DATA: &str = "75B22636-668E-11CF-A6D9-00AA0062CE6C";
const INDEX: &str = "33000890-E5B1-11CF-89F4-00A0C90349CB";

fn guid(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(|&c| c != b'-').collect();
    let bytes: Vec<u8> = digits
        .chunks(2)
        .map(|pair| pair.iter().fold(0, |value, &c| value << 4 | (c as char).to_digit(16).unwrap() as u8))
        .collect();
    [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15].iter().map(|&i| bytes[i]).collect()
}

fn object(kind: &str, content: &[u8]) -> Vec<u8> {
    [guid(kind), (24 + content.len() as u64).to_le_bytes().to_vec(), content.to_vec()].concat()
}

/// The numbers of a `WAVEFORMATEX` and its extra data.
pub struct Wave<'a> {
    pub tag: u16,
    pub channels: u16,
    pub rate: u32,
    pub bytes_per_second: u32,
    pub block_align: u16,
    pub bits: u16,
    pub extra: &'a [u8],
}

fn stream(number: u16, wave: Option<&Wave>, spread: Option<(usize, usize, usize)>) -> Vec<u8> {
    let mut format = Vec::new();
    if let Some(wave) = wave {
        format.extend(wave.tag.to_le_bytes());
        format.extend(wave.channels.to_le_bytes());
        format.extend(wave.rate.to_le_bytes());
        format.extend(wave.bytes_per_second.to_le_bytes());
        format.extend(wave.block_align.to_le_bytes());
        format.extend(wave.bits.to_le_bytes());
        format.extend((wave.extra.len() as u16).to_le_bytes());
        format.extend(wave.extra);
    }
    let mut correction = Vec::new();
    if let Some((span, block, chunk)) = spread {
        correction.push(span as u8);
        correction.extend((block as u16).to_le_bytes());
        correction.extend((chunk as u16).to_le_bytes());
        correction.extend([1, 0, 0]);
    }
    let mut content = guid(match wave {
        Some(_) => "F8699E40-5B4D-11CF-A8FD-00805F5C442B",
        None => "59DACFC0-59E6-11D0-A3AC-00A0C90348F6",
    });
    content.extend(guid(match spread {
        Some(_) => "BFC3CD50-618F-11CF-8BB2-00AA00B4E220",
        None => "20FB5700-5B55-11CF-A8FD-00805F5C442B",
    }));
    content.extend([0; 8]);
    content.extend((format.len() as u32).to_le_bytes());
    content.extend((correction.len() as u32).to_le_bytes());
    content.extend(number.to_le_bytes());
    content.extend([0; 4]);
    content.extend(format);
    content.extend(correction);
    object("B7DC0791-A9B7-11CF-8EE6-00C00C205365", &content)
}

/// Puts the bytes of an object out of order, the way [`Shape::spread`] says.
fn tangle(data: &[u8], spread: Option<(usize, usize, usize)>) -> Vec<u8> {
    let Some((span, block, chunk)) = spread.filter(|(span, block, _)| data.len() == span * block) else {
        return data.to_vec();
    };
    let (rows, mut out) = (block / chunk, vec![0; data.len()]);
    for (i, piece) in data.chunks(chunk).enumerate() {
        let (row, column) = (i / span, i % span);
        out[(row + column * rows) * chunk..][..chunk].copy_from_slice(piece);
    }
    out
}

/// The data packets.
struct Packets<'a> {
    shape: &'a Shape,
    done: Vec<Vec<u8>>,
    /// The payloads of the one being filled.
    payloads: Vec<Vec<u8>>,
    room: usize,
}

/// What a packet has before its payloads.
const HEAD: usize = 11;

impl Packets<'_> {
    fn head(&self) -> usize {
        HEAD + if self.shape.marked { 3 } else { 0 }
    }

    fn close(&mut self) {
        let mut packet = if self.shape.marked { vec![0x82, 0, 0] } else { Vec::new() };
        let count = if self.shape.many { 1 } else { 0 };
        let padding = self.room + 1 - count;
        packet.extend([0x10 | count as u8, 0x5D]);
        packet.extend((padding as u16).to_le_bytes());
        packet.extend([0; 6]);
        if self.shape.many {
            packet.push(0x80 | self.payloads.len() as u8);
        }
        self.payloads.drain(..).for_each(|payload| packet.extend(payload));
        // It is not zeros, for who takes it for something.
        packet.resize(self.shape.size, 0xA5);
        self.room = self.shape.size - self.head();
        self.done.push(packet);
    }

    /// Makes room for `least` bytes of a payload whose own fields take
    /// `fields`. Returns how many fit.
    fn ready(&mut self, fields: usize, least: usize) -> usize {
        let full = if self.shape.many { self.payloads.len() == 63 } else { !self.payloads.is_empty() };
        if full || self.room < fields + least {
            self.close();
        }
        self.room - fields
    }

    fn add(&mut self, mut fields: Vec<u8>, data: &[u8]) {
        if self.shape.many {
            fields.extend((data.len() as u16).to_le_bytes());
        }
        fields.extend(data);
        self.room -= fields.len();
        self.payloads.push(fields);
    }

    fn object(&mut self, stream: u8, number: usize, time: u64, data: &[u8]) {
        let mut offset = 0;
        while offset < data.len() {
            let count = self.ready(17, 1).min(data.len() - offset);
            let mut fields = vec![stream | 0x80, number as u8];
            fields.extend((offset as u32).to_le_bytes());
            fields.push(8);
            fields.extend((data.len() as u32).to_le_bytes());
            fields.extend(((time + PREROLL) as u32).to_le_bytes());
            self.add(fields, &data[offset..offset + count]);
            offset += count;
        }
    }

    /// Objects of up to 255 bytes in one payload.
    fn group(&mut self, stream: u8, number: usize, time: u64, objects: &[(u64, Vec<u8>)]) {
        let data: Vec<u8> = objects.iter().flat_map(|(_, data)| [&[data.len() as u8][..], data].concat()).collect();
        self.ready(10, data.len());
        let mut fields = vec![stream | 0x80, number as u8];
        fields.extend(((time + PREROLL) as u32).to_le_bytes());
        fields.extend([1, 10]);
        self.add(fields, &data);
    }
}

/// A file with a stream of these objects, each with its time in ms.
pub fn write(wave: &Wave, objects: &[(u64, Vec<u8>)], shape: &Shape, ms: u64) -> Vec<u8> {
    let mut packets = Packets { shape, done: Vec::new(), payloads: Vec::new(), room: 0 };
    packets.room = shape.size - packets.head();
    let objects: Vec<_> = objects.iter().map(|(time, data)| (*time, tangle(data, shape.spread))).collect();
    if shape.grouped {
        let longest = objects.iter().map(|(_, data)| data.len() + 1).max().unwrap();
        let count = ((shape.size - packets.head() - 10) / longest).min(5);
        for (i, group) in objects.chunks(count).enumerate() {
            packets.group(1, i * count, group[0].0, group);
        }
    } else {
        for (i, (time, data)) in objects.iter().enumerate() {
            if shape.other {
                packets.object(2, i, *time, &vec![i as u8; 1 + i * 37 % 300]);
            }
            packets.object(1, i, *time, data);
        }
    }
    if !packets.payloads.is_empty() {
        packets.close();
    }

    let mut file = vec![0; 16];
    let known = |value: u64| if shape.live { 0 } else { value };
    for value in [0, 0, known(packets.done.len() as u64), known((ms + PREROLL) * 10_000), known(ms * 10_000), PREROLL] {
        file.extend(value.to_le_bytes());
    }
    file.extend((if shape.live { 1u32 } else { 2 }).to_le_bytes());
    file.extend((shape.size as u32).to_le_bytes());
    file.extend((shape.size as u32).to_le_bytes());
    file.extend((wave.bytes_per_second * 8).to_le_bytes());

    let ours = stream(1, Some(wave), shape.spread);
    let mut parts = vec![object("8CABDCA1-A947-11CF-8EE4-00C00C205365", &file)];
    if shape.other {
        parts.push(stream(2, None, None));
    }
    if shape.extended {
        // With a name and an extension to go over.
        let mut content = vec![0; 8 * 2 + 4 * 8 + 2 * 2 + 8];
        content.extend([1, 0, 1, 0]);
        content.extend([0, 0, 4, 0, 1, 2, 3, 4]);
        content.extend([0; 16 + 2]);
        content.extend([3, 0, 0, 0, 7, 8, 9]);
        content.extend(ours);
        let inner = object("14E6A5CB-C672-4332-8399-A96952065B5A", &content);
        let mut content = guid("ABD3D211-A9BA-11CF-8EE6-00C00C205365");
        content.extend([6, 0]);
        content.extend((inner.len() as u32).to_le_bytes());
        content.extend(inner);
        parts.push(object("5FBF03B5-A92E-11CF-8EE3-00C00C205365", &content));
    } else {
        parts.push(ours);
    }
    if shape.locked {
        parts.push(object("2211B3FB-BD23-11D2-B4B7-00A0C955FC6E", &[0; 32]));
    }
    let mut content = (parts.len() as u32).to_le_bytes().to_vec();
    content.extend([1, 2]);
    parts.iter().for_each(|part| content.extend(part));
    let mut out = object("75B22630-668E-11CF-A6D9-00AA0062CE6C", &content);

    let size = known(50 + (packets.done.len() * shape.size) as u64);
    out.extend(guid(DATA));
    out.extend(size.to_le_bytes());
    out.extend([0; 16]);
    out.extend(known(packets.done.len() as u64).to_le_bytes());
    out.extend([1, 1]);
    packets.done.iter().for_each(|packet| out.extend(packet));
    if !shape.live {
        out.extend(object(INDEX, &[0; 32]));
    }
    out
}
