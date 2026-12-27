//! DTS (ETSI TS 102 114): the core and its extensions (DTS-ES, 96/24, High
//! Resolution), Master Audio, which is lossless, and Express, for low bit
//! rates.
//!
//! What is not lossless comes out as the standard's formulas give, in double
//! precision and without rounding, dither or limits: a full wave is ±1.0, and
//! a louder one is louder. Neither the mixes into fewer channels nor the
//! compression of the dynamic range that a stream may ask for are applied.

mod bits;
mod core;
pub mod dtshd;
mod exss;
mod fixed;
mod header;
mod huffman;
mod lbr;
mod number;
mod output;
mod speaker;
mod split;
mod synth;
mod tables;
mod xll;

use crate::core::sound::{Exact, Real, Sound};
use crate::core::{Core, MOST, More};
use exss::Substream;
pub use header::{Header, Packing};
use lbr::Lbr;
use output::Output;
pub use split::packets;
use xll::{Found, Xll};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// A kind of DTS that is not decoded here.
    Unsupported(&'static str),
    /// Not DTS, or damaged.
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(why) | Error::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// What the decoder gives, the same for all of the stream.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Info {
    pub rate: u32,
    pub channels: usize,
    /// The speaker of each channel, as in the header of a WAV
    /// (`dwChannelMask`).
    pub mask: u32,
    /// Most frames of sound that come out of a packet.
    pub frame: usize,
    /// Of a lossless stream, the bits of its samples: 16 or 24, as they are
    /// stored; those that really have less end in zeros. 0 for the others.
    pub bits: u32,
    pub lossless: bool,
    /// "DTS", "DTS-ES", "DTS 96/24", "DTS-HD HRA", "DTS-HD MA" or
    /// "DTS Express".
    pub kind: &'static str,
}

/// The loudest a sample can be, 18 dB over full scale: past it the packet is
/// damaged, whatever it says.
const LOUDEST: f64 = 8.0;

const NOTHING: Error = Error::Invalid("not a DTS packet");
const WAITING: Error = Error::Invalid("DTS-HD Master Audio before its first whole frame");
const CHANGED: Error = Error::Unsupported("DTS whose rate or frames change midway");

pub struct Decoder {
    info: Info,
    output: Output,
    /// The core's rate, or that of the lowest band of a lossless stream.
    base_rate: u32,
    substream: Substream,
    /// The core frame, unpacked.
    plain: Vec<u8>,
    way: Way,
}

/// What decodes the stream.
enum Way {
    Core(Box<Lossy>),
    Lossless(Box<Lossless>),
    Express(Box<Lbr>),
}

struct Lossy {
    core: Core<f64>,
    real: Real,
    sound: Sound<f64>,
    double: bool,
}

struct Lossless {
    core: Core<i32>,
    exact: Exact,
    sound: Sound<i32>,
    xll: Xll,
    double: bool,
    /// The last packet gave the core its past.
    settled: bool,
}

/// Where a packet has its two parts.
struct Pieces<'a> {
    /// The core frame is in `Decoder::plain`.
    core: bool,
    substream: &'a [u8],
}

