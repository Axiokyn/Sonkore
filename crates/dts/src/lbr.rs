//! DTS Express (LBR), for low bit rates: tones, and what is left of the sound
//! in subbands, much of it noise.
//!
//! After FFmpeg's `dca_lbr.c` (LGPL-2.1 or later; Copyright (C) 2016 foo86).

mod bass;
mod read;
mod residual;
mod sound;
mod tones;

use crate::Error;
use crate::core::sound::Sound;
use crate::header::EXTENSION_RATES;
use crate::speaker::{self, C, L, LFE, LS, R, RS};
use bass::Bass;
use read::Reader;
use residual::Residual;
use sound::Bank;
use tones::Tones;

const SYNC: [u8; 4] = [0x0a, 0x80, 0x19, 0x21];

/// Most channels that are decoded.
const MOST: usize = 6;
const SUBBANDS: usize = 32;
/// Samples of each subband in a frame.
const SAMPLES: usize = 128;

const DAMAGED: Error = Error::Invalid("damaged DTS Express frame");

/// How the stream is coded: it comes in its first frame, and in others.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Setup {
    pub rate: u32,
    /// Of sound, in each packet.
    pub frames: usize,
    mask: u32,
    /// The stream has channels for a stereo mix before the others, and only
    /// those are decoded.
    bass: bool,
    /// Bits per second of each channel.
    bit_rate: u32,
    /// Channels decoded, and all there are.
    channels: usize,
    all: usize,
    /// Doublings of the number of subbands from 8, of the rate and of the
    /// part of it that is coded.
    range: u32,
    coded_range: u32,
    /// Subbands coded.
    subbands: usize,
    coded_rate: u32,
    /// From this subband on the scales have no fine detail.
    coarse_from: usize,
    /// The subbands where two channels may be only one.
    mono: std::ops::Range<usize>,
}

impl Setup {
    /// From the component's data.
    pub fn read(data: &[u8]) -> Result<Setup, Error> {
        let data = data.strip_prefix(&SYNC).ok_or(DAMAGED)?;
        match data {
            [2, head @ ..] => Setup::from_header(head),
            _ => Err(Error::Invalid("DTS Express that does not start at its beginning")),
        }
    }

    /// Bytes of it.
    const LEN: usize = 11;

    fn from_header(head: &[u8]) -> Result<Setup, Error> {
        /// Doublings of 8 kHz or so, by the code of the rate.
        const RANGES: [u32; 16] = [0, 1, 2, 3, 4, 1, 2, 3, 4, 4, 0, 1, 2, 3, 4, 4];
        let head: &[u8; Setup::LEN] = head.first_chunk().ok_or(DAMAGED)?;
        let word = |at: usize| u32::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let code = usize::from(head[0]);
        let rate = *EXTENSION_RATES.get(code).ok_or(DAMAGED)?;
        let range = RANGES[code];
        if rate > 48000 {
            return Err(Error::Unsupported("DTS Express over 48 kHz"));
        }
        let mut mask = word(1);
        if mask & 7 == 0 {
            return Err(Error::Unsupported("DTS Express with an unknown layout"));
        }
        if word(3) >> 8 != 8 {
            return Err(Error::Unsupported("DTS Express of an unknown version"));
        }
        let flags = head[5];
        if flags & 0x40 != 0 {
            return Err(Error::Unsupported("DTS Express with a mix into several channels"));
        }
        let first_rate = word(7) | u32::from(head[6] & 15) << 16;
        let bit_rate = word(9) | u32::from(head[6] >> 4) << 16;
        let halved = match flags >> 2 & 7 {
            5 => 0,
            2 => 1,
            4 => 2,
            _ => return Err(Error::Unsupported("DTS Express with an unknown band limit")),
        };
        let coded_range = range.checked_sub(halved).ok_or(DAMAGED)?;
        // The filter for the bass channel is for the highest rates.
        let mut bass = flags & 2 != 0 && range == 2;
        let mut all = speaker::count_pairs(mask & !8) as usize;
        let mut channels = all.min(MOST);
        // The mix does not count here.
        let bit_rate = bit_rate / all as u32;
        let per_channel = first_rate / (all as u32 + 2);
        if flags & 0x20 != 0 {
            if !(3..=30).contains(&all) {
                return Err(DAMAGED);
            }
            all += 2;
            channels = 2;
            mask = 2;
            bass = false;
        }
        let coded_rate = rate >> halved;
        let subbands = 8 << coded_range;
        let up_to = |hertz: u32| (subbands * hertz as usize / (coded_rate as usize / 2)).min(subbands);
        let coarse_from = up_to(match per_channel {
            44000.. => 24000,
            25000.. => 18000,
            _ => 16000,
        });
        Ok(Setup {
            rate,
            frames: 1024 << range,
            mask,
            bass,
            bit_rate,
            channels,
            all,
            range,
            coded_range,
            subbands,
            coded_rate,
            coarse_from,
            mono: up_to(2000)..up_to(14000),
        })
    }

