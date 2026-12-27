//! Monkey's Audio (.ape), from version 3.80 to today's: every compression
//! level, 8 to 32 bits, floating point, any number of channels.
//!
//! Frames of some seconds that decode on their own, found through a table of
//! where they start, each with a checksum of the samples. A sample is coded
//! by [`entropy`] as the error of a chain of adaptive predictors
//! ([`predict`]; [`old`] before 3.93). Written after Matthew T. Ashland's SDK
//! (`THIRD-PARTY.md`).
//!
//! A frame is up to half a minute of music that takes a moment to decode, and
//! nothing of it can be trusted before its checksum: while one is played, a
//! thread decodes the next.

mod entropy;
mod old;
mod predict;

use crate::crc32::Crc32;
use crate::{Blocks, Format, Info, Input, Result, invalid, read_up_to, u16_at, u32_at, unsupported};
use entropy::{HighBits, Range, State};
#[cfg(target_arch = "x86_64")]
use predict::Avx2;
use predict::{Depth, Narrow, Predictor, Predictor393, Wide};
use std::io::{Read, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The oldest version decoded (thousandths): nobody else reads older ones.
const OLDEST: u16 = 3800;
/// Samples of a frame, all channels, at most: far above what the encoders
/// make, so that a damaged header does not ask for all the memory.
const MOST: u64 = 1 << 25;

/// Format flags.
const EIGHT_BITS: u16 = 1;
const HAS_CRC: u16 = 2;
const HAS_PEAK: u16 = 4;
const TWENTY_FOUR_BITS: u16 = 8;
const HAS_SEEK_COUNT: u16 = 0x10;
const NO_WAV_HEADER: u16 = 0x20;
const FLOATING_POINT: u16 = 0x1000;

/// What a frame's checksum says about the frame, when its top bit is set.
const SILENT_FIRST: u32 = 1;
const SILENT_SECOND: u32 = 2;
const BOTH_THE_SAME: u32 = 4;

/// What decoding a frame needs to know of the file.
#[derive(Clone, Copy)]
struct Kind {
    version: u16,
    /// Compression level: 1000 (fast) to 5000 (insane).
    level: u16,
    channels: usize,
    bits: u32,
    crc: bool,
    float: bool,
}

/// The file's header, from either of its two layouts.
struct Header {
    kind: Kind,
    rate: u32,
    /// Frames of sound in each frame of the file, and in the last one.
    block: u32,
    last: u32,
    count: u32,
    /// Bytes of the table of starts, and where it is.
    table: u64,
    table_at: u64,
    /// Bytes at the end of the file (or of the frames) that are not sound.
    end: End,
}

enum End {
    /// Bytes of frames, from the first one's start.
    Frames(u64),
    /// Bytes after the last frame, without counting tags.
    After(u64),
}

fn read_header(source: &mut Input, start: u64) -> Result<Header> {
    source.seek(SeekFrom::Start(start))?;
    let mut h = [0; 52];
    if read_up_to(source, &mut h)? < h.len() {
        return invalid("a Monkey's Audio file cut in its header");
    }
    let version = u16_at(&h, 4);
    if version < OLDEST {
        return unsupported(format!("Monkey's Audio {}.{:03}", version / 1000, version % 1000));
    }
    if version >= 3980 {
        let mut b = [0; 24];
        let descriptor = u64::from(u32_at(&h, 8)).max(52);
        source.seek(SeekFrom::Start(start + descriptor))?;
        if read_up_to(source, &mut b)? < b.len() {
            return invalid("a Monkey's Audio file cut in its header");
        }
        let flags = u16_at(&b, 2);
        let kind = Kind {
            version,
            level: u16_at(&b, 0),
            channels: usize::from(u16_at(&b, 18)),
            bits: u32::from(u16_at(&b, 16)),
            crc: true,
            float: flags & FLOATING_POINT != 0,
        };
        return Ok(Header {
            kind,
            rate: u32_at(&b, 20),
            block: u32_at(&b, 4),
            last: u32_at(&b, 8),
            count: u32_at(&b, 12),
            table: u64::from(u32_at(&h, 16)),
            table_at: start + descriptor + u64::from(u32_at(&h, 12)).max(24),
            end: End::Frames(u64::from(u32_at(&h, 24)) | u64::from(u32_at(&h, 28)) << 32),
        });
    }
    let (level, flags) = (u16_at(&h, 6), u16_at(&h, 8));
    let count = u32_at(&h, 24);
    let mut at = 32;
    if flags & HAS_PEAK != 0 {
        at += 4;
    }
    let mut starts = count;
    if flags & HAS_SEEK_COUNT != 0 {
        starts = u32_at(&h, at);
        at += 4;
    }
    if flags & NO_WAV_HEADER == 0 {
        at += u32_at(&h, 16) as usize;
    }
    let kind = Kind {
        version,
        level,
        channels: usize::from(u16_at(&h, 10)),
        bits: match flags & (EIGHT_BITS | TWENTY_FOUR_BITS) {
            0 => 16,
            TWENTY_FOUR_BITS => 24,
            _ => 8,
        },
        crc: flags & HAS_CRC != 0 || version >= 3930,
        float: false,
    };
    let block = match version {
        3950.. => 73728 * 4,
        3900.. => 73728,
        _ if level == 4000 => 73728,
        _ => 9216,
    };
    Ok(Header {
        kind,
        rate: u32_at(&h, 12),
        block,
        last: u32_at(&h, 28),
        count,
        table: u64::from(starts) * 4,
        table_at: start + at as u64,
        end: End::After(u64::from(u32_at(&h, 20))),
    })
}

pub fn open(mut source: Input, start: u64) -> Result<(Info, Box<dyn Blocks>)> {
    let header = read_header(&mut source, start)?;
    let Header { kind, rate, block, last, count, .. } = header;
    let samples = u64::from(block) * kind.channels as u64;
    if count == 0 {
        return invalid("a Monkey's Audio file with no audio");
    }
    if !(1..=32).contains(&kind.channels) || rate == 0 || last > block || !(1..=MOST).contains(&samples) {
        return invalid("a Monkey's Audio file with a header that makes no sense");
    }
    let known = match kind.version {
        3950.. => 5000,
        _ => 4000,
    };
    if kind.level % 1000 != 0 || !(1000..=known).contains(&kind.level) || (kind.version < 3930 && kind.channels > 2) {
        return unsupported(format!("Monkey's Audio {}, level {}", kind.version, kind.level));
    }
    if !matches!(kind.bits, 8 | 16 | 24 | 32) || (kind.float && kind.bits != 32) {
        return unsupported(format!("Monkey's Audio of {} bits", kind.bits));
    }
    // Where each frame starts. (32 bits: past 4 GB they start again.)
    let mut table = Vec::new();
    source.seek(SeekFrom::Start(header.table_at))?;
    (&mut source).take(header.table.min(u64::from(count) * 4)).read_to_end(&mut table)?;
    if (table.len() as u64) < u64::from(count) * 4 {
        return invalid("a Monkey's Audio file with a cut table");
    }
    let (mut more, mut before) = (0, 0);
    let starts: Vec<u64> = table
        .chunks_exact(4)
        .map(|b| {
            let at = u32_at(b, 0);
            if at < before {
                more += 1 << 32;
            }
            before = at;
            start + more + u64::from(at)
        })
        .collect();
    // (3.80 did not start its frames at whole bytes.)
    let mut bits = Vec::new();
    if kind.version == 3800 {
        source.seek(SeekFrom::Start(header.table_at + header.table))?;
        (&mut source).take(u64::from(count)).read_to_end(&mut bits)?;
        bits.resize(count as usize, 0);
    }
    let length = source.seek(SeekFrom::End(0))?;
    let end = match header.end {
        End::Frames(bytes) => starts[0].saturating_add(bytes).min(length),
        End::After(bytes) => length.saturating_sub(bytes),
    };
    let frames = u64::from(count - 1) * u64::from(block) + u64::from(last);
    let info = Info {
        format: Format::Ape,
        rate,
        channels: kind.channels,
        bits: kind.bits,
        float: kind.float,
        dsd: false,
        lossless: true,
        frames,
    };
    let ape = Ape { source, kind, starts, bits, end, length, block, frames, next: 0, interim: false, ahead: None };
    Ok((info, Box::new(ape)))
}

struct Ape {
    source: Input,
    kind: Kind,
    starts: Vec<u64>,
    /// Bits to skip at each frame's start; empty when they are whole bytes.
    bits: Vec<u8>,
    /// Where the last frame ends, and the file.
    end: u64,
    length: u64,
    block: u32,
    frames: u64,
    next: usize,
    /// See [`Job::interim`]: what the last frame turned out to be.
    interim: bool,
    ahead: Option<Ahead>,
}

/// A frame being decoded by a thread before its turn comes; dropped, the
/// thread stops soon.
struct Ahead {
    index: usize,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<Decoded>>,
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Ape {
    /// The bytes of a frame; None where the file ends.
    fn load(&mut self, index: usize) -> Result<Option<Job>> {
        let Some(&at) = self.starts.get(index) else { return Ok(None) };
        if at >= self.length {
            return Ok(None);
        }
        // Bits come from the top of little-endian words of 32 that start with
        // the first frame.
        let into = if self.bits.is_empty() { at.wrapping_sub(self.starts[0]) % 4 } else { 0 };
        let from = at - into.min(at);
        let blocks = u64::from(self.block).min(self.frames - index as u64 * u64::from(self.block));
        // (Never more than noise takes, whatever the table says.)
        let most = blocks * self.kind.channels as u64 * 8 + 1024;
        let to = self.starts.get(index + 1).copied();
        let wanted = (to.unwrap_or(self.end).saturating_sub(from) + 8).min(most);
        self.source.seek(SeekFrom::Start(from))?;
        let mut data = Vec::new();
        (&mut self.source).take(wanted).read_to_end(&mut data)?;
        if to.is_some_and(|to| to > self.length) {
            return Ok(None); // the file was cut here
        }
        data.resize(data.len().next_multiple_of(4), 0);
        for word in data.as_chunks_mut::<4>().0 {
            word.reverse();
        }
        let bit = self.bits.get(index).map_or(into as usize * 8, |&bits| usize::from(bits));
        Ok(Some(Job { kind: self.kind, data, bit, blocks: blocks as usize, interim: self.interim }))
    }

    fn start(&mut self, index: usize) -> Result<()> {
        if let Some(job) = self.load(index)? {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            // (With no thread to be had, the frame waits for its turn.)
            self.ahead = std::thread::Builder::new()
                .name("ape".into())
                .spawn(move || job.run(&stopped))
                .ok()
                .map(|thread| Ahead { index, stop, thread: Some(thread) });
        }
        Ok(())
    }

    /// The next frame, if a thread has it or is about to.
    fn take_ahead(&mut self) -> Option<Decoded> {
        let mut ahead = self.ahead.take_if(|a| a.index == self.next)?;
        ahead.thread.take()?.join().ok()
    }
}

impl Blocks for Ape {
    fn next(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        let decoded = match self.take_ahead() {
            Some(decoded) => decoded,
            None => match self.load(self.next)? {
                Some(job) => job.run(&AtomicBool::new(false)),
                None => return Ok(false),
            },
        };
        self.interim = decoded.interim;
        self.next += 1;
        *out = decoded.samples;
        self.start(self.next)?;
        Ok(true)
    }

    fn seek(&mut self, frame: u64) -> Result<u64> {
        let block = u64::from(self.block);
        self.next = usize::try_from(frame / block).unwrap_or(usize::MAX);
        self.ahead.take_if(|a| a.index != self.next);
        Ok(self.next as u64 * block)
    }
}

/// A frame to decode.
struct Job {
    kind: Kind,
    /// Its bytes, in the order in which their bits are read.
    data: Vec<u8>,
    /// Where its first bit is.
    bit: usize,
    /// Frames of sound in it.
    blocks: usize,
    /// For a while (until 8.50) the encoder made its 24-bit files with sums
    /// of 64 bits where 32 were meant, and nothing in them says so.
    interim: bool,
}

struct Decoded {
    samples: Vec<i32>,
    interim: bool,
}

impl Job {
    /// Decodes the frame; one that is damaged is silence.
    fn run(&self, stop: &AtomicBool) -> Decoded {
        let both = self.kind.bits == 24 && self.kind.version >= 3950;
        for interim in [self.interim, !self.interim] {
            if let Some(samples) = self.decode(interim, stop) {
                return Decoded { samples, interim };
            }
            if !both {
                break;
            }
        }
        Decoded { samples: vec![0; self.blocks * self.kind.channels], interim: self.interim }
    }

    fn decode(&self, interim: bool, stop: &AtomicBool) -> Option<Vec<i32>> {
        let Kind { version, level, channels, bits: width, .. } = self.kind;
        let mut bits = HighBits::new(&self.data, self.bit);
        let mut special = 0;
        let mut expected;
        if self.kind.crc {
            expected = bits.get(32);
            if version > 3820 {
                if expected >> 31 != 0 {
                    special = bits.get(32);
                }
                expected &= 0x7FFF_FFFF;
            }
        } else {
            expected = bits.rice(30)?;
            if expected == 0 {
                special = SILENT_FIRST | SILENT_SECOND;
            }
        }
        let mut out = Output { kind: self.kind, samples: Vec::new(), bytes: Vec::new(), crc: Crc32::new(), sum: 0 };
        let silent = match channels {
            1 => special & SILENT_FIRST != 0,
            2 => special & (SILENT_FIRST | SILENT_SECOND) == SILENT_FIRST | SILENT_SECOND,
            _ => false,
        };
        // (The second channel is the difference between both.)
        let same = channels == 2 && special & BOTH_THE_SAME != 0;
        if silent {
            out.samples.resize(self.blocks * channels, 0);
            out.finish(0);
        } else if version < 3930 {
            old::decode(&self.kind, &mut bits, self.blocks, same, &mut out)?;
        } else {
            let mut range = Range::new(&self.data, bits.byte());
            range.start();
            let to = &mut out;
            match (version, width) {
                (..3950, _) => self.frames(&mut range, same, || Predictor393::new(level), to, stop)?,
                (_, 32) => self.frames(&mut range, same, || Predictor::<Wide>::new(version, level, false), to, stop)?,
                #[cfg(target_arch = "x86_64")]
                _ if is_x86_feature_detected!("avx2") => {
                    // SAFETY: the processor has it.
                    unsafe { self.frames_avx2(&mut range, same, interim, to, stop)? }
                }
                _ => self.frames(&mut range, same, || Predictor::<Narrow>::new(version, level, interim), to, stop)?,
            }
        }
        let found = match self.kind.crc {
            true if version > 3820 => out.crc.value() >> 1,
            true => out.crc.value(),
            false => out.sum,
        };
        (found == expected).then_some(out.samples)
    }

    /// [`Job::frames`], built for AVX2.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn frames_avx2(
        &self,
        range: &mut Range,
        same: bool,
        interim: bool,
        out: &mut Output,
        stop: &AtomicBool,
    ) -> Option<()> {
        let Kind { version, level, .. } = self.kind;
        self.frames(range, same, || Predictor::<Avx2>::new(version, level, interim), out, stop)
    }

    /// The samples of a frame since 3.93: the channels take turns.
    #[inline(always)]
    fn frames<P: Predict>(
        &self,
        range: &mut Range,
        same: bool,
        predictor: impl Fn() -> P,
        out: &mut Output,
        stop: &AtomicBool,
    ) -> Option<()> {
        let Kind { version, channels, .. } = self.kind;
        let coded = if same { 1 } else { channels };
        let mut states: Vec<_> = (0..coded).map(|_| (State::new(), predictor())).collect();
        let mut codes = vec![[0; BLOCK]; coded];
        // Since 3.95 the second channel comes first, and each helps the other.
        let second_first = channels == 2 && version >= 3950;
        let mut left = self.blocks;
        let mut last = 0;
        while left > 0 {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let n = left.min(BLOCK);
            left -= n;
            for i in 0..n {
                for channel in 0..coded {
                    let channel = if second_first { coded - 1 - channel } else { channel };
                    codes[channel][i] = range.value(version, &mut states[channel].0)?;
                }
            }
            for ((_, predictor), codes) in states.iter_mut().zip(&mut codes) {
                predictor.filter(&mut codes[..n]);
            }
            let from = out.samples.len();
            out.samples.resize(from + n * channels, 0);
            let frames = out.samples[from..].chunks_exact_mut(channels).enumerate();
            match (&mut states[..], &codes[..]) {
                ([(_, x), (_, y)], [first, second]) if second_first => {
                    for (i, frame) in frames {
                        frame[1] = y.next(second[i], last);
                        last = x.next(first[i], frame[1]);
                        frame[0] = last;
                    }
                }
                (states, codes) => {
                    for (i, frame) in frames {
                        for ((sample, (_, predictor)), codes) in frame.iter_mut().zip(&mut *states).zip(codes) {
                            *sample = predictor.next(codes[i], 0);
                        }
                    }
                }
            }
            out.finish(from);
        }
        Some(())
    }
}

/// Samples of a channel that go through each filter at a time.
const BLOCK: usize = 4096;

/// The predictors of a channel: an entropy coder's value and the other
/// channel's sample make a sample.
trait Predict {
    /// First, the part that needs only the channel's own values.
    fn filter(&mut self, codes: &mut [i64]);
    fn next(&mut self, code: i64, other: i32) -> i32;
}

impl<D: Depth> Predict for Predictor<D> {
    #[inline(always)]
    fn filter(&mut self, codes: &mut [i64]) {
        self.filter(codes);
    }

    #[inline(always)]
    fn next(&mut self, code: i64, other: i32) -> i32 {
        self.sample(code, other)
    }
}

impl Predict for Predictor393 {
    #[inline(always)]
    fn filter(&mut self, codes: &mut [i64]) {
        self.filter(codes);
    }

    #[inline(always)]
    fn next(&mut self, code: i64, _: i32) -> i32 {
        self.sample(code as i32)
    }
}

/// Decoded samples, and the checksums of what they were in the WAV.
struct Output {
    kind: Kind,
    samples: Vec<i32>,
    bytes: Vec<u8>,
    crc: Crc32,
    /// The checksum of old files without a CRC.
    sum: u32,
}

/// Which channels are coded as a pair, the middle and the difference.
fn pairs(kind: &Kind) -> &'static [usize] {
    match (kind.channels, kind.bits) {
        (2, _) => &[0],
        (_, 8 | 32) => &[],
        (4, _) => &[0, 2],
        (6 | 7, _) => &[0, 4],
        (8.., _) => &[0, 4, 6],
        _ => &[],
    }
}

