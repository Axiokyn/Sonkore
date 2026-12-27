//! The FLAC file: "fLaC", its metadata and the frames one after another.
//! Nothing says where each frame starts but itself: its sync code, its
//! number and its two checksums.

use super::{Bad, Decoded, Decoder, Header, StreamInfo};
use crate::window::{CHUNK, Window};
use crate::{Blocks, Format, Info, Input, Result, invalid, read_up_to};
use std::io::SeekFrom;

/// Longest silence that a lost end of the file is given, in blocks: what is
/// longer is a file cut short, which ends there.
const LOST_AT_THE_END: u64 = 2;

pub(crate) fn open(mut source: Input, start: u64) -> Result<(Info, Box<dyn Blocks>)> {
    let end = source.seek(SeekFrom::End(0))?;
    let mut stated = None;
    let mut points = Vec::new();
    let mut after_info = start + 4;
    let mut at = start + 4;
    loop {
        let mut head = [0; 4];
        source.seek(SeekFrom::Start(at))?;
        if read_up_to(&mut source, &mut head)? < 4 || head[0] == 0xFF {
            break;
        }
        let size = u64::from(u32::from_be_bytes([0, head[1], head[2], head[3]]));
        let kind = head[0] & 0x7F;
        if kind == 0 && stated.is_none() {
            let mut body = [0; 34];
            if size >= 34 && read_up_to(&mut source, &mut body)? == 34 {
                stated = StreamInfo::parse(&body);
                after_info = at + 4 + size;
            }
        } else if kind == 3 {
            // (Longer than any real one: a point every half second for a day.)
            let mut body = vec![0; size.min(18 * 200_000) as usize];
            let got = read_up_to(&mut source, &mut body)?;
            points = body[..got].as_chunks::<18>().0.iter().filter_map(seek_point).collect();
        }
        at += 4 + size;
        if head[0] & 0x80 != 0 || at >= end {
            break;
        }
    }
    // (With no STREAMINFO the first frame tells: they are all alike.)
    let known = stated.unwrap_or(StreamInfo {
        blocks: [0, 0],
        largest: 0,
        rate: 0,
        channels: 0,
        bits: 0,
        frames: 0,
        md5: [0; 16],
    });
    let mut file = File {
        window: Window::new(source),
        audio: at,
        end,
        decoder: Decoder::new(known),
        channels: 0,
        first: 0,
        total: 0,
        next: 0,
        silence: 0,
        points,
    };
    // Where the metadata say, or a wrong length among them sent it astray.
    let mut found = file.find(at, end, None)?;
    if found.is_none_or(|(_, first)| first.start > 0) && after_info < at {
        found = file.find(after_info, end, None)?;
    }
    let Some((place, first)) = found else { return invalid("a FLAC file with no audio") };
    // A recording cut from a longer one does not start at 0; but when what
    // is before that frame is not metadata, it is a damaged start.
    file.first = if place == at { first.start } else { 0 };
    if first.start == file.first {
        file.audio = place;
    }
    // The frames are what is played: they rule over STREAMINFO.
    let mut stream = known;
    stream.rate = first.rate.unwrap_or(known.rate);
    stream.channels = first.channels;
    stream.bits = first.bits.unwrap_or(known.bits);
    if stated.is_none() || (stream.blocks[0] == stream.blocks[1] && first.start == 0) {
        stream.blocks = [first.block as u32; 2];
    }
    if stream.rate == 0 || stream.bits == 0 {
        return invalid("a FLAC file that does not say its format");
    }
    file.decoder = Decoder::new(stream);
    file.channels = stream.channels;
    let last = file.last_frame()?;
    file.total = known.frames.max(last.saturating_sub(file.first));
    file.restart(file.audio, 0)?;
    let info = Info {
        format: Format::Flac,
        rate: stream.rate,
        channels: stream.channels,
        bits: stream.bits,
        float: false,
        dsd: false,
        lossless: true,
        frames: file.total,
    };
    Ok((info, Box::new(file)))
}

/// A SEEKTABLE's point: a frame of sound and how far from the first frame
/// the one that holds it is.
fn seek_point(point: &[u8; 18]) -> Option<(u64, u64)> {
    let number = |at: usize| u64::from_be_bytes(std::array::from_fn(|i| point[at + i]));
    (number(0) != u64::MAX).then(|| (number(0), number(8)))
}

struct File {
    window: Window,
    /// Where the first frame is, and where the file ends.
    audio: u64,
    end: u64,
    decoder: Decoder,
    channels: usize,
    /// What the first frame's own numbering starts at.
    first: u64,
    total: u64,
    /// The next frame of sound to come out.
    next: u64,
    /// Frames of silence to give first: what was damaged.
    silence: u64,
    points: Vec<(u64, u64)>,
}

impl File {
    fn restart(&mut self, at: u64, next: u64) -> Result<()> {
        (self.next, self.silence) = (next, 0);
        self.window.restart(at)
    }

    /// Decodes the frame at the next place, reading as much as it takes.
    fn frame(&mut self, out: &mut Vec<i32>) -> Result<std::result::Result<Decoded, Bad>> {
        let mut wanted = (self.decoder.info().largest as usize + 1).clamp(16 << 10, 1 << 20);
        loop {
            let all = !self.window.fill(wanted)?;
            match self.decoder.decode(self.window.ahead(), out) {
                // (No frame is longer: 8 channels of 65536 samples of 32 bits.)
                Err(Bad::Short) if !all && wanted < 4 << 20 => wanted *= 2,
                other => return Ok(other),
            }
        }
    }

