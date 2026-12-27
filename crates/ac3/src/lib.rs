//! AC-3 (Dolby Digital) and E-AC-3 (Dolby Digital Plus), ETSI TS 102 366, in
//! double precision. A [`Decoder`] is given packets: a syncframe of AC-3, or
//! the ones of E-AC-3 that are for the same moment. Without a container,
//! [`Header`] says where each one ends.
//!
//! What comes out is what the standard's formulas give, without rounding or
//! limits: a full wave is ±1.0, and a louder one is louder. It is the mix as
//! it was made, with all its channels: the dialogue level and the compression
//! that come along, for the listener's room to apply, are not applied.

mod allocation;
mod bits;
mod coupling;
mod crc;
mod exponents;
mod extension;
mod filterbank;
mod frame;
mod header;
mod mantissa;
mod noise;
mod places;
mod stream;
mod tables;
mod transient;
mod vectors;

use bits::Bits;
use filterbank::{BLOCK, Filterbank};
use noise::Noise;
use places::Place;
use stream::Stream;

pub use header::Header;
use header::Intro;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// A kind of AC-3 that is not decoded here.
    Unsupported(&'static str),
    /// Not AC-3, or damaged.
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
    /// Output frames of each packet.
    pub frame: usize,
    /// E-AC-3, or AC-3 with more channels in E-AC-3.
    pub enhanced: bool,
    /// Of all that is decoded, in bits per second.
    pub bit_rate: u32,
    /// The speaker of each channel, as in the header of a WAV (`dwChannelMask`):
    /// the first channel is the one of the lowest bit, and so on. Three or
    /// four channels can be several things. Those without a bit there, which
    /// come last, are not in it.
    pub mask: u32,
}

/// The loudest a sample can be, 30 dB over full scale: past it the packet is
/// damaged, whatever it says.
const LOUDEST: f64 = 32.0;

/// Channels of a substream, numbered from 1, and the one they share.
const SLOTS: usize = 7;
const COUPLING: usize = 0;

/// Blocks of a packet, at most: far more than any has.
const MOST_BLOCKS: usize = 96;

/// The substream that does not lean on others and those that can lean on it.
const STREAMS: usize = 9;

/// A channel of a substream and the output one it is added to.
#[derive(Clone, Copy)]
struct Route {
    stream: usize,
    channel: usize,
    out: usize,
    gain: f64,
}

/// The channels of a substream: their mode, if there is a low frequency one,
/// and their map.
type Shape = (u8, bool, Option<u16>);
type Shapes = [Option<Shape>; STREAMS];

pub struct Decoder {
    info: Info,
    /// What was promised: the places of the output's channels.
    places: Vec<Place>,
    streams: Vec<Stream>,
    hides: bool,
    /// Which substreams the last moment had, and where their channels go.
    shapes: Shapes,
    routes: Vec<Route>,
    bank: Filterbank,
    noise: Noise,
    /// Whether the checksums are to be believed.
    checked: bool,
    /// The output of a packet: its channels are added up here.
    mixed: Vec<f64>,
    /// A packet with its bytes in order.
    straight: Vec<u8>,
    spare: Vec<Place>,
}

impl Decoder {
    /// `first`: the first packets of the stream (a few). Each one is a whole
    /// syncframe of AC-3, or an independent one of E-AC-3 with those that
    /// depend on it; also several syncframes with fewer blocks than usual, one
    /// after another.
    pub fn new(first: &[&[u8]]) -> Result<Decoder, Error> {
        let mut decoder = Decoder {
            info: Info { rate: 0, channels: 0, frame: 0, enhanced: false, bit_rate: 0, mask: 0 },
            places: Vec::new(),
            streams: vec![Stream::new()],
            hides: true,
            shapes: [None; STREAMS],
            routes: Vec::new(),
            bank: Filterbank::new(),
            noise: Noise::NEW,
            checked: true,
            mixed: Vec::new(),
            straight: Vec::new(),
            spare: Vec::new(),
        };
        let mut found = None;
        let mut error = Error::Invalid("a stream without packets");
        // Some rare encoders do not know how to write the checksum: if no
        // packet has it right and all make sense, it is not looked at.
        for checked in [true, false] {
            decoder.checked = checked;
            for packet in first {
                match decoder.look(packet) {
                    Ok(new) => {
                        if found.as_ref().is_none_or(|(info, _): &(Info, _)| new.0.channels > info.channels) {
                            found = Some(new);
                        }
                    }
                    Err(e) if !checked => return Err(e),
                    Err(e) => error = e,
                }
            }
            if found.is_some() || first.len() < 3 {
                break;
            }
        }
        (decoder.info, decoder.places) = found.ok_or(error)?;
        // Now that its rate is known, they are gone through again: what they
        // need is made ready.
        for packet in first {
            let _ = decoder.read(packet);
        }
        decoder.reset();
        Ok(decoder)
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Decodes a packet and appends its frames to `out` ([`Info::frame`] of
    /// them, unless the packet has more or fewer blocks than the first ones),
    /// and says how many: their channels are interleaved, in the order of a
    /// WAV. With an error it appends nothing, and goes on with the next
    /// packet.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        if let Err(e) = self.read(packet) {
            self.streams.iter_mut().for_each(Stream::reset);
            return Err(e);
        }
        out.extend_from_slice(&self.mixed);
        Ok(self.mixed.len() / self.info.channels)
    }