impl Output {
    /// Turns the samples from `from` on from what the predictors give into
    /// sound: s32, left-justified, or the bits of f32.
    fn finish(&mut self, from: usize) {
        let Kind { version, channels, bits, float, .. } = self.kind;
        let samples = &mut self.samples[from..];
        for &pair in pairs(&self.kind) {
            for frame in samples.chunks_exact_mut(channels) {
                frame[pair] = frame[pair].wrapping_sub(frame[pair + 1] / 2);
                frame[pair + 1] = frame[pair].wrapping_add(frame[pair + 1]);
            }
        }
        if !self.kind.crc {
            self.sum = samples.iter().fold(self.sum, |sum, s| sum.wrapping_add(s.unsigned_abs()));
        }
        self.bytes.clear();
        match bits {
            8 => {
                // (Unsigned; before 3.84 the samples were too.)
                let zero = if version > 3830 { 0x80 } else { 0 };
                self.bytes.extend(samples.iter().map(|&s| (s as u8).wrapping_add(zero)));
                samples.iter_mut().zip(&self.bytes).for_each(|(s, &b)| *s = i32::from(b ^ 0x80) << 24);
            }
            16 => {
                self.bytes.extend(samples.iter().flat_map(|&s| (s as i16).to_le_bytes()));
                samples.iter_mut().for_each(|s| *s <<= 16);
            }
            24 => {
                self.bytes.extend(samples.iter().flat_map(|&s| {
                    let [a, b, c, _] = s.to_le_bytes();
                    [a, b, c]
                }));
                samples.iter_mut().for_each(|s| *s <<= 8);
            }
            _ => self.bytes.extend(samples.iter().flat_map(|&s| s.to_le_bytes())),
        }
        self.crc.add(&self.bytes);
        if float {
            for s in samples {
                let bits = *s ^ 0x3C00_0000;
                *s = if bits < 0 { !bits | i32::MIN } else { bits };
            }
        }
    }
}
