//! The decoders, each made from what a container says of its sound.

use sonkore_lossless::{Error, Result, alac, flac, mlp};

use crate::track::{Codec, Samples};
use crate::{Info, invalid};

/// A decoder and what comes out of it.
pub struct Made {
    pub codec: Box<dyn Codec>,
    pub info: Info,
    /// The frames of each packet, when they are all alike (but the last).
    pub unit: Option<u64>,
    /// Frames before the first one heard, as the decoder's own description
    /// has them (Opus).
    pub lead: u64,
}

struct Alac(alac::Decoder);

pub fn alac(cookie: &[u8]) -> Result<Made> {
    let config = alac::Config::parse(cookie)?;
    let (rate, channels) = crate::check(config.rate.into(), config.channels as u32)?;
    let info = Info { codec: "ALAC", rate, channels, bits: config.bits, float: false, lossless: true, frames: None };
    Ok(Made { codec: Box::new(Alac(alac::Decoder::new(config))), info, unit: Some(config.block as u64), lead: 0 })
}

impl Codec for Alac {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let Samples::Int(samples) = out else { return 0 };
        self.0.decode(packet, samples).unwrap_or_else(|_| {
            let config = *self.0.config();
            samples.resize(samples.len() + config.block * config.channels, 0);
            config.block
        })
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        self.0.decode(packet, &mut Vec::new()).unwrap_or(self.0.config().block)
    }
}

struct Flac(flac::Decoder);

/// `description`: the STREAMINFO block's body.
pub fn flac(description: &[u8]) -> Result<Made> {
    let Some(stream) = flac::StreamInfo::parse(description) else { return invalid("FLAC with no description") };
    flac_of(stream)
}

/// With no description, from its first packet: `frames` in each (0: they
/// vary), `largest` at most.
pub fn bare_flac(first: &[u8], rate: u32, frames: u32, largest: u32) -> Result<Made> {
    let mut stream =
        flac::StreamInfo { blocks: [frames, largest], largest: 0, rate, channels: 0, bits: 0, frames: 0, md5: [0; 16] };
    let Some(header) = flac::Header::parse(first, &stream) else { return invalid("FLAC with no description") };
    let Some(bits) = header.bits else { return invalid("FLAC that does not say its bits") };
    (stream.channels, stream.bits) = (header.channels, bits);
    flac_of(stream)
}

fn flac_of(stream: flac::StreamInfo) -> Result<Made> {
    let (rate, channels) = crate::check(stream.rate.into(), stream.channels as u32)?;
    let frames = Some(stream.frames).filter(|&n| n > 0);
    let info = Info { codec: "FLAC", rate, channels, bits: stream.bits, float: false, lossless: true, frames };
    let unit = (stream.blocks[0] == stream.blocks[1]).then_some(u64::from(stream.blocks[1]));
    Ok(Made { codec: Box::new(Flac(flac::Decoder::new(stream))), info, unit, lead: 0 })
}

impl Codec for Flac {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let Samples::Int(samples) = out else { return 0 };
        match self.0.decode(packet, samples) {
            Ok(decoded) if decoded.header.channels == self.0.info().channels => decoded.header.block,
            _ => {
                samples.clear();
                let frames = self.frames(packet);
                samples.resize(frames * self.0.info().channels, 0);
                frames
            }
        }
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        let info = self.0.info();
        flac::Header::parse(packet, info).map_or(info.blocks[1] as usize, |header| header.block)
    }
}

/// How many packets to look into for a sync of TrueHD: there is one in 128,
/// or more often.
pub const SYNC: usize = 256;

struct Mlp(mlp::Decoder);

/// TrueHD, or MLP: from the first packet that says what it is.
pub fn mlp(first: &[Vec<u8>]) -> Result<Made> {
    let Some(config) = first.iter().find_map(|unit| mlp::Config::parse(unit)) else {
        return invalid("TrueHD with no sync");
    };
    let config = config?;
    let (rate, channels) = crate::check(config.rate.into(), config.channels as u32)?;
    let codec = if config.truehd { "TrueHD" } else { "MLP" };
    let info = Info { codec, rate, channels, bits: config.bits, float: false, lossless: true, frames: None };
    let unit = Some(config.unit as u64);
    Ok(Made { codec: Box::new(Mlp(mlp::Decoder::new(config))), info, unit, lead: 0 })
}