    /// Forgets all that was decoded, to go on from another place: it is left
    /// as a new one.
    pub fn reset(&mut self) {
        self.streams.iter_mut().for_each(Stream::reset);
    }

    /// Without the noise that takes the place of what was not coded, to
    /// compare it with other decoders, whose noise is another.
    #[doc(hidden)]
    pub fn noise(&mut self, on: bool) {
        self.noise.on(on);
    }

    /// Without what hides the noise before transients, which FFmpeg lacks.
    #[doc(hidden)]
    pub fn hides(&mut self, on: bool) {
        self.hides = on;
    }

    /// What a packet of the start says of the stream.
    fn look(&mut self, packet: &[u8]) -> Result<(Info, Vec<Place>), Error> {
        let mut info = Info { rate: 0, channels: 0, frame: 0, enhanced: false, bit_rate: 0, mask: 0 };
        let mut shapes = [None; STREAMS];
        let mut bytes = 0;
        let checked = self.checked;
        let mut spare = Vec::new();
        straighten(packet, &mut self.straight).map_or(Ok(()), |packet| {
            walk(packet, |intro, frame, _| {
                if checked && health(&intro.header, frame) != frame.len() {
                    return Err(Error::Invalid("a damaged syncframe"));
                }
                if !intro.header.dependent {
                    info.rate = intro.header.rate;
                    info.bit_rate = intro.header.bit_rate;
                    info.frame += intro.header.frames;
                }
                info.enhanced |= intro.header.enhanced;
                bytes += frame.len() as u64;
                shapes[slot(&intro.header)] = Some(shape(intro));
                Ok(())
            })
        })?;
        let mut places = Vec::new();
        for shape in shapes {
            speakers(shape, &mut spare);
            places.extend(&spare);
        }
        places.sort();
        places.dedup();
        info.channels = places.len();
        info.mask = places.iter().filter_map(|place: &Place| place.mask()).sum();
        if info.enhanced {
            info.bit_rate = (bytes * 8 * u64::from(info.rate) / info.frame.max(1) as u64) as u32;
        }
        if places.is_empty() { Err(Error::Invalid("a packet without sound")) } else { Ok((info, places)) }
    }

    /// Decodes a packet into `mixed`.
    fn read(&mut self, packet: &[u8]) -> Result<(), Error> {
        self.mixed.clear();
        let mut straight = std::mem::take(&mut self.straight);
        let result = match straighten(packet, &mut straight) {
            Some(packet) => self.read_straight(packet),
            None => Err(Error::Invalid("not AC-3")),
        };
        self.straight = straight;
        result?;
        let sane = |x: &f64| x.abs() <= LOUDEST;
        if self.mixed.iter().all(sane) { Ok(()) } else { Err(Error::Invalid("a packet with an impossible loudness")) }
    }

    fn read_straight(&mut self, packet: &[u8]) -> Result<(), Error> {
        let mut shapes = [None; STREAMS];
        let mut frames = 0;
        let mut spare = std::mem::take(&mut self.spare);
        let result = walk(packet, |intro, frame, bits| {
            if intro.header.rate != self.info.rate {
                return Err(Error::Invalid("another sampling rate"));
            }
            if !intro.header.dependent {
                // The ones before are all there.
                self.mix(&mut shapes, frames);
                frames = intro.header.frames;
            } else if intro.header.frames != frames {
                return Err(Error::Invalid("substreams of different lengths"));
            }
            let whole = if self.checked { health(&intro.header, frame) } else { frame.len() };
            if whole == 0 {
                return Err(Error::Invalid("a damaged syncframe"));
            }
            let slot = slot(&intro.header);
            if shapes[slot].is_some() {
                return Err(Error::Invalid("a substream that comes twice"));
            }
            while self.streams.len() <= slot {
                self.streams.push(Stream::new());
            }
            let shape = shape(intro);
            speakers(Some(shape), &mut spare);
            self.noise.start(frame);
            self.streams[slot].decode(intro, bits, whole, &spare, &mut self.bank, &mut self.noise)?;
            if self.hides {
                self.streams[slot].hide();
            }
            shapes[slot] = Some(shape);
            Ok(())
        });
        self.spare = spare;
        result?;
        self.mix(&mut shapes, frames);
        if self.mixed.is_empty() { Err(Error::Invalid("a packet without sound")) } else { Ok(()) }
    }

