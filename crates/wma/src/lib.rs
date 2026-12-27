//! WMA, all of its kinds, and ASF, the container it comes in.
//!
//! [`asf::Reader`] takes the packets of the first audio stream out of a file,
//! [`Decoder`] makes sound of them and [`Index`] says where in the sound each
//! packet is, for a player to go anywhere.
//!
//! What is decoded:
//!
//! - WMA 1 and 2 (0x160 and 0x161), that this crate calls standard.
//! - WMA Pro (0x162), up to 7.1, 24 bits and 96 kHz. The extension that the
//!   version 10 encoder adds at low bit rates is not: [`Decoder::left_out`]
//!   tells when there is one.
//! - WMA Lossless (0x163) of 16 and 24 bits, exact.
//! - WMA Voice (0x00A), but for the stretches that it codes as music.
//!
//! # From packets to frames of sound
//!
//! A packet does not hold a fixed amount of sound. The frames of the codec
//! ([`Info::frame`] frames of sound each) are laid one after another without
//! regard for where a packet ends, and each packet gives those that it
//! completes. After a [`reset`](Decoder::reset), or at a packet that does not
//! follow the last one, the end of the first frame is there but its start is
//! not, and in most kinds each frame has to be added to the one before too.
//! So the first packet gives fewer frames than when playing through, or none.
//! There is one rule for all: **what is missing is always at the start**. The
//! sound of a packet ends in the same place however the decoder got to it, and
//! [`Index::end`] says where that is.
//!
//! From [`Index::start`] on, the samples are the very same as when playing
//! from the start of the stream: exactly, but for WMA Voice, whose filters
//! never forget altogether and are left to run for a second.
//!
//! # What is not music
//!
//! WMA Pro and WMA Lossless say themselves which frames to leave out at the
//! start and at the end, and that is done here: the sound is as long as the
//! original. Files made by Microsoft's encoder of WMA 1 and 2 start with one
//! frame that is not of the music: [`Info::delay`]. At the end of the stream
//! [`Decoder::finish`] gives what is left, that the last packet does not. In
//! WMA 1 and 2 that is one frame with none after it to be added to, so it
//! fades out, and nothing says where the music ends other than
//! [`asf::Reader::duration`], which is in ms.

pub mod asf;
mod bits;
mod header;
mod huffman;
mod index;
mod lossless;
mod noise;
mod packets;
mod pro;
mod standard;
mod tiles;
mod voice;
#[cfg(test)]
mod written;

pub use index::Index;
use lossless::Lossless;
use pro::Pro;
use standard::Standard;
use voice::Voice;

/// The loudest a sample can be, 12 dB over full scale: past it the packet is
/// damaged, whatever it says. The encoders take integers, so all that goes over
/// full scale is what the loss adds, and none of the files seen gets to 1.6.
const LOUDEST: f64 = 4.0;

const OTHER: Error = Error::Unsupported("a codec that is not WMA");

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// A kind of WMA or of ASF that is not decoded here.
    Unsupported(&'static str),
    /// Not WMA, or damaged.
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(error) => error.fmt(f),
            Error::Unsupported(why) | Error::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

/// What a stream has, which never changes.
#[derive(Clone, Debug)]
pub struct Info {
    pub rate: u32,
    pub channels: usize,
    /// Of WMA Lossless; zero for the others.
    pub bits: u32,
    pub lossless: bool,
    /// "WMA", "WMA Pro", "WMA Lossless" or "WMA Voice".
    pub kind: &'static str,
    /// Frames of sound of one frame of the codec.
    pub frame: usize,
    /// Which speakers the channels are for, as in WAV. Zero when the stream
    /// does not say it.
    pub mask: u32,
    /// Frames of sound at the start of the stream that are not music.
    pub delay: usize,
}

enum Kind {
    Standard(Box<Standard>),
    Pro(Box<Pro>),
    Lossless(Box<Lossless>),
    Voice(Box<Voice>),
}

pub struct Decoder {
    kind: Kind,
    info: Info,
    align: usize,
    /// The samples of WMA Lossless on their way to f64.
    exact: Vec<i32>,
}

/// The packets of the codec in a media object: some files put several in each
/// one.
fn pieces(packet: &[u8], align: usize) -> Result<std::slice::ChunksExact<'_, u8>, Error> {
    if packet.is_empty() || align == 0 || !packet.len().is_multiple_of(align) {
        return Err(Error::Invalid("WMA with a packet cut short"));
    }
    Ok(packet.chunks_exact(align))
}