impl Codec for Mlp {
    fn speakers(&self) -> u32 {
        self.0.config().speakers()
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let Samples::Int(samples) = out else { return 0 };
        let channels = self.0.config().channels;
        let start = samples.len();
        for data in units(packet) {
            let (had, frames) = (samples.len(), self.0.frames(data));
            if self.0.decode(data, samples).is_err() {
                samples.truncate(had);
                samples.resize(had + frames * channels, 0);
            }
        }
        (samples.len() - start) / channels
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        units(packet).map(|unit| self.0.frames(unit)).sum()
    }

    fn preroll(&self) -> u64 {
        128 * self.0.config().unit as u64
    }

    fn settled(&self) -> bool {
        self.0.ready()
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

/// The units that a packet holds: one, or a few.
fn units(mut packet: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let long = mlp::Decoder::length(packet);
        let (unit, rest) = if long < 4 { return None } else { packet.split_at(long.min(packet.len())) };
        packet = rest;
        Some(unit)
    })
}

/// Damaged, or not decodable yet: as much silence as `frames`.
pub fn floats(
    out: &mut Samples,
    channels: usize,
    frames: usize,
    decode: impl FnOnce(&mut Vec<f64>) -> Option<usize>,
) -> usize {
    let Samples::Float(samples) = out else { return 0 };
    let start = samples.len();
    decode(samples).unwrap_or_else(|| {
        samples.truncate(start);
        samples.resize(start + frames * channels, 0.0);
        frames
    })
}

struct Mpeg {
    decoder: Box<sonkore_mp3::Decoder>,
    channels: usize,
    /// Samples of a frame, and how many frames one may start before.
    frames: usize,
    reach: u64,
    apart: Vec<f64>,
}

/// All its frames are of one layer and rate.
pub fn mpeg(layer: u8, rate: u32, channels: usize) -> Result<Made> {
    let (rate, channels) = crate::check(rate.into(), channels as u32)?;
    let codec = ["MP1", "MP2", "MP3"][usize::from(layer.clamp(1, 3)) - 1];
    let info = Info { codec, rate, channels, bits: 0, float: true, lossless: false, frames: None };
    // (Below 32 kHz it is MPEG 2.) A frame of layer III starts up to 511
    // bytes back, or 255 in MPEG 2, which at the lowest bit rates are many
    // frames; and one overlaps the next.
    let (frames, reach) = match (layer, rate >= 32_000) {
        (1, _) => (384, 2),
        (3, true) => (1152, 12),
        (3, false) => (576, 90),
        _ => (1152, 2),
    };
    let codec = Mpeg { decoder: Box::default(), channels, frames, reach, apart: Vec::new() };
    Ok(Made { codec: Box::new(codec), info, unit: Some(frames as u64), lead: 0 })
}

impl Codec for Mpeg {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let channels = sonkore_mp3::Header::parse(packet).map_or(self.channels, |h| h.channels);
        floats(out, self.channels, self.frames, |out| {
            if channels == self.channels {
                return self.decoder.decode(packet, out).ok();
            }
            // A few files change between mono and stereo.
            self.apart.clear();
            let frames = self.decoder.decode(packet, &mut self.apart).ok()?;
            match channels {
                1 => out.extend(self.apart.iter().flat_map(|&v| [v, v])),
                _ => out.extend(self.apart.as_chunks::<2>().0.iter().map(|[l, r]| (l + r) / 2.0)),
            }
            Some(frames)
        })
    }

    fn frames(&mut self, _packet: &[u8]) -> usize {
        self.frames
    }

    fn preroll(&self) -> u64 {
        self.reach * self.frames as u64
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}

/// How many packets to look into for what a file does not say of its AAC,
/// its AC-3 or its DTS.
pub const FIRST: usize = 16;

struct Aac {
    decoder: Box<sonkore_aac::Decoder>,
    /// Each packet carries its own header.
    adts: bool,
    /// Packets to decode before one for it to sound as it does.
    reach: u64,
}

/// `config`: the AudioSpecificConfig. `first`: some packets, which tell what
/// it leaves out.
pub fn aac(config: &[u8], first: &[&[u8]]) -> Result<Made> {
    made_aac(config, first, false)
}

/// The same with whole ADTS frames as packets.
pub fn adts(config: &[u8], first: &[Vec<u8>]) -> Result<Made> {
    let packets: Vec<&[u8]> =
        first.iter().filter_map(|frame| frame.get(sonkore_aac::adts::header(frame).ok()?.header..)).collect();
    made_aac(config, &packets, true)
}