    /// Adds the channels of a moment to the output, and gets ready for the
    /// next one.
    fn mix(&mut self, shapes: &mut Shapes, frames: usize) {
        if shapes[0].is_none() {
            return;
        }
        if *shapes != self.shapes {
            self.shapes = *shapes;
            self.arrange();
        }
        let start = self.mixed.len();
        let count = self.info.channels;
        self.mixed.resize(start + frames * count, 0.0);
        let mixed = &mut self.mixed[start..];
        for route in &self.routes {
            let sound = self.streams[route.stream].sound(route.channel);
            for (y, x) in mixed[route.out..].iter_mut().step_by(count).zip(sound) {
                *y += x * route.gain;
            }
        }
        for (stream, shape) in self.streams.iter_mut().zip(shapes.iter()) {
            for (place, end) in &stream.ending {
                place.route(&self.places, |out, gain| {
                    for (y, x) in mixed[out..].iter_mut().step_by(count).zip(&end[..BLOCK]) {
                        *y += x * gain;
                    }
                });
            }
            if shape.is_none() {
                stream.reset();
            }
        }
        shapes.fill(None);
    }

    /// Finds where the channels go: each one to its speaker, if it was
    /// promised.
    fn arrange(&mut self) {
        self.routes.clear();
        let mut all: Vec<(Place, usize, usize)> = Vec::new();
        let mut places = Vec::new();
        for (stream, shape) in self.shapes.iter().enumerate() {
            speakers(*shape, &mut places);
            // The first substream has a mix for those who do not have all the
            // speakers. If some of the others have no place, it is the one.
            if stream > 0 && !places.iter().all(|place| place.fits(&self.places)) {
                break;
            }
            for (channel, place) in places.iter().enumerate() {
                match all.iter_mut().find(|(p, _, _)| p == place) {
                    Some(same) => *same = (*place, stream, channel),
                    None => all.push((*place, stream, channel)),
                }
            }
        }
        for (place, stream, channel) in all {
            place.route(&self.places, |out, gain| self.routes.push(Route { stream, channel, out, gain }));
        }
    }
}

/// The bit where each block of a syncframe ends, or 0 past the first one that
/// is wrong: for the tests, that write them without knowing how many bits
/// their mantissas take.
#[doc(hidden)]
pub fn marks(frame: &[u8]) -> [usize; 6] {
    let (mut stream, mut bank, mut noise) = (Stream::new(), Filterbank::new(), Noise::NEW);
    let mut bits = Bits::new(frame);
    if let Ok(intro) = Intro::read(&mut bits) {
        let _ = stream.decode(&intro, bits, frame.len(), &[], &mut bank, &mut noise);
    }
    stream.marks
}

/// Its bytes in order, in `spare` if they are the other way round. None if it
/// does not start as it should.
fn straighten<'a>(packet: &'a [u8], spare: &'a mut Vec<u8>) -> Option<&'a [u8]> {
    match packet {
        [0x0b, 0x77, ..] => Some(packet),
        [0x77, 0x0b, ..] => {
            spare.clear();
            spare.extend_from_slice(packet);
            spare.as_chunks_mut::<2>().0.iter_mut().for_each(|word| word.reverse());
            Some(spare)
        }
        _ => None,
    }
}

/// Goes through the syncframes of the first programme. After them there can
/// be anything.
fn walk(packet: &[u8], mut visit: impl FnMut(&Intro, &[u8], Bits) -> Result<(), Error>) -> Result<(), Error> {
    let mut rest = packet;
    let mut ours = false;
    let mut blocks = 0;
    let mut any = false;
    loop {
        let header = match Header::parse(rest) {
            Some(header) if !header.swapped => header,
            _ if any => return Ok(()),
            _ => return Err(Error::Invalid("not AC-3")),
        };
        let Some((frame, next)) = rest.split_at_checked(header.len) else {
            return Err(Error::Invalid("a syncframe cut short"));
        };
        if !header.dependent {
            ours = header.substream == 0;
        }
        if ours {
            let mut bits = Bits::new(frame);
            let intro = Intro::read(&mut bits)?;
            blocks += intro.blocks;
            if blocks > MOST_BLOCKS {
                return Err(Error::Invalid("too many syncframes in a packet"));
            }
            visit(&intro, frame, bits)?;
            any = true;
        } else if header.dependent && !any {
            return Err(Error::Invalid("a dependent substream alone"));
        }
        rest = next;
    }
}

/// Up to which byte a syncframe is good: all of it, the first 5/8 (AC-3 has a
/// checksum for them) or nothing.
fn health(header: &Header, frame: &[u8]) -> usize {
    let words = frame.len() / 2;
    let start = if header.enhanced { 0 } else { (words / 2 + words / 8) * 2 };
    let (first, last) = frame.split_at(start.max(2));
    let value = crc::crc(0, &first[2..]);
    if crc::crc(value, last) == 0 {
        frame.len()
    } else if start > 0 && value == 0 {
        start
    } else {
        0
    }
}

fn slot(header: &Header) -> usize {
    if header.dependent { usize::from(header.substream) + 1 } else { 0 }
}

fn shape(intro: &Intro) -> Shape {
    (intro.header.mode, intro.header.lfe, intro.map)
}

/// The speakers of a substream's channels.
fn speakers(shape: Option<Shape>, out: &mut Vec<Place>) {
    out.clear();
    if let Some((mode, lfe, map)) = shape {
        places::of_mode(mode, lfe, out);
        if let Some(map) = map {
            let channels = out.len();
            places::of_map(map, out);
            // As many as there are, whatever the map says.
            out.truncate(channels);
        }
    }
}
