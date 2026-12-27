//! All the streams of a packet, each with one or two channels.

use crate::head::Mapping;
use crate::packet::{LONGEST, Packet};
use crate::stream::Stream;
use crate::{Error, Head, Planes, Result};

pub struct Decoder {
    channels: usize,
    mapping: Mapping,
    gain: f64,
    streams: Vec<Stream>,
    /// Sound of a stream.
    planes: Planes,
    range: u32,
    /// Frames of the last packet.
    frames: usize,
    /// Frames of damaged packets since then, that nobody asked to conceal.
    gap: usize,
}

impl Decoder {
    pub fn new(head: &Head) -> Result<Decoder> {
        let mapping = head.mapping.clone();
        let streams = (0..mapping.streams).map(|i| Stream::new(if i < mapping.pairs { 2 } else { 1 })).collect();
        Ok(Decoder {
            channels: head.channels,
            mapping,
            gain: 10f64.powf(head.gain_db / 20.0),
            streams,
            planes: [vec![0.0; LONGEST], vec![0.0; LONGEST]],
            range: 0,
            frames: 960,
            gap: 0,
        })
    }

    /// Appends interleaved frames at 48 kHz, in the channel order of a WAV and
    /// with the gain of the header, and says how many. A damaged packet appends
    /// nothing: its place can be filled with silence or by [`Decoder::conceal`],
    /// and what comes after it can still be decoded.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize> {
        if self.gap > 0 {
            // The state goes on as if they had been heard, or the next frame
            // would not fit.
            for stream in &mut self.streams {
                stream.conceal(self.gap, &mut self.planes);
            }
            self.gap = 0;
        }
        let start = out.len();
        let result = self.lengths(packet).and_then(|frames| {
            self.frames = frames;
            out.resize(start + frames * self.channels, 0.0);
            self.play(packet, &mut out[start..])
        });
        if let Err(e) = result {
            out.truncate(start);
            self.gap = self.frames;
            return Err(e);
        }
        Ok(self.frames)
    }

    /// Frames in a packet, if it is right in all its streams.
    fn lengths(&self, packet: &[u8]) -> Result<usize> {
        let count = self.streams.len();
        let mut frames = None;
        let mut rest = packet;
        for i in 0..count {
            let (packet, size) = Packet::parse(rest, i + 1 < count)?;
            if *frames.get_or_insert(packet.frames()) != packet.frames() {
                return Err(Error::Invalid("an Opus packet with streams of different length"));
            }
            rest = &rest[size..];
        }
        Ok(frames.unwrap_or(0))
    }

    fn play(&mut self, packet: &[u8], out: &mut [f64]) -> Result<()> {
        let count = self.streams.len();
        let mut rest = packet;
        self.range = 0;
        for i in 0..count {
            let (packet, size) = Packet::parse(rest, i + 1 < count)?;
            rest = &rest[size..];
            self.streams[i].decode(&packet, &mut self.planes)?;
            self.range ^= self.streams[i].range;
            self.interleave(i, out);
        }
        Ok(())
    }

    /// Goes on for as many frames as were lost: with the last sound, which
    /// fades out, or with silence if there was none.
    pub fn conceal(&mut self, frames: usize, out: &mut Vec<f64>) -> usize {
        self.gap = 0;
        for at in (0..frames).step_by(LONGEST) {
            let piece = (frames - at).min(LONGEST);
            let start = out.len();
            out.resize(start + piece * self.channels, 0.0);
            for i in 0..self.streams.len() {
                self.streams[i].conceal(piece, &mut self.planes);
                self.interleave(i, &mut out[start..]);
            }
        }
        frames
    }

    /// Forgets all that came before: for a jump to another place.
    pub fn reset(&mut self) {
        self.streams.iter_mut().for_each(Stream::reset);
        self.gap = 0;
    }

    /// State of the range decoder after the last packet: it must be that of the
    /// encoder, if it was written down.
    pub fn final_range(&self) -> u32 {
        self.range
    }

    /// Puts a stream where it goes in the output.
    fn interleave(&self, stream: usize, out: &mut [f64]) {
        let pairs = self.mapping.pairs;
        for (c, source) in self.mapping.sources.iter().enumerate() {
            let Some(source) = source.map(usize::from) else { continue };
            let (from, side) = if source < 2 * pairs { (source / 2, source % 2) } else { (source - pairs, 0) };
            if from == stream {
                for (out, x) in out[c..].iter_mut().step_by(self.channels).zip(&self.planes[side]) {
                    *out = self.gain * x;
                }
            }
        }
    }
}