fn made_aac(config: &[u8], first: &[&[u8]], adts: bool) -> Result<Made> {
    let decoder = Box::new(sonkore_aac::Decoder::new(config, first).map_err(|e| match e {
        sonkore_aac::Error::Unsupported(why) => Error::Unsupported(why.into()),
        sonkore_aac::Error::Invalid(why) => Error::Invalid(why.into()),
    })?);
    let i = decoder.info().clone();
    let (rate, channels) = crate::check(i.rate.into(), i.channels as u32)?;
    let codec = if i.sbr { "HE-AAC" } else { "AAC" };
    let info = Info { codec, rate, channels, bits: 0, float: true, lossless: false, frames: None };
    // (What the encoder put in front, only the file says.)
    // The Main and LTP profiles foretell each packet from those before, and
    // the high band of HE-AAC is told now and then.
    let foretells = matches!(config.first().map(|byte| byte >> 3), Some(1 | 4));
    let reach = if foretells {
        512
    } else if i.sbr {
        32
    } else {
        8
    };
    Ok(Made { codec: Box::new(Aac { decoder, adts, reach }), info, unit: Some(i.frame as u64), lead: 0 })
}

impl Codec for Aac {
    fn speakers(&self) -> u32 {
        self.decoder.info().mask
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let i = self.decoder.info();
        let (channels, frame) = (i.channels, i.frame);
        let header = if self.adts { sonkore_aac::adts::header(packet).ok() } else { None };
        let blocks = header.map_or(1, |h| h.blocks);
        let mut rest = header.map_or(packet, |h| packet.get(h.header..).unwrap_or_default());
        for _ in 0..blocks {
            floats(out, channels, frame, |out| self.decoder.decode(rest, out).ok());
            // (Each one has its own checksum when there are several.)
            let sum = if header.is_some_and(|h| h.crc) { 2 } else { 0 };
            rest = rest.get(self.decoder.used() + sum..).unwrap_or_default();
        }
        frame * blocks
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        let header = if self.adts { sonkore_aac::adts::header(packet).ok() } else { None };
        self.decoder.info().frame * header.map_or(1, |h| h.blocks)
    }

    fn preroll(&self) -> u64 {
        self.reach * self.decoder.info().frame as u64
    }

    fn step(&self) -> u64 {
        // The noise of the high band repeats itself every 16 packets.
        let i = self.decoder.info();
        if i.sbr { 16 * i.frame as u64 } else { 1 }
    }

    fn settled(&self) -> bool {
        self.decoder.settled()
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}

struct Vorbis {
    decoder: Box<sonkore_vorbis::Decoder>,
    /// The size of the block before.
    last: Option<usize>,
}

/// From the first and the third of its headers.
pub fn vorbis(first: &[u8], setup: &[u8]) -> Result<Made> {
    let decoder = Box::new(sonkore_vorbis::Decoder::new(first, setup).map_err(|e| match e {
        sonkore_vorbis::Error::Unsupported(why) => Error::Unsupported(format!("Vorbis with {why}")),
        sonkore_vorbis::Error::Invalid(why) => Error::Invalid(format!("damaged Vorbis: {why}")),
    })?);
    let (rate, channels) = crate::check(decoder.info().rate.into(), decoder.info().channels as u32)?;
    let info = Info { codec: "Vorbis", rate, channels, bits: 0, float: true, lossless: false, frames: None };
    Ok(Made { codec: Box::new(Vorbis { decoder, last: None }), info, unit: None, lead: 0 })
}

impl Codec for Vorbis {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let frames = self.frames(packet);
        floats(out, self.decoder.info().channels, frames, |out| {
            // (After a damaged one it may have started anew.)
            self.decoder.decode(packet, out).ok().filter(|&n| n == frames)
        })
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        let Some(block) = self.decoder.block(packet) else { return 0 };
        self.last.replace(block).map_or(0, |last| (last + block) / 4)
    }

    fn preroll(&self) -> u64 {
        2 * self.decoder.info().blocks[1] as u64
    }

    fn reset(&mut self) {
        self.last = None;
        self.decoder.reset();
    }
}

struct Opus {
    decoder: Box<sonkore_opus::Decoder>,
}

/// `head`: the first packet of an Ogg file, which others keep too.
pub fn opus(head: &[u8]) -> Result<Made> {
    let wrong = |e| match e {
        sonkore_opus::Error::Unsupported(why) => Error::Unsupported(why.into()),
        sonkore_opus::Error::Invalid(why) => Error::Invalid(why.into()),
    };
    let head = sonkore_opus::Head::parse(head).map_err(wrong)?;
    let decoder = Box::new(sonkore_opus::Decoder::new(&head).map_err(wrong)?);
    let (rate, channels) = crate::check(48_000.0, head.channels as u32)?;
    let info = Info { codec: "Opus", rate, channels, bits: 0, float: true, lossless: false, frames: None };
    Ok(Made { codec: Box::new(Opus { decoder }), info, unit: None, lead: head.pre_skip as u64 })
}

