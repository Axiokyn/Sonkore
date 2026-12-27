//! WMA files (ASF). Its packets hold no fixed amount of sound, and only
//! roughly say when theirs is heard: where each one is comes from counting
//! those before it, as far as playing or a seek got.

use sonkore_lossless::{Error, Input, Result};
use sonkore_wma::{Decoder, Index, asf};

use crate::reader::Reader;
use crate::track::{Codec, Found, Packet, Packets, Place, Samples};
use crate::{Info, invalid};

pub fn open(reader: Reader, start: u64) -> Result<Found> {
    if start != 0 {
        return invalid("WMA after something else");
    }
    let mut source = reader.into_source();
    source.rewind()?;
    let mut file = asf::Reader::open(source).map_err(wrong)?;
    let decoder = Decoder::new(file.format()).map_err(wrong)?;
    let about = decoder.info().clone();
    let (rate, channels) = crate::check(about.rate.into(), about.channels as u32)?;
    let said = file.duration();
    // The last packets, to tell whether the file has all that it says.
    let mut last = 0;
    let end = file.packet_at(u64::MAX).map_err(wrong)?;
    file.seek(end).map_err(wrong)?;
    let mut data = Vec::new();
    while let Some(time) = file.next(&mut data).map_err(wrong)? {
        last = time;
    }
    file.seek(0).map_err(wrong)?;
    let index = Index::new(file.format()).map_err(wrong)?;
    let lead = about.delay as i64;
    let mut packets = Objects { file, index, whole: false, starts: Vec::new(), number: 0, lead, length: i64::MAX };
    // The header counts in ms, and the last one is not whole.
    let said = said.map(|ms| ((u128::from(ms) + 1) * u128::from(rate) / 1000) as u64);
    let lacks = |frames: u64| last.saturating_add(CUT) < frames.saturating_mul(1000) / u64::from(rate);
    let frames = match said {
        Some(frames) if !lacks(frames) => frames,
        // One recorded live, or cut short: counted whole.
        _ => {
            while packets.step(&mut data)? {}
            packets.go(0)?;
            packets.index.frames().saturating_sub(about.delay as u64)
        }
    };
    packets.length = frames as i64;
    let info = Info {
        codec: about.kind,
        rate,
        channels,
        bits: about.bits,
        float: !about.lossless,
        lossless: about.lossless,
        frames: Some(frames),
    };
    let shift = if about.lossless { 32 - about.bits } else { 0 };
    Ok(Found { info, codec: Box::new(Wma { decoder, shift }), packets: Box::new(packets) })
}

/// How long before the time a file says it ends its last packet may be, in
/// ms: later, it is a file cut short.
const CUT: u64 = 500;

fn wrong(e: sonkore_wma::Error) -> Error {
    match e {
        sonkore_wma::Error::Io(e) => e.into(),
        sonkore_wma::Error::Unsupported(why) => Error::Unsupported(why.into()),
        sonkore_wma::Error::Invalid(why) => Error::Invalid(why.into()),
    }
}

struct Wma {
    decoder: Decoder,
    /// To the left, for whole samples to be of 32 bits.
    shift: u32,
}

impl Wma {
    fn shifted(&self, out: &mut [i32]) {
        out.iter_mut().for_each(|sample| *sample <<= self.shift);
    }
}

// (A damaged packet gives nothing. As the place of each one is where it ends,
// what is missing is silence.)
impl Codec for Wma {
    fn speakers(&self) -> u32 {
        self.decoder.info().mask
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        match out {
            Samples::Int(samples) => {
                let start = samples.len();
                let frames = self.decoder.decode_exact(packet, samples).unwrap_or(0);
                self.shifted(&mut samples[start..]);
                frames
            }
            Samples::Float(samples) => self.decoder.decode(packet, samples).unwrap_or(0),
        }
    }

    fn frames(&mut self, _packet: &[u8]) -> usize {
        // Only its container can tell.
        0
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn finish(&mut self, out: &mut Samples) -> usize {
        match out {
            Samples::Int(samples) => {
                let start = samples.len();
                let frames = self.decoder.finish_exact(samples);
                self.shifted(&mut samples[start..]);
                frames
            }
            Samples::Float(samples) => self.decoder.finish(samples),
        }
    }
}

/// The media objects of the file, each with a packet of the codec or more.
struct Objects {
    file: asf::Reader<Input>,
    /// Where the sound of those read so far is.
    index: Index,
    /// It has them all, and what the decoder gives after the last one.
    whole: bool,
    /// Where each of those starts: the data packet, and how many others
    /// start in it before.
    starts: Vec<(u64, u32)>,
    /// The next one to read.
    number: usize,
    /// Frames before the music.
    lead: i64,
    length: i64,
}

impl Objects {
    /// The next object, counted if it is the first time.
    fn step(&mut self, data: &mut Vec<u8>) -> Result<bool> {
        if self.file.next(data).map_err(wrong)?.is_none() {
            if self.number == self.starts.len() && !self.whole {
                self.index.finish();
                self.whole = true;
            }
            return Ok(false);
        }
        if self.number == self.starts.len() {
            let place = self.file.place();
            let before = self.starts.last().filter(|start| start.0 == place).map_or(0, |start| start.1 + 1);
            self.starts.push((place, before));
            self.index.add(data);
        }
        self.number += 1;
        Ok(true)
    }

    /// Makes one of those known the next one, or the one after them.
    fn go(&mut self, number: usize) -> Result<()> {
        if number == self.number {
            return Ok(());
        }
        let after = number == self.starts.len();
        let (place, before) = self.starts.get(number.saturating_sub(after.into())).copied().unwrap_or((0, 0));
        self.file.seek(place).map_err(wrong)?;
        let mut data = Vec::new();
        for _ in 0..before + u32::from(after && number > 0) {
            self.file.next(&mut data).map_err(wrong)?;
        }
        self.number = number;
        Ok(())
    }
}

impl Packets for Objects {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        data.clear();
        if !self.step(data)? {
            return Ok(None);
        }
        let end = self.index.end(self.number - 1) as i64 - self.lead;
        Ok(Some(Packet::at(Place::End(end), 0..self.length)))
    }

    fn end(&self) -> Option<i64> {
        self.whole.then(|| self.index.frames() as i64 - self.lead)
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let frame = (frame + self.lead).max(0) as u64;
        if self.index.frames() <= frame {
            self.go(self.starts.len())?;
            let mut data = Vec::new();
            while self.index.frames() <= frame && self.step(&mut data)? {}
        }
        self.go(self.index.start(frame))
    }
}