impl Decoder {
    /// `first`: the first packets of the stream (a few), looked into so that
    /// [`info`](Decoder::info) is right and never changes afterwards.
    ///
    /// A packet is a core frame, in any of its packings, with the extension
    /// substream that follows it, or an extension substream alone. What
    /// [`packets`] gives are such.
    pub fn new(first: &[&[u8]]) -> Result<Decoder, Error> {
        let mut look = Look::new();
        let mut wrong = NOTHING;
        for packet in first {
            // A damaged one is not a reason to give up if others are sound.
            if let Err(error) = look.packet(packet) {
                wrong = error;
            }
        }
        look.decoder().ok_or(wrong)
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Packets to decode, after a [`reset`](Decoder::reset), before the place
    /// where the sound is wanted, to have there the same as playing from the
    /// start. Two are enough for the filters, but the core predicts some
    /// subbands from the frame before for as long as the encoder likes: real
    /// streams take from 2 to some 30. The noise that 96/24 and Express put
    /// where there is only a level will be other noise.
    pub const LEAD: usize = 32;

    /// Forgets the packets before, to go on from another place: see
    /// [`LEAD`](Decoder::LEAD).
    pub fn reset(&mut self) {
        match &mut self.way {
            Way::Core(w) => {
                w.core.reset();
                w.real.reset();
            }
            Way::Lossless(w) => {
                w.core.reset();
                w.exact.reset();
                w.xll.reset();
                w.settled = false;
            }
            Way::Express(lbr) => lbr.reset(),
        }
    }

    /// For streams that are not lossless: appends the interleaved frames of a
    /// packet, with the channels in the order of a WAV file, and tells how
    /// many they are. A damaged packet is an error and appends nothing; the
    /// decoder is ready for the next one.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        if self.info.lossless {
            return Err(Error::Unsupported("lossless DTS is decoded to integers"));
        }
        let start = out.len();
        let done = self.decode_lossy(packet, out);
        if done.is_err() {
            out.truncate(start);
            self.reset();
        }
        done
    }

    /// For lossless streams: the same, in integers of [`Info::bits`]. When the
    /// lossless part of a packet is missing or damaged, what comes out from
    /// there on is the core, rounded. With no core there is nothing: that is an
    /// error, also when only the beginning of a frame that came over several
    /// packets was missed, as after a jump.
    pub fn decode_exact(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Result<usize, Error> {
        if !self.info.lossless {
            return Err(Error::Unsupported("DTS that is not lossless has no exact samples"));
        }
        let done = self.decode_lossless(packet, out);
        // What came of the frame that is waited for is to be kept.
        if done.is_err_and(|error| error != WAITING) {
            self.reset();
        }
        done
    }

    fn decode_lossy(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        let pieces = take_apart(packet, &mut self.plain)?;
        read_substream(&mut self.substream, &pieces)?;
        let parts = &self.substream.parts;
        let sound = match &mut self.way {
            Way::Express(lbr) => {
                let data = parts.lbr.clone().and_then(|part| pieces.substream.get(part)).ok_or(NOTHING)?;
                lbr.decode(data)?
            }
            Way::Core(w) => {
                let data = if pieces.core {
                    &self.plain
                } else {
                    parts.core.clone().and_then(|part| pieces.substream.get(part)).ok_or(NOTHING)?
                };
                w.core.read(data)?;
                if w.core.head.rate != self.base_rate {
                    return Err(CHANGED);
                }
                w.core.extend(data, pieces.substream, parts);
                if w.double {
                    w.core.extend_upper(data, pieces.substream, parts);
                }
                if w.core.head.blocks * if w.double { 64 } else { 32 } > self.info.frame {
                    return Err(CHANGED);
                }
                w.real.render(&mut w.core, &mut w.sound);
                &w.sound
            }
            Way::Lossless(_) => return Err(NOTHING),
        };
        if sound.frames > self.info.frame {
            return Err(CHANGED);
        }
        let start = out.len();
        self.output.write(&sound.speakers, sound.frames, |s| sound.channel(s), |to, x, gain| to + x * gain, out);
        if out[start..].iter().any(|x| !(x.abs() <= LOUDEST)) {
            return Err(Error::Invalid("damaged DTS frame"));
        }
        Ok(sound.frames)
    }

    fn decode_lossless(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Result<usize, Error> {
        let pieces = take_apart(packet, &mut self.plain)?;
        read_substream(&mut self.substream, &pieces)?;
        let parts = &self.substream.parts;
        let Way::Lossless(w) = &mut self.way else { return Err(NOTHING) };
        // The lossless part goes on by itself if the core is damaged and it
        // does not need it.
        let core = pieces.core
            && w.core.read(&self.plain).is_ok_and(|()| {
                w.core.extend(&self.plain, pieces.substream, parts);
                w.exact.render(&mut w.core, &mut w.sound);
                true
            });
        let core_rate = w.core.head.rate << u32::from(w.double);
        let settled = std::mem::replace(&mut w.settled, core);
        if !core {
            w.core.reset();
            w.exact.reset();
        }
        const DAMAGED: Error = Error::Invalid("damaged DTS-HD Master Audio frame");
        let found = match parts.xll.clone().map(|part| pieces.substream.get(part)) {
            Some(Some(data)) => w.xll.read(data, self.substream.sync, self.substream.stream, self.substream.one_to_one),
            // What was kept of a frame lacks what this packet should bring.
            missing => {
                w.xll.reset();
                Err(if missing.is_some() { DAMAGED } else { NOTHING })
            }
        };
        let mut from = 0;
        let mut whole = false;
        if let Ok(Found::Frame { sound }) = found {
            let shape = w.xll.shape().ok_or(NOTHING)?;
            if shape.rate != self.info.rate || shape.frames > self.info.frame {
                return Err(CHANGED);
            }
            from = w.xll.restore(sound, core.then_some((&w.sound, core_rate)), settled);
            whole = from == shape.frames / (shape.rate / shape.base_rate) as usize;
        }
        // The core's own sound is needed.
        if !whole {
            if core && core_rate == self.base_rate {
                w.exact.finish(&w.core, &mut w.sound);
            } else if from == 0 {
                return Err(match found {
                    Ok(Found::Wait) => WAITING,
                    Ok(_) => DAMAGED,
                    Err(error) => error,
                });
            }
        }
        let core = (core && core_rate == self.base_rate).then_some(&w.sound);
        let Some(shape) = w.xll.shape() else {
            // No lossless frame was seen yet.
            let Some(core) = core.filter(|c| c.frames <= self.info.frame) else { return Err(CHANGED) };
            let (down, most) = (24 - self.info.bits, (1 << (self.info.bits - 1)) - 1);
            let round = |to: i32, x, gain| {
                (to + (scale(x, gain).saturating_add(1 << down >> 1) >> down)).clamp(-most - 1, most)
            };
            self.output.write(&core.speakers, core.frames, |s| core.channel(s), round, out);
            return Ok(core.frames);
        };
        w.xll.finish(from, core);
        let frames = w.xll.frames();
        if frames > self.info.frame {
            return Err(CHANGED);
        }
        // The first frames said the resolution; one that says another is
        // brought to it.
        let (have, want) = (shape.bits, self.info.bits);
        let most = (1 << (want - 1)) - 1;
        let fit = |to: i32, x, gain| {
            let x = scale(x, gain);
            let x = match have.checked_sub(want) {
                Some(0) => x,
                Some(down) => x.saturating_add(1 << down >> 1) >> down,
                None => x << (want - have),
            };
            to.saturating_add(x).clamp(-most - 1, most)
        };
        self.output.write(w.xll.speakers(), frames, |s| w.xll.channel(s), fit, out);
        Ok(frames)
    }
}

/// Finds the parts of a packet; the core frame goes to `plain`.
fn take_apart<'a>(packet: &'a [u8], plain: &mut Vec<u8>) -> Result<Pieces<'a>, Error> {
    plain.clear();
    let head = Header::parse(&packet[..packet.len().min(64)]).ok_or(NOTHING)?;
    if head.extension {
        return Ok(Pieces { core: false, substream: packet });
    }
    let core = packet.get(..head.len).ok_or(Error::Invalid("DTS frame cut short"))?;
    head.packing.undo(core, plain);
    let rest = packet.get(head.len.next_multiple_of(4)..).unwrap_or(&[]);
    let rest = if rest.starts_with(&header::EXTENSION.to_be_bytes()) { rest } else { &[] };
    Ok(Pieces { core: true, substream: rest })
}