impl Codec for Opus {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let frames = self.frames(packet);
        let Samples::Float(samples) = out else { return 0 };
        // (A damaged one is what an encoder expects of a lost one: the sound
        // before it, going on and fading.)
        self.decoder.decode(packet, samples).unwrap_or_else(|_| self.decoder.conceal(frames, samples))
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        sonkore_opus::packet_frames(packet).unwrap_or(960)
    }

    fn preroll(&self) -> u64 {
        // RFC 7845 asks for 80 ms, after which the difference is not heard.
        // After a second there is none.
        48_000
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}

struct Ac3 {
    decoder: Box<sonkore_ac3::Decoder>,
}

/// From its first packets, each a frame with those that lean on it.
pub fn ac3(first: &[Vec<u8>]) -> Result<Made> {
    let first: Vec<&[u8]> = first.iter().map(Vec::as_slice).collect();
    let decoder = Box::new(sonkore_ac3::Decoder::new(&first).map_err(|e| match e {
        sonkore_ac3::Error::Unsupported(why) => Error::Unsupported(why.into()),
        sonkore_ac3::Error::Invalid(why) => Error::Invalid(why.into()),
    })?);
    let i = decoder.info();
    let (rate, channels) = crate::check(i.rate.into(), i.channels as u32)?;
    let codec = if i.enhanced { "E-AC-3" } else { "AC-3" };
    let info = Info { codec, rate, channels, bits: 0, float: true, lossless: false, frames: None };
    let unit = Some(i.frame as u64);
    Ok(Made { codec: Box::new(Ac3 { decoder }), info, unit, lead: 0 })
}

impl Codec for Ac3 {
    fn speakers(&self) -> u32 {
        self.decoder.info().mask
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let frames = self.frames(packet);
        floats(out, self.decoder.info().channels, frames, |out| {
            self.decoder.decode(packet, out).ok().filter(|&n| n == frames)
        })
    }

    fn frames(&mut self, mut packet: &[u8]) -> usize {
        let mut frames = 0;
        while let Some(header) = sonkore_ac3::Header::parse(packet) {
            if header.starts() {
                frames += header.frames;
            }
            packet = packet.get(header.len.max(1)..).unwrap_or_default();
        }
        if frames == 0 { self.decoder.info().frame } else { frames }
    }

    fn preroll(&self) -> u64 {
        // Ten blocks: some streams mend the sound before a hit with it.
        (2 * self.decoder.info().frame as u64).max(2560)
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}

struct Dts {
    decoder: Box<sonkore_dts::Decoder>,
    exact: Vec<i32>,
}

/// From its first packets, each a core frame with its extensions.
pub fn dts(first: &[Vec<u8>]) -> Result<Made> {
    let first: Vec<&[u8]> = first.iter().map(Vec::as_slice).collect();
    let decoder = Box::new(sonkore_dts::Decoder::new(&first).map_err(|e| match e {
        sonkore_dts::Error::Unsupported(why) => Error::Unsupported(why.into()),
        sonkore_dts::Error::Invalid(why) => Error::Invalid(why.into()),
    })?);
    let i = decoder.info();
    let (rate, channels) = crate::check(i.rate.into(), i.channels as u32)?;
    let (codec, bits, lossless) = (i.kind, i.bits, i.lossless);
    let info = Info { codec, rate, channels, bits, float: !lossless, lossless, frames: None };
    let unit = Some(i.frame as u64);
    Ok(Made { codec: Box::new(Dts { decoder, exact: Vec::new() }), info, unit, lead: 0 })
}

impl Codec for Dts {
    fn speakers(&self) -> u32 {
        self.decoder.info().mask
    }

    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        let i = self.decoder.info();
        let (channels, frame, bits) = (i.channels, i.frame, i.bits);
        if !i.lossless {
            return floats(out, channels, frame, |out| self.decoder.decode(packet, out).ok());
        }
        self.exact.clear();
        let frames = self.decoder.decode_exact(packet, &mut self.exact).unwrap_or_else(|_| {
            self.exact.clear();
            self.exact.resize(frame * channels, 0);
            frame
        });
        out.integers(self.exact.iter().map(|&s| s << (32 - bits)));
        frames
    }

    fn frames(&mut self, _packet: &[u8]) -> usize {
        self.decoder.info().frame
    }

    fn preroll(&self) -> u64 {
        // (Each band may be foretold from what it was, which fades slowly.)
        48 * self.decoder.info().frame as u64
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}
