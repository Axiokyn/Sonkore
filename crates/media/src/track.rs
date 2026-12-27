//! What a container and a decoder are to each other, and what makes sound of
//! the two: the packets in order, each at its place, only what the file says
//! is to be heard, and any frame to start from.
//!
//! Places are frames of the finished sound: 0 is the first one heard. What
//! an encoder puts in front (its delay) lies before 0.

use std::ops::Range;

use sonkore_lossless::Result;

use crate::Info;
use crate::speakers::Speakers;

/// Decoded, interleaved, in the order of WAV files.
pub enum Samples {
    /// s32, left-justified.
    Int(Vec<i32>),
    /// Full scale is 1.0.
    Float(Vec<f64>),
}

const FULL_SCALE: f64 = 2_147_483_648.0;

impl Samples {
    pub fn new(float: bool) -> Samples {
        if float { Samples::Float(Vec::new()) } else { Samples::Int(Vec::new()) }
    }

    pub fn clear(&mut self) {
        match self {
            Samples::Int(v) => v.clear(),
            Samples::Float(v) => v.clear(),
        }
    }

    pub fn integers(&mut self, samples: impl Iterator<Item = i32>) {
        match self {
            Samples::Int(v) => v.extend(samples),
            Samples::Float(v) => v.extend(samples.map(|s| f64::from(s) / FULL_SCALE)),
        }
    }

    pub fn floats(&mut self, samples: impl Iterator<Item = f64>) {
        match self {
            Samples::Int(v) => v.extend(samples.map(to_i32)),
            Samples::Float(v) => v.extend(samples),
        }
    }
}

fn to_i32(sample: f64) -> i32 {
    // (`as` clips.)
    (sample * FULL_SCALE).round_ties_even() as i32
}

pub trait Codec: Send {
    /// Appends a packet's sound and returns its frames. One that cannot be
    /// decoded is silence of its length: never noise, and what follows stays
    /// in its place.
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize;
    /// The frames `decode` would give, for a container to count.
    fn frames(&mut self, packet: &[u8]) -> usize;
    /// Frames to decode, and drop, before the one a seek goes to.
    fn preroll(&self) -> u64 {
        0
    }
    /// Those frames begin at a multiple of this many, counted from the start
    /// of the stream, for the sound to be the same as when playing up to there.
    fn step(&self) -> u64 {
        1
    }
    /// Whether that was enough: false if what comes out still lacks something
    /// said before.
    fn settled(&self) -> bool {
        true
    }
    /// The speaker of each channel, as in a WAV's header; 0 if it is not
    /// known, or as usual.
    fn speakers(&self) -> u32 {
        0
    }
    /// The next packet does not follow the last one.
    fn reset(&mut self) {}
    /// There are no more packets: appends the sound that waited for one, and
    /// returns its frames.
    fn finish(&mut self, _out: &mut Samples) -> usize {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The packet's first frame.
    Start(i64),
    /// The frame after its last.
    End(i64),
    /// Right after the packet before.
    Follows,
    /// Not known yet: decoded for the ones after it, not heard.
    Unknown,
}

pub struct Packet {
    pub place: Place,
    /// The part of the sound that this packet may fill.
    pub heard: Range<i64>,
    /// Frames at its end that are not heard.
    pub discard: usize,
    /// Another decoder from this packet on.
    pub codec: Option<Box<dyn Codec>>,
    /// Something is missing before it: the decoder starts anew.
    pub apart: bool,
}

impl Packet {
    pub fn at(place: Place, heard: Range<i64>) -> Packet {
        Packet { place, heard, discard: 0, codec: None, apart: false }
    }
}

pub trait Packets: Send {
    /// Puts the next packet into `data` (emptied first). None at the end.
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>>;
    /// Makes the next packet one that holds `frame`, or one before it. The
    /// place of the first packets whose place is known is at most `frame`.
    fn seek(&mut self, frame: i64) -> Result<()>;