impl Decoder {
    pub fn new(format: &asf::Format) -> Result<Decoder, Error> {
        let mut info = Info {
            rate: format.rate,
            channels: usize::from(format.channels),
            bits: 0,
            lossless: false,
            kind: "WMA",
            frame: 0,
            mask: 0,
            delay: 0,
        };
        let kind = match format.tag {
            0x160 | 0x161 => {
                let standard = Standard::new(format)?;
                info.frame = standard.frame();
                // FFmpeg's encoder does without the reservoir, and starts
                // right with the music.
                info.delay = if standard.reservoir() { info.frame } else { 0 };
                Kind::Standard(Box::new(standard))
            }
            0x162 => {
                let pro = Pro::new(format)?;
                (info.kind, info.frame, info.mask) = ("WMA Pro", pro.frame(), header::Header::new(format)?.mask);
                Kind::Pro(Box::new(pro))
            }
            0x163 => {
                let lossless = Lossless::new(format)?;
                (info.kind, info.frame, info.mask) =
                    ("WMA Lossless", lossless.frame(), header::Header::new(format)?.mask);
                (info.lossless, info.bits) = (true, lossless.bits());
                Kind::Lossless(Box::new(lossless))
            }
            0x0A => {
                (info.kind, info.frame) = ("WMA Voice", voice::LONG);
                Kind::Voice(Box::new(Voice::new(format)?))
            }
            _ => return Err(OTHER),
        };
        Ok(Decoder { kind, info, align: usize::from(format.block_align), exact: Vec::new() })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Decodes a packet, whole as [`asf::Reader`] gives it, and appends the
    /// frames that it completes: interleaved, in the order of the channels in
    /// WAV, full scale being ±1 and louder ones not clipped. Returns how many
    /// there are, which varies from packet to packet and can be none.
    ///
    /// A damaged packet is an error and appends nothing. The decoder is then
    /// as after a [`reset`](Decoder::reset), and goes on with the next one.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        let before = out.len();
        let done = pieces(packet, self.align).and_then(|mut pieces| match &mut self.kind {
            Kind::Standard(standard) => pieces.try_for_each(|piece| standard.decode(piece, out)),
            Kind::Pro(pro) => pieces.try_for_each(|piece| pro.decode(piece, out)),
            Kind::Voice(voice) => pieces.try_for_each(|piece| voice.decode(piece, out)),
            Kind::Lossless(lossless) => {
                self.exact.clear();
                pieces.try_for_each(|piece| lossless.decode(piece, &mut self.exact))
            }
        });
        if let Err(error) = done {
            out.truncate(before);
            self.reset();
            return Err(error);
        }
        self.append(out);
        Ok((out.len() - before) / self.info.channels)
    }

    /// The same for WMA Lossless, as the integers of [`Info::bits`] bits that
    /// they were. The other kinds do not have them.
    pub fn decode_exact(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Result<usize, Error> {
        let Kind::Lossless(lossless) = &mut self.kind else {
            return Err(Error::Unsupported("exact samples of a WMA that is not lossless"));
        };
        let before = out.len();
        let done =
            pieces(packet, self.align).and_then(|mut pieces| pieces.try_for_each(|piece| lossless.decode(piece, out)));
        if let Err(error) = done {
            out.truncate(before);
            self.reset();
            return Err(error);
        }
        Ok((out.len() - before) / self.info.channels)
    }

    /// After the last packet of the stream, appends the frames that waited for
    /// more, and returns how many there are. The decoder is then as after a
    /// [`reset`](Decoder::reset).
    pub fn finish(&mut self, out: &mut Vec<f64>) -> usize {
        let before = out.len();
        match &mut self.kind {
            Kind::Standard(standard) => standard.finish(out),
            Kind::Pro(pro) => pro.finish(out),
            Kind::Voice(voice) => voice.finish(out),
            Kind::Lossless(lossless) => {
                self.exact.clear();
                lossless.finish(&mut self.exact);
            }
        }
        if !out[before..].iter().all(|sample| sample.abs() <= LOUDEST) {
            out.truncate(before);
        }
        self.append(out);
        self.reset();
        (out.len() - before) / self.info.channels
    }

    /// The same for WMA Lossless and [`decode_exact`](Decoder::decode_exact).
    pub fn finish_exact(&mut self, out: &mut Vec<i32>) -> usize {
        let before = out.len();
        if let Kind::Lossless(lossless) = &mut self.kind {
            lossless.finish(out);
        }
        self.reset();
        (out.len() - before) / self.info.channels
    }

    /// Appends the samples of WMA Lossless, if it is that.
    fn append(&mut self, out: &mut Vec<f64>) {
        if self.info.lossless {
            let scale = 1.0 / f64::from(1u32 << (self.info.bits - 1));
            out.extend(self.exact.iter().map(|&sample| f64::from(sample) * scale));
        }
    }

    /// Forgets what the packets before left, to go on with one that does not
    /// follow them. The first one after it gives fewer frames than when
    /// playing through, or none, and what is missing is at its start.
    pub fn reset(&mut self) {
        match &mut self.kind {
            Kind::Standard(standard) => standard.reset(),
            Kind::Pro(pro) => pro.reset(),
            Kind::Lossless(lossless) => lossless.reset(),
            Kind::Voice(voice) => voice.reset(),
        }
    }

    /// Whether any packet so far had some of its sound in what WMA 10 Pro adds
    /// at low bit rates, which is not decoded: the high frequencies are missing
    /// then or, in a few files, everything.
    pub fn left_out(&self) -> bool {
        matches!(&self.kind, Kind::Pro(pro) if pro.left_out())
    }

    /// Fills what the encoder left out with the noise that FFmpeg makes up,
    /// only to compare with it: it does not come out the same after a seek.
    #[doc(hidden)]
    pub fn count_noise(&mut self) {
        match &mut self.kind {
            Kind::Standard(standard) => standard.noise.like_ffmpeg(),
            Kind::Voice(voice) => voice.count_noise(),
            _ => (),
        }
    }
}
