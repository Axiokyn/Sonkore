//! TAK (Tom's lossless Audio Kompressor): 8 to 24 bits, up to six channels.
//!
//! Frames of up to a quarter of a second that decode on their own, each with
//! its number and two checksums, found by looking for them. A sample is a
//! linear prediction over up to 256 of those before it (`frame`). Thomas
//! Becker's format, whose own decoder is closed, as FFmpeg's `takdec.c`
//! reads it (`THIRD-PARTY.md`).

#[cfg(test)]
mod encode;
mod frame;

use crate::bits::Bits;
use crate::window::{CHUNK, Window};
use crate::{Blocks, Format, Info, Input, Result, invalid, read_up_to, unsupported};
use frame::Decoder;
use std::io::SeekFrom;

/// The shortest header of a frame, and the longest: with everything that it
/// can have.
const LEAST: usize = 8;
const HEAD: usize = 64;
/// No frame is longer: six channels of 16384 samples of 24 bits are 295 KB.
const LARGEST: usize = 1 << 20;
/// Longest silence that a lost end of the file is given, in frames: what is
/// longer is a file cut short, which ends there.
const LOST_AT_THE_END: u64 = 2;

/// What a file, or a frame that repeats it, says of the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StreamInfo {
    /// 2 for one or two channels, 4 for more.
    codec: u32,
    /// Samples in each frame but the last.
    block: u32,
    frames: u64,
    /// 0 for whole numbers.
    kind: u32,
    rate: u32,
    bits: u32,
    channels: usize,
}

impl StreamInfo {
    fn parse(bits: &mut Bits) -> Option<StreamInfo> {
        let codec = bits.get(6);
        bits.get(4); // the encoder's preset
        let size = bits.get(4);
        let frames = u64::from(bits.get(32)) | u64::from(bits.get(3)) << 32;
        let kind = bits.get(3);
        let rate = bits.get(18) + 6000;
        let depth = bits.get(5) + 8;
        let channels = bits.get(4) as usize + 1;
        if bits.bit() {
            bits.get(5); // how many of the bits are used
            if bits.bit() {
                for _ in 0..channels {
                    bits.get(6); // its place among the speakers
                }
            }
        }
        // Frames of a length in time or in samples.
        let quarter = rate >> 2;
        let (block, most) = match size {
            0..=3 => (rate * [3, 4, 6, 8][size as usize] >> 5, 16384),
            4..=9 => ([4096, 8192, 16384, 512, 1024, 2048][size as usize - 4], quarter),
            _ => return None,
        };
        (1..=most).contains(&block).then_some(StreamInfo { codec, block, frames, kind, rate, bits: depth, channels })
    }

    /// The same recording: what a frame repeats may leave its length out.
    fn like(&self, other: &StreamInfo) -> bool {
        StreamInfo { frames: 0, ..*self } == StreamInfo { frames: 0, ..*other }
    }
}

struct Header {
    number: u64,
    /// How many samples the last frame has.
    last: Option<u32>,
    info: Option<StreamInfo>,
    /// Its bytes, with the checksum.
    size: usize,
}

impl Header {
    /// `data` starts at a frame.
    fn parse(data: &[u8]) -> Option<Header> {
        if data.first_chunk() != Some(&[0xFF, 0xA0]) {
            return None;
        }
        let mut bits = Bits::new(data);
        bits.get(16);
        let (is_last, has_info, more) = (bits.bit(), bits.bit(), bits.bit());
        let number = u64::from(bits.get(21));
        let last = is_last.then(|| bits.get(14) + 1);
        if is_last {
            bits.get(2);
        }
        let mut info = None;
        if has_info {
            info = Some(StreamInfo::parse(&mut bits)?);
            if bits.get(6) != 0 {
                bits.get(25);
            }
        }
        let end = bits.used().div_ceil(8);
        let size = end + 3;
        if more || size > data.len() || checksum(&data[..end]) != data[end..size] {
            return None;
        }
        Some(Header { number, last, info, size })
    }
}

/// The CRC-24 of OpenPGP, as it is written after what it covers.
fn checksum(data: &[u8]) -> [u8; 3] {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut value = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                value = value << 1 ^ if value >> 31 != 0 { 0x864C_FB00 } else { 0 };
                bit += 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    let crc = data.iter().fold(0xB704_CE00, |crc: u32, &b| crc << 8 ^ TABLE[(crc >> 24) as usize ^ usize::from(b)]);
    [(crc >> 8) as u8, (crc >> 16) as u8, (crc >> 24) as u8]
}