/// With a core, a damaged substream is as if it had not come.
fn read_substream(substream: &mut Substream, pieces: &Pieces) -> Result<(), Error> {
    substream.parts = Default::default();
    match pieces.substream {
        [] => Ok(()),
        data => {
            let read = substream.read(data);
            if read.is_err() {
                substream.parts = Default::default();
            }
            if pieces.core { Ok(()) } else { read }
        }
    }
}

/// Part of a sample, which when it is all of it does not change.
#[inline(always)]
fn scale(x: i32, gain: f64) -> i32 {
    if gain == 1.0 { x } else { (f64::from(x) * gain).round() as i32 }
}

/// What the first packets say.
struct Look {
    substream: Substream,
    plain: Vec<u8>,
    core: Core<f64>,
    xll: Xll,
    /// Of the packet with the most channels.
    speakers: Vec<usize>,
    base_rate: u32,
    /// Most samples of each subband.
    blocks: usize,
    double: bool,
    kind: Option<&'static str>,
    /// There is a lossless part, and what its frames are.
    lossless: bool,
    shape: Option<xll::Shape>,
    layout: Vec<usize>,
    express: Option<lbr::Setup>,
}

impl Look {
    fn new() -> Look {
        Look {
            substream: Substream::default(),
            plain: Vec::new(),
            core: Core::new(true),
            xll: Xll::default(),
            speakers: Vec::new(),
            base_rate: 0,
            blocks: 0,
            double: false,
            kind: None,
            lossless: false,
            shape: None,
            layout: Vec::new(),
            express: None,
        }
    }