    /// Once there are no more, where what the decoder still gives ends, if it
    /// is not known by where it starts.
    fn end(&self) -> Option<i64> {
        None
    }
}

/// What a container found.
pub struct Found {
    pub info: Info,
    pub codec: Box<dyn Codec>,
    pub packets: Box<dyn Packets>,
}

pub struct Track {
    codec: Box<dyn Codec>,
    packets: Box<dyn Packets>,
    info: Info,
    /// For what does not have the usual ones, and the sound before it.
    speakers: Option<(Speakers, Samples)>,
    channels: usize,
    length: Option<u64>,
    data: Vec<u8>,
    block: Samples,
    /// The samples of `block` to hand out.
    ready: Range<usize>,
    /// Frames of silence to hand out before them: a hole in the file.
    hole: u64,
    /// Where the next packet starts, once known.
    place: Option<i64>,
    /// The next frame to hand out.
    position: u64,
    ended: bool,
    /// Where the stream starts, looked up by the first seek that needs it.
    origin: Option<i64>,
    /// Packets before this one are passed over after a seek, not decoded.
    enter: Option<i64>,
    /// The frames decoded before the one a seek went to, until it is reached.
    preroll: Option<u64>,
}

/// How much further back a seek goes when the codec has not settled, and the
/// furthest.
const FURTHER: u64 = 8;
const FURTHEST: u64 = 1 << 20;
/// Before the start of any stream.
const FAR: i64 = 1 << 40;

impl Track {
    pub fn new(found: Found) -> Track {
        let mut info = found.info;
        let speakers = Speakers::new(found.codec.speakers(), info.channels);
        if let Some(speakers) = &speakers {
            info.channels = speakers.channels;
            info.lossless &= speakers.exact();
        }
        Track {
            speakers: speakers.map(|speakers| (speakers, Samples::new(info.float))),
            channels: info.channels,
            length: info.frames,
            block: Samples::new(info.float),
            info,
            codec: found.codec,
            packets: found.packets,
            data: Vec::new(),
            ready: 0..0,
            hole: 0,
            place: Some(0),
            position: 0,
            ended: false,
            origin: None,
            enter: None,
            preroll: None,
        }
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Fills the block with what the decoder gives; its frames.
    fn decoded(&mut self, decode: impl FnOnce(&mut dyn Codec, &[u8], &mut Samples) -> usize) -> i64 {
        self.block.clear();
        let Some((speakers, plain)) = &mut self.speakers else {
            return decode(&mut *self.codec, &self.data, &mut self.block) as i64;
        };
        plain.clear();
        let frames = decode(&mut *self.codec, &self.data, plain);
        speakers.apply(plain, &mut self.block);
        frames as i64
    }

    /// Decodes until there is something to hand out; false at the end.
    fn refill(&mut self) -> Result<bool> {
        while self.hole == 0 && self.ready.is_empty() {
            if self.ended || self.length.is_some_and(|length| self.position >= length) {
                return Ok(false);
            }
            let Some(packet) = self.packets.next(&mut self.data)? else {
                self.ended = true;
                let frames = self.decoded(|codec, _, out| codec.finish(out));
                let start = self.packets.end().map(|end| end - frames).or(self.place);
                if let Some(start) = start {
                    self.hand_out(start, start.max(self.position as i64), start + frames);
                }
                continue;
            };
            if let Some(codec) = packet.codec {
                self.codec = codec;
            }
            if packet.apart {
                self.codec.reset();
            }
            if let Some(enter) = self.enter {
                let start = match packet.place {
                    Place::Start(start) => Some(start),
                    Place::Follows => self.place,
                    Place::End(_) | Place::Unknown => None,
                };
                if let Some(start) = start {
                    let frames = self.codec.frames(&self.data) as i64;
                    // (Some files round where each packet starts.)
                    if start + frames / 2 < enter {
                        self.place = Some(start + frames);
                        continue;
                    }
                }
                self.enter = None;
            }
            let frames = self.decoded(|codec, data, out| codec.decode(data, out));
            let start = match packet.place {
                Place::Start(start) => start,
                Place::End(end) => end - frames,
                Place::Follows => match self.place {
                    Some(place) => place,
                    None => continue,
                },
                Place::Unknown => {
                    self.place = None;
                    continue;
                }
            };
            self.place = Some(start + frames);
            let wanted = self.position as i64;
            let from = start.max(packet.heard.start).max(wanted);
            let to = (start + frames - packet.discard as i64).min(packet.heard.end);
            if from < to {
                if let Some(preroll) = self.preroll.take()
                    && !self.codec.settled()
                    && preroll * FURTHER <= FURTHEST
                {
                    self.go(self.position, preroll * FURTHER)?;
                    continue;
                }
                self.hand_out(start, from, to);
            }
        }
        Ok(true)
    }

    /// The part of `block`, whose first frame is `start`, that is heard: none
    /// before the next frame wanted.
    fn hand_out(&mut self, start: i64, from: i64, to: i64) {
        if from < to {
            self.hole = (from - self.position as i64) as u64;
            self.ready = (from - start) as usize * self.channels..(to - start) as usize * self.channels;
        }
    }

    pub fn read<T: Copy>(
        &mut self,
        out: &mut [T],
        silence: T,
        integer: impl Fn(i32) -> T,
        float: impl Fn(f64) -> T,
    ) -> Result<usize> {
        let mut frames = out.len() / self.channels;
        if let Some(length) = self.length {
            frames = frames.min(usize::try_from(length.saturating_sub(self.position)).unwrap_or(usize::MAX));
        }
        let mut out = &mut out[..frames * self.channels];
        while !out.is_empty() && self.refill()? {
            let n = if self.hole > 0 {
                let n = usize::try_from(self.hole).unwrap_or(usize::MAX).min(out.len() / self.channels);
                out[..n * self.channels].fill(silence);
                self.hole -= n as u64;
                n * self.channels
            } else {
                let n = self.ready.len().min(out.len());
                let ready = self.ready.start..self.ready.start + n;
                match &self.block {
                    Samples::Int(v) => out.iter_mut().zip(&v[ready]).for_each(|(o, &s)| *o = integer(s)),
                    Samples::Float(v) => out.iter_mut().zip(&v[ready]).for_each(|(o, &s)| *o = float(s)),
                }
                self.ready.start += n;
                n
            };
            self.position += (n / self.channels) as u64;
            out = &mut out[n..];
        }
        Ok(frames - out.len() / self.channels)
    }

    pub fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        self.read(out, 0, |s| s, to_i32)
    }