pub fn open(mut source: Input, start: u64) -> Result<(Info, Box<dyn Blocks>)> {
    let end = source.seek(SeekFrom::End(0))?;
    let mut stated = None;
    let mut at = start + 4;
    loop {
        let mut head = [0; 4];
        source.seek(SeekFrom::Start(at))?;
        // (A frame here means that the metadata have no end of their own.)
        if read_up_to(&mut source, &mut head)? < 4 || head[..2] == [0xFF, 0xA0] {
            break;
        }
        let (kind, size) = (head[0] & 0x7F, u32::from_le_bytes([head[1], head[2], head[3], 0]));
        at += 4;
        if kind == 0 {
            break;
        }
        if kind == 1 && (4..=256).contains(&size) {
            let mut body = vec![0; size as usize];
            let got = read_up_to(&mut source, &mut body)?;
            if let Some((body, crc)) = body[..got].split_last_chunk::<3>()
                && checksum(body) == *crc
            {
                stated = stated.or(StreamInfo::parse(&mut Bits::new(body)));
            }
        }
        at += u64::from(size);
        if at >= end {
            break;
        }
    }
    let mut file = File {
        window: Window::new(source),
        audio: at,
        end,
        block: stated.map_or(1, |s| u64::from(s.block)),
        info: stated,
        decoder: Decoder::default(),
        total: u64::MAX,
        next: 0,
        silence: 0,
        largest: 0,
    };
    let mut first = file.find(at, end, 0..u64::MAX)?;
    if first.is_none() && at > start + 4 {
        // (A wrong length among the metadata sent it astray.)
        first = file.find(start + 4, end, 0..u64::MAX)?;
    }
    let Some((place, header)) = first else { return invalid("a TAK file with no audio") };
    let Some(info) = stated.or(header.info) else { return invalid("a TAK file that does not say its format") };
    if info.kind != 0 || !matches!((info.codec, info.channels), (2, 1..=2) | (4, 1..=6)) {
        return unsupported(format!("TAK of kind {}.{} with {} channels", info.codec, info.kind, info.channels));
    }
    if !matches!(info.bits, 8 | 16 | 24) {
        return unsupported(format!("TAK of {} bits", info.bits));
    }
    if header.number == 0 {
        file.audio = place;
    }
    (file.info, file.block) = (Some(info), u64::from(info.block));
    file.decoder = Decoder::new(info.rate, info.bits, info.channels, info.codec == 4);
    file.total = if info.frames > 0 { info.frames } else { file.last_frame()? };
    file.restart(file.audio, 0)?;
    let info = Info {
        format: Format::Tak,
        rate: info.rate,
        channels: info.channels,
        bits: info.bits,
        float: false,
        dsd: false,
        lossless: true,
        frames: file.total,
    };
    Ok((info, Box::new(file)))
}

struct File {
    window: Window,
    /// Where the first frame is, and where the file ends.
    audio: u64,
    end: u64,
    info: Option<StreamInfo>,
    block: u64,
    decoder: Decoder,
    total: u64,
    /// The next frame of sound to come out.
    next: u64,
    /// Frames of silence to give first: what was damaged.
    silence: u64,
    /// The longest frame read so far.
    largest: usize,
}

impl File {
    fn restart(&mut self, at: u64, next: u64) -> Result<()> {
        (self.next, self.silence) = (next, 0);
        self.window.restart(at)
    }

    /// The first frame that starts from `at` on and before `end`, and holds
    /// sound of the part `like`.
    fn find(&mut self, at: u64, end: u64, like: std::ops::Range<u64>) -> Result<Option<(u64, Header)>> {
        self.window.restart(at)?;
        loop {
            self.window.fill(HEAD)?;
            if self.window.position() >= end || self.window.ahead().len() < LEAST {
                return Ok(None);
            }
            if self.window.sync(|w| w == [0xFF, 0xA0]).is_none() {
                continue;
            }
            let place = self.window.position();
            self.window.fill(HEAD)?;
            if place < end
                && let Some(header) = Header::parse(self.window.ahead())
                && like.contains(&(header.number * self.block))
                && header.info.is_none_or(|i| self.info.is_none_or(|own| own.like(&i)))
            {
                return Ok(Some((place, header)));
            }
            self.window.skip(1);
        }
    }