    /// The first whole, undamaged frame that starts from `at` on and before
    /// `end`; with `like`, only one as the stream's and of that part of it.
    fn find(&mut self, at: u64, end: u64, like: Option<std::ops::Range<u64>>) -> Result<Option<(u64, Header)>> {
        self.restart(at, self.next)?;
        let info = *self.decoder.info();
        let mut samples = Vec::new();
        while self.window.position() < end && self.window.fill(16)? {
            if self.window.sync(|w| w[0] == 0xFF && w[1] & 0xFE == 0xF8).is_none() {
                continue;
            }
            if self.window.position() >= end {
                break;
            }
            self.window.fill(16)?;
            let header = Header::parse(self.window.ahead(), &info).filter(|h| {
                like.as_ref().is_none_or(|part| {
                    part.contains(&h.start)
                        && h.channels == info.channels
                        && h.rate.is_none_or(|r| r == info.rate)
                        && h.bits.is_none_or(|b| b == info.bits)
                })
            });
            if header.is_some() {
                samples.clear();
                if let Ok(frame) = self.frame(&mut samples)? {
                    return Ok(Some((self.window.position(), frame.header)));
                }
            }
            self.window.skip(1);
        }
        Ok(None)
    }

    /// The number past the last frame of sound in the file.
    fn last_frame(&mut self) -> Result<u64> {
        let mut back = 2 * CHUNK as u64;
        loop {
            let from = self.end.saturating_sub(back).max(self.audio);
            let (mut at, mut last) = (from, None);
            while let Some((place, header)) = self.find(at, self.end, Some(0..u64::MAX))? {
                last = Some(header.start + header.block as u64);
                at = place + 1;
            }
            if let Some(last) = last {
                return Ok(last);
            }
            if from == self.audio || back > 16 << 20 {
                return Ok(0);
            }
            back *= 8;
        }
    }

    /// Samples as the stream's: a frame with other channels is made to fit.
    fn fit(&self, out: &mut Vec<i32>, had: usize) {
        if had == self.channels {
            return;
        }
        let fitted: Vec<i32> = out
            .chunks_exact(had)
            .flat_map(|frame| {
                (0..self.channels).map(move |c| if had == 1 { frame[0] } else { frame.get(c).copied().unwrap_or(0) })
            })
            .collect();
        *out = fitted;
    }
}

impl Blocks for File {
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        loop {
            if self.silence > 0 {
                let frames = self.silence.min(4096);
                self.silence -= frames;
                self.next += frames;
                out.resize(frames as usize * self.channels, 0);
                return Ok(true);
            }
            if let Ok(frame) = self.frame(out)? {
                self.window.skip(frame.bytes);
                self.next += frame.header.block as u64;
                self.fit(out, frame.header.channels);
                return Ok(true);
            }
            // Damage: on from the next good frame, with silence up to it.
            let part = self.first + self.next..self.first + self.total.max(self.next + 1);
            let next = self.next;
            let block = u64::from(self.decoder.info().blocks[1]).max(1);
            match self.find(self.window.position() + 1, self.end, Some(part))? {
                Some((_, header)) => self.silence = header.start - self.first - next,
                None if self.total.saturating_sub(next) <= LOST_AT_THE_END * block => {
                    self.silence = self.total.saturating_sub(next);
                }
                None => {}
            }
            if self.silence == 0 && self.window.position() >= self.end {
                return Ok(false);
            }
            if self.silence == 0 && self.window.ahead().len() < 16 {
                return Ok(false);
            }
        }
    }

    fn seek(&mut self, frame: u64) -> Result<u64> {
        let wanted = self.first + frame;
        let block = u64::from(self.decoder.info().blocks[1]).max(16);
        // The two ends of what may hold it: (place, first frame of sound).
        let mut low = (self.audio, self.first);
        let mut high = (self.end, self.first + self.total);
        let points =
            || self.points.iter().map(|&(start, at)| (self.audio.saturating_add(at), start.saturating_add(self.first)));
        let before = points().filter(|p| p.1 <= wanted && p.0 < self.end).max_by_key(|p| p.1);
        let after = points().filter(|p| p.1 > wanted && p.0 < self.end).min_by_key(|p| p.1);
        // (A table that lies is only a bad guess.)
        if let Some((at, _)) = before
            && let Some((place, header)) = self.find(at, at + 1, Some(low.1..wanted + 1))?
        {
            low = (place, header.start);
        }
        if let Some((at, _)) = after
            && at > low.0
            && let Some((_, header)) = self.find(at, at + 1, Some(wanted + 1..high.1))?
        {
            high = (at, header.start);
        }
        // Halving, guessing where it should be by the sizes, until it is near.
        while wanted - low.1 > 4 * block && high.0 - low.0 > CHUNK as u64 / 2 {
            let part = (wanted - low.1).saturating_sub(2 * block) as f64 / (high.1 - low.1).max(1) as f64;
            let room = high.0 - low.0;
            let guess = low.0 + (room as f64 * part.clamp(0.02, 0.98)) as u64;
            match self.find(guess, high.0, Some(low.1..high.1))? {
                Some((place, header)) if header.start <= wanted => {
                    if place <= low.0 {
                        break;
                    }
                    low = (place, header.start);
                }
                Some((_, header)) => high = (guess, header.start),
                None => high = (guess, high.1),
            }
        }
        self.restart(low.0, low.1 - self.first)?;
        Ok(self.next)
    }
}