    pub fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        self.read(out, 0.0, |s| f64::from(s) / FULL_SCALE, |s| s)
    }

    pub fn seek(&mut self, frame: u64) -> Result<u64> {
        let frame = frame.min(self.length.unwrap_or(1 << 48));
        self.go(frame, self.codec.preroll())?;
        Ok(frame)
    }

    /// Goes to a frame, to decode from `preroll` before it.
    fn go(&mut self, frame: u64, preroll: u64) -> Result<()> {
        self.ready = 0..0;
        self.hole = 0;
        self.position = frame;
        self.place = None;
        self.ended = false;
        self.codec.reset();
        let mut from = frame as i64 - preroll as i64;
        self.enter = None;
        self.preroll = None;
        let step = self.codec.step() as i64;
        if step > 1
            && let Some(origin) = self.origin()?
        {
            from = origin + (from - origin).max(0) / step * step;
            self.enter = Some(from);
            self.preroll = Some(preroll).filter(|_| from > origin);
        }
        self.packets.seek(from)
    }

    fn origin(&mut self) -> Result<Option<i64>> {
        if self.origin.is_none() {
            self.packets.seek(-FAR)?;
            if let Some(Packet { place: Place::Start(start), .. }) = self.packets.next(&mut self.data)? {
                self.origin = Some(start);
            }
        }
        Ok(self.origin)
    }
}