    /// Decodes the frame at the next place, if it is the one that comes and
    /// is whole; returns its bytes and samples.
    fn frame(&mut self, out: &mut Vec<i32>) -> Result<Option<(usize, u64)>> {
        self.window.fill(HEAD)?;
        let Some(header) = Header::parse(self.window.ahead()) else { return Ok(None) };
        if header.number * self.block != self.next
            || header.info.is_some_and(|i| self.info.is_some_and(|own| !own.like(&i)))
        {
            return Ok(None);
        }
        let samples = header.last.map_or(self.block, u64::from);
        let mut wanted = (self.largest + self.largest / 4).clamp(CHUNK / 2, LARGEST);
        loop {
            let all = !self.window.fill(wanted)?;
            let data = &self.window.ahead()[header.size..];
            let read = self.decoder.decode(data, samples as usize, out);
            if let Some(read) = read
                && let Some(crc) = data.get(read..read + 3)
            {
                if checksum(&data[..read]) != *crc {
                    return Ok(None);
                }
                let bytes = header.size + read + 3;
                self.largest = self.largest.max(bytes);
                return Ok(Some((bytes, samples)));
            }
            if all || wanted >= LARGEST {
                return Ok(None);
            }
            wanted *= 2;
        }
    }

    /// The number past the last frame of sound in the file.
    fn last_frame(&mut self) -> Result<u64> {
        let mut back = 4 * CHUNK as u64;
        loop {
            let from = self.end.saturating_sub(back).max(self.audio);
            let (mut at, mut last) = (from, None);
            while let Some((place, header)) = self.find(at, self.end, 0..u64::MAX)? {
                last = Some(header.number * self.block + header.last.map_or(self.block, u64::from));
                at = place + header.size as u64;
            }
            if last.is_some() || from == self.audio || back > 16 << 20 {
                return Ok(last.unwrap_or(0));
            }
            back *= 8;
        }
    }
}

impl Blocks for File {
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        loop {
            if self.silence > 0 {
                let frames = self.silence.min(4096);
                self.silence -= frames;
                self.next += frames;
                out.resize(frames as usize * self.info.map_or(1, |i| i.channels), 0);
                return Ok(true);
            }
            if self.next >= self.total {
                return Ok(false);
            }
            if let Some((bytes, samples)) = self.frame(out)? {
                self.window.skip(bytes);
                self.next += samples;
                return Ok(true);
            }
            // Damage: on from the next frame, with silence up to it. (After
            // a last frame shorter than the rest nothing can come.)
            out.clear();
            let next = self.next;
            let left = self.total - next;
            match self.find(self.window.position() + 1, self.end, next..self.total)? {
                Some((_, header)) => self.silence = header.number * self.block - next,
                None if left <= LOST_AT_THE_END * self.block => self.silence = left,
                None => return Ok(false),
            }
        }
    }

    fn seek(&mut self, frame: u64) -> Result<u64> {
        // The two ends of what may hold it: (place, first frame of sound).
        let mut low = (self.audio, 0);
        let mut high = (self.end, self.total);
        // Halving, guessing where it should be by the sizes, until it is near.
        while frame - low.1 > 2 * self.block && high.0 - low.0 > CHUNK as u64 / 2 {
            let part = (frame - low.1).saturating_sub(self.block) as f64 / (high.1 - low.1).max(1) as f64;
            let guess = low.0 + ((high.0 - low.0) as f64 * part.clamp(0.02, 0.98)) as u64;
            match self.find(guess, high.0, low.1..high.1)? {
                Some((place, header)) if header.number * self.block <= frame => {
                    if place <= low.0 {
                        break;
                    }
                    low = (place, header.number * self.block);
                }
                Some((_, header)) => high = (guess, header.number * self.block),
                None => high = (guess, high.1),
            }
        }
        // And from there one by one.
        while low.1 + self.block <= frame
            && let Some((place, header)) = self.find(low.0 + 1, high.0, low.1 + 1..frame + 1)?
        {
            low = (place, header.number * self.block);
        }
        self.restart(low.0, low.1)?;
        Ok(self.next)
    }
}