    fn packet(&mut self, packet: &[u8]) -> Result<(), Error> {
        let pieces = take_apart(packet, &mut self.plain)?;
        read_substream(&mut self.substream, &pieces)?;
        let parts = &self.substream.parts;
        let inside = |part: &Option<std::ops::Range<usize>>| pieces.substream.get(part.clone()?);
        if let Some(data) = inside(&parts.lbr) {
            if self.express.is_none() {
                self.express = Some(lbr::Setup::read(data)?);
            }
            return Ok(());
        }
        let mut damaged = Ok(());
        if let Some(data) = inside(&parts.xll) {
            self.lossless = true;
            let found = self.xll.read(data, self.substream.sync, self.substream.stream, self.substream.one_to_one);
            damaged = found.map(drop);
            if let (Ok(Found::Frame { .. }), None) = (found, &self.shape) {
                self.shape = self.xll.shape();
                self.layout = self.xll.layout();
            }
        }
        let data = if pieces.core {
            &self.plain
        } else {
            match inside(&parts.core) {
                Some(data) => data,
                None if self.lossless => return damaged,
                None => return Err(Error::Unsupported("DTS extension without its core")),
            }
        };
        let core = &mut self.core;
        core.read(data)?;
        core.extend(data, pieces.substream, parts);
        core.extend_upper(data, pieces.substream, parts);
        if self.base_rate == 0 {
            self.base_rate = core.head.rate;
        }
        if core.head.rate != self.base_rate {
            return Err(CHANGED);
        }
        self.blocks = self.blocks.max(core.head.blocks);
        self.double |= core.upper > 0;
        let bass = core.head.bass > 0;
        if core.count + usize::from(bass) > self.speakers.len() {
            self.speakers.clear();
            self.speakers.extend_from_slice(&core.speakers[..core.count]);
            if bass {
                self.speakers.push(speaker::LFE);
            }
        }
        let high = parts.xbr.is_some() || parts.xxch.is_some() || parts.x96.is_some();
        let kind = if high {
            "DTS-HD HRA"
        } else if core.upper > 0 {
            "DTS 96/24"
        } else if core.more != More::Nothing {
            "DTS-ES"
        } else {
            "DTS"
        };
        if self.kind.is_none_or(|k| k == "DTS") {
            self.kind = Some(kind);
        }
        Ok(())
    }

    fn decoder(self) -> Option<Decoder> {
        let mut info = Info { rate: 0, channels: 0, mask: 0, frame: 0, bits: 0, lossless: false, kind: "DTS Express" };
        let mut speakers = self.speakers;
        let mut base_rate = self.base_rate;
        let way;
        if self.lossless && (self.shape.is_some() || base_rate > 0) {
            info.lossless = true;
            info.kind = "DTS-HD MA";
            let mut double = false;
            if let Some(shape) = self.shape {
                double = base_rate > 0 && shape.base_rate == 2 * base_rate;
                base_rate = shape.base_rate;
                (info.rate, info.bits, info.frame) = (shape.rate, shape.bits, shape.frames);
                speakers = self.layout;
            } else {
                // Its frames start later: this is as much as can be told.
                info.rate = base_rate;
                info.bits = if (1..=16).contains(&self.substream.resolution) { 16 } else { 24 };
                info.frame = self.blocks * 32;
            }
            let most = core::BLOCKS * if double { 64 } else { 32 };
            way = Way::Lossless(Box::new(Lossless {
                core: Core::new(false),
                exact: Exact::new(double),
                sound: Sound::new(MOST + 1, most),
                xll: Xll::default(),
                double,
                settled: false,
            }));
        } else if let Some(setup) = self.express {
            info.rate = setup.rate;
            info.frame = setup.frames;
            base_rate = setup.rate;
            speakers = setup.speakers();
            way = Way::Express(Box::new(Lbr::new(setup)));
        } else {
            info.kind = self.kind?;
            info.rate = base_rate << u32::from(self.double);
            info.frame = self.blocks * if self.double { 64 } else { 32 };
            way = Way::Core(Box::new(Lossy {
                core: Core::new(self.double),
                real: Real::new(self.double),
                sound: Sound::new(MOST + 1, info.frame),
                double: self.double,
            }));
        }
        let output = Output::new(&speakers);
        info.channels = output.channels();
        info.mask = output.mask();
        let plain = Vec::with_capacity(1 << 14);
        Some(Decoder { info, output, base_rate, substream: self.substream, plain, way })
    }
}
