//! The least that is needed of Ogg to have the packets of a file, and to
//! write one.

use sonkore_vorbis::{Decoder, Error};

/// One of the streams of a file, that may go one after the other.
#[derive(Default)]
pub struct Stream {
    pub serial: u32,
    pub packets: Vec<Vec<u8>>,
    /// How many packets there are at the end of each page that ends some, and
    /// how many frames it says there are then.
    pub positions: Vec<(usize, u64)>,
    /// Whether the last page is there.
    pub whole: bool,
}

/// It ignores the checksums, and stops at the first page that isn't right.
pub fn read(file: &[u8]) -> Vec<Stream> {
    let mut streams: Vec<Stream> = Vec::new();
    let mut open: Vec<u8> = Vec::new();
    let (mut at, mut next) = (0, 0);
    while let Some(page) = file.get(at..).filter(|page| page.len() > 27 && page.starts_with(b"OggS")) {
        let count = usize::from(page[26]);
        let Some(sizes) = page.get(27..27 + count) else { break };
        let len: usize = sizes.iter().map(|&size| usize::from(size)).sum();
        let Some(mut data) = page.get(27 + count..27 + count + len) else { break };
        let serial = u32::from_le_bytes(page[14..18].try_into().unwrap());
        if page[5] & 2 != 0 {
            streams.push(Stream { serial, ..Stream::default() });
            open.clear();
        }
        let Some(stream) = streams.iter_mut().rev().find(|stream| stream.serial == serial) else { break };
        // After a hole the end of a packet that isn't whole says nothing.
        let number = u32::from_le_bytes(page[18..22].try_into().unwrap());
        let mut orphan = number != next && page[5] & 1 != 0;
        if number != next {
            open.clear();
        }
        next = number + 1;
        for &size in sizes {
            let (piece, rest) = data.split_at(size.into());
            data = rest;
            if orphan {
                orphan = size == 255;
                continue;
            }
            open.extend(piece);
            if size < 255 {
                stream.packets.push(std::mem::take(&mut open));
            }
        }
        let position = u64::from_le_bytes(page[6..14].try_into().unwrap());
        if position != u64::MAX {
            stream.positions.push((stream.packets.len(), position));
        }
        stream.whole = page[5] & 4 != 0;
        at += 27 + count + len;
    }
    streams
}

/// A stream with the three headers and the rest of packets of sound.
pub fn write(packets: &[Vec<u8>], position: impl Fn(usize) -> u64) -> Vec<u8> {
    let mut file = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        // Each packet has its pages: the lengths are said in 255s.
        let sizes: Vec<u8> = (0..=packet.len() / 255).map(|k| (packet.len() - 255 * k).min(255) as u8).collect();
        let pages = sizes.chunks(255).count();
        for (k, (sizes, data)) in sizes.chunks(255).zip(packet.chunks(255 * 255).chain([&[][..]])).enumerate() {
            let last = k + 1 == pages;
            let start = file.len();
            file.extend(b"OggS\0");
            let first = i == 0 && k == 0;
            let end = i + 1 == packets.len() && last;
            file.push(u8::from(k > 0) | u8::from(first) << 1 | u8::from(end) << 2);
            file.extend(if last { position(i) } else { u64::MAX }.to_le_bytes());
            file.extend(1u32.to_le_bytes());
            file.extend(((i << 8 | k) as u32).to_le_bytes());
            file.extend([0; 4]);
            file.push(sizes.len() as u8);
            file.extend(sizes);
            file.extend(data);
            let sum = checksum(&file[start..]);
            file[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        }
    }
    file
}

fn checksum(page: &[u8]) -> u32 {
    page.iter().fold(0, |sum, &byte| {
        (0..8).fold(sum ^ u32::from(byte) << 24, |sum, _| sum << 1 ^ if sum >> 31 != 0 { 0x04C1_1DB7 } else { 0 })
    })
}

impl Stream {
    pub fn decoder(&self) -> Result<Decoder, Error> {
        Decoder::new(&self.packets[0], &self.packets[2])
    }

    /// The sound of all the packets, and what they failed with. Silence where
    /// they did.
    pub fn decode(&self) -> (Vec<f64>, Vec<(usize, Error)>) {
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let mut decoder = self.decoder().unwrap();
        let mut last = None;
        for (i, packet) in self.packets.iter().enumerate().skip(3) {
            let now = decoder.block(packet);
            if let Err(error) = decoder.decode(packet, &mut out) {
                errors.push((i, error));
                if let (Some(last), Some(now)) = (last, now) {
                    out.resize(out.len() + (last + now) / 4 * decoder.info().channels, 0.0);
                }
            }
            last = now.or(last);
        }
        (out, errors)
    }

    /// How many frames are left out at the start and at the end, and how many
    /// there are between them.
    pub fn cut(&self) -> (usize, usize) {
        let decoder = self.decoder().unwrap();
        let sizes: Vec<usize> = self.packets[3..].iter().filter_map(|packet| decoder.block(packet)).collect();
        let frames = |packets: usize| sizes[..packets].windows(2).map(|pair| (pair[0] + pair[1]) / 4).sum::<usize>();
        let sound: Vec<_> = self.positions.iter().filter(|(packets, _)| *packets > 4).collect();
        let all = frames(sizes.len());
        // The first page may say that its sound starts before 0, unless it is
        // also the last.
        let early = match sound[..] {
            [first, _, ..] => frames(first.0 - 3).saturating_sub(first.1 as usize),
            _ => 0,
        };
        let end = match sound.last() {
            Some((_, position)) if self.whole => all.min(*position as usize + early),
            _ => all,
        };
        (early, end - early)
    }
}