    /// The loudspeakers of the channels, in the order they are coded.
    pub fn speakers(&self) -> Vec<usize> {
        self.coded().chain(self.bass.then_some(LFE)).collect()
    }

    fn coded(&self) -> impl Iterator<Item = usize> {
        const GROUPS: [(u32, &[usize]); 3] = [(2, &[L, R]), (4, &[LS, RS]), (1, &[C])];
        GROUPS.iter().filter(|(bit, _)| self.mask & bit != 0).flat_map(|(_, s)| s.iter().copied())
    }
}

/// Where the data of each chunk of a frame is; empty if it did not come.
#[derive(Default)]
struct Chunks<'a> {
    bass: &'a [u8],
    tones: &'a [u8],
    /// The chunk of tones starts with their scales, or has them.
    tones_scaled: bool,
    tones_coded: bool,
    /// The same apart, by length of the tones.
    tone_groups: [&'a [u8]; 5],
    /// By pairs of channels.
    grid_1: [&'a [u8]; 3],
    fine: [&'a [u8]; 3],
    samples_1: [&'a [u8]; 3],
    samples_2: [&'a [u8]; 3],
}

pub struct Lbr {
    setup: Setup,
    /// The frame with the bits of each byte turned round, so that they go
    /// from the highest down as everywhere else.
    turned: Vec<u8>,
    /// The checksums of this stream are right when nothing is wrong.
    checked: bool,
    /// The last frame, counted up to 31.
    frame: u32,
    bass: Bass,
    tones: Tones,
    residual: Residual,
    bank: Bank,
    sound: Sound<f64>,
}

impl Lbr {
    pub fn new(setup: Setup) -> Lbr {
        let speakers = setup.speakers();
        let mut sound = Sound::new(speakers.len(), setup.frames);
        sound.start(&speakers, false, setup.frames);
        Lbr {
            turned: Vec::with_capacity(1 << 14),
            checked: false,
            frame: 0,
            bass: Bass::new(),
            tones: Tones::new(),
            residual: Residual::new(&setup),
            bank: Bank::new(&setup),
            sound,
            setup,
        }
    }

    pub fn reset(&mut self) {
        self.frame = 0;
        self.bass.reset();
        self.tones.reset();
        self.residual.reset();
        self.bank.reset();
    }

    /// Decodes a frame.
    pub fn decode(&mut self, data: &[u8]) -> Result<&Sound<f64>, Error> {
        let rest = match data.strip_prefix(&SYNC).ok_or(DAMAGED)? {
            [1, rest @ ..] => rest,
            [2, rest @ ..] => {
                let setup = Setup::from_header(rest)?;
                if setup != self.setup {
                    if (setup.rate, setup.frames) != (self.setup.rate, self.setup.frames) {
                        return Err(crate::CHANGED);
                    }
                    let checked = self.checked;
                    *self = Lbr { checked, ..Lbr::new(setup) };
                }
                &rest[Setup::LEN..]
            }
            _ => return Err(DAMAGED),
        };
        let (kind, data, _) = chunk(rest).ok_or(DAMAGED)?;
        if rest.len() < data.len() + 2 {
            return Err(DAMAGED);
        }
        let mut summed = false;
        let data = match kind & 0x7f {
            4 => {
                let (sum, data) = data.split_first_chunk::<2>().ok_or(DAMAGED)?;
                // The sum is of the bytes of the chunk, its header included.
                let head = &rest[..if kind & 0x80 != 0 { 3 } else { 2 }];
                let found = head.iter().chain(data).fold(0u16, |sum, &b| sum.wrapping_add(b.into()));
                summed = found == u16::from_be_bytes(*sum);
                self.checked |= summed;
                if self.checked && !summed {
                    return Err(Error::Invalid("DTS Express frame with a wrong checksum"));
                }
                data
            }
            6 => data,
            _ => return Err(DAMAGED),
        };
        let mut turned = std::mem::take(&mut self.turned);
        turned.clear();
        turned.extend(data.iter().map(|b| b.reverse_bits()));
        let read = self.read_chunks(data, &turned);
        self.turned = turned;
        // With the right checksum it is an oddity of the encoder: what could
        // be read is as much as there is.
        if read.is_err() && !summed {
            return Err(DAMAGED);
        }
        self.render();
        Ok(&self.sound)
    }

    fn read_chunks(&mut self, mut data: &[u8], turned: &[u8]) -> Result<(), Error> {
        let mut chunks = Chunks::default();
        let mut at = 0;
        while !data.is_empty() {
            let Some((kind, body, len)) = chunk(data) else { break };
            let start = at + len - body.len();
            let body = &turned[start..start + body.len()];
            let kind = usize::from(kind & 0x7f);
            match kind {
                0x0a => chunks.bass = body,
                0x0e | 0x10 | 0x16 => {
                    chunks.tones = body;
                    chunks.tones_scaled = kind != 0x10;
                    chunks.tones_coded = kind != 0x0e;
                }
                0x11..=0x15 => chunks.tone_groups[0x15 - kind] = body,
                0x17..=0x1b => chunks.tone_groups[0x1b - kind] = body,
                0x30..=0x32 => chunks.grid_1[kind - 0x30] = body,
                0x40..=0x42 => chunks.fine[kind - 0x40] = body,
                0x50..=0x52 => chunks.samples_1[kind - 0x50] = body,
                0x60..=0x62 => chunks.samples_2[kind - 0x60] = body,
                _ => {}
            }
            at += len;
            data = &data[len..];
        }
        self.frame = (self.frame + 1) % 32;
        let setup = &self.setup;
        self.tones.start(self.frame);
        self.residual.start(self.frame);
        // Each chunk is read whatever becomes of the others.
        let mut done = self.bass.read(chunks.bass, setup.bass);
        if !chunks.tones.is_empty() {
            let mut reader = Reader::new(chunks.tones);
            if chunks.tones_scaled {
                done = done.and(self.tones.read_scales(&mut reader));
            }
            if chunks.tones_coded {
                let groups = (0..5).try_for_each(|group| self.tones.read(&mut reader, setup, self.frame, group));
                done = done.and(groups);
            }
        }
        for (group, data) in chunks.tone_groups.iter().enumerate().filter(|(_, d)| !d.is_empty()) {
            done = done.and(self.tones.read(&mut Reader::new(data), setup, self.frame, group));
        }
        for pair in 0..setup.channels.div_ceil(2) {
            let data = [chunks.grid_1[pair], chunks.fine[pair], chunks.samples_1[pair], chunks.samples_2[pair]];
            done = done.and(self.residual.read(setup, self.frame, pair, data));
        }
        done
    }

    fn render(&mut self) {
        let setup = &self.setup;
        let heard = setup.coded().count();
        for pair in 0..setup.channels.div_ceil(2) {
            self.residual.finish(setup, self.frame, pair);
            for ch in (pair * 2..pair * 2 + 2).take_while(|&ch| ch < heard) {
                let (tones, samples) = (&mut self.tones, self.residual.samples(ch));
                self.bank.turn(setup, ch, self.frame, tones, samples, self.sound.plane(ch));
                self.residual.keep(ch);
            }
        }
        if setup.bass {
            self.bass.render(16 << setup.range, self.sound.plane(heard));
        }
    }
}

/// The chunk that starts `data`: its kind, its data and all of its length.
/// One that says to be longer than there is goes to the end.
fn chunk(data: &[u8]) -> Option<(u8, &[u8], usize)> {
    let &kind = data.first()?;
    let (len, head) = if kind & 0x80 != 0 {
        (usize::from(u16::from_be_bytes([*data.get(1)?, *data.get(2)?])), 3)
    } else {
        (usize::from(*data.get(1)?), 2)
    };
    let end = (head + len).min(data.len());
    Some((kind, &data[head..end], end))
}

/// Frames of sound in the packet whose component starts `data`, and their
/// rate, if it says so.
pub fn duration(data: &[u8]) -> Option<(usize, u32)> {
    Setup::read(data).ok().map(|s| (s.frames, s.rate))
}
