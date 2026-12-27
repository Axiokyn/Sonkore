//! Matroska and WebM.
//!
//! Its times are rounded, to a millisecond as a rule. Where every packet has
//! the same frames, the nearest multiple of them is the exact place; Vorbis,
//! whose packets differ, is counted from the start of the file.

use std::collections::VecDeque;

use sonkore_lossless::{Error, Result, mlp};

use crate::codec::{self, Made};
use crate::pcm::{self, Pcm};
use crate::reader::{Bytes, Reader};
use crate::track::{Codec, Found, Packet, Packets, Place};
use crate::{Info, invalid, unsupported};

const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1f43_b675;
const CUES: u32 = 0x1c53_bb6b;
const TRACKS: u32 = 0x1654_ae6b;
const INFO: u32 = 0x1549_a966;
const SEEK_HEAD: u32 = 0x114d_9b74;

#[derive(Clone, Copy)]
struct Element {
    id: u32,
    body: u64,
    /// None: until something that cannot be inside it.
    end: Option<u64>,
}

/// The head of the element at `at`.
fn element(reader: &mut Reader, at: u64) -> Result<Option<Element>> {
    let head = reader.get(at, 12)?;
    let Some(&first) = head.first() else { return Ok(None) };
    let n = first.leading_zeros() as usize + 1;
    let Some(id) = head.get(..n).filter(|_| n <= 4) else { return Ok(None) };
    let id = id.iter().fold(0, |id, &b| id << 8 | u32::from(b));
    let Some((size, m)) = number(&head[n..]) else { return Ok(None) };
    let body = at + (n + m) as u64;
    Ok(Some(Element { id, body, end: size.map(|size| body.saturating_add(size)) }))
}

/// A number of a length of its own, and that length. The number is None when
/// all its bits are ones: not known.
fn number(bytes: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *bytes.first()?;
    let n = first.leading_zeros() as usize + 1;
    let all = bytes.get(..n).filter(|_| n <= 8)?;
    let value = all.iter().fold(0u64, |value, &b| value << 8 | u64::from(b));
    let mask = (1u64 << (7 * n)) - 1;
    Some((Some(value & mask).filter(|&v| v != mask), n))
}

/// The elements in a stretch, whole ones only.
fn elements(reader: &mut Reader, mut at: u64, end: u64) -> Result<Vec<Element>> {
    let mut out = Vec::new();
    while at < end
        && let Some(e) = element(reader, at)?
        && let Some(next) = e.end
        && next <= end
    {
        out.push(e);
        at = next;
    }
    Ok(out)
}

fn unsigned(reader: &mut Reader, e: Element) -> Result<u64> {
    let bytes = body(reader, e, 8)?;
    Ok(bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b)))
}

fn float(reader: &mut Reader, e: Element) -> Result<f64> {
    let bytes = body(reader, e, 8)?;
    let bytes = bytes.as_slice();
    Ok(match bytes.len() {
        4 => bytes.be32(0).map_or(0.0, |b| f32::from_bits(b).into()),
        _ => bytes.be64(0).map_or(0.0, f64::from_bits),
    })
}

fn body(reader: &mut Reader, e: Element, most: usize) -> Result<Vec<u8>> {
    let size = e.end.unwrap_or(e.body) - e.body;
    Ok(reader.get(e.body, usize::try_from(size).unwrap_or(most).min(most))?.to_vec())
}

#[derive(Default)]
struct Track {
    number: u64,
    codec: String,
    private: Vec<u8>,
    rate: f64,
    channels: u64,
    bits: u64,
    /// The encoder's delay, in nanoseconds.
    delay: Option<u64>,
    /// Bytes left out at the start of every packet.
    prefix: Vec<u8>,
    /// Why it cannot be read.
    why: Option<&'static str>,
}

fn track(reader: &mut Reader, entry: Element) -> Result<Option<Track>> {
    let mut track = Track { rate: 8000.0, channels: 1, ..Track::default() };
    let mut sound = false;
    for e in elements(reader, entry.body, entry.end.unwrap_or(entry.body))? {
        match e.id {
            0xd7 => track.number = unsigned(reader, e)?,
            0x83 => sound = unsigned(reader, e)? == 2,
            0x86 => track.codec = String::from_utf8_lossy(&body(reader, e, 64)?).trim_end_matches('\0').into(),
            0x63a2 => track.private = body(reader, e, 16 << 20)?,
            0x56aa => track.delay = Some(unsigned(reader, e)?),
            0xe1 => {
                for e in elements(reader, e.body, e.end.unwrap_or(e.body))? {
                    match e.id {
                        0xb5 => track.rate = float(reader, e)?,
                        0x9f => track.channels = unsigned(reader, e)?,
                        0x6264 => track.bits = unsigned(reader, e)?,
                        _ => {}
                    }
                }
            }
            0x6d80 => encodings(reader, e, &mut track)?,
            _ => {}
        }
    }
    Ok(Some(track).filter(|_| sound))
}

/// What was done to the packets: only the leaving out of bytes that are
/// always the same is undone here.
fn encodings(reader: &mut Reader, list: Element, track: &mut Track) -> Result<()> {
    for encoding in elements(reader, list.body, list.end.unwrap_or(list.body))? {
        for e in elements(reader, encoding.body, encoding.end.unwrap_or(encoding.body))? {
            match e.id {
                0x5034 => {
                    let mut kind = 0;
                    for e in elements(reader, e.body, e.end.unwrap_or(e.body))? {
                        match e.id {
                            0x4254 => kind = unsigned(reader, e)?,
                            0x4255 => track.prefix = body(reader, e, 1 << 10)?,
                            _ => {}
                        }
                    }
                    if kind != 3 {
                        track.why = Some("Matroska with packed blocks");
                    }
                }
                0x5035 => track.why = Some("a file protected against copying"),
                _ => {}
            }
        }
    }
    Ok(())
}

fn make(track: &Track, first: &[Vec<u8>]) -> Result<Made> {
    if let Some(why) = track.why {
        return unsupported(why);
    }
    let private = track.private.as_slice();
    let bytes = track.bits.div_ceil(8) as usize;
    let kind = match track.codec.as_str() {
        "A_FLAC" => return codec::flac(private.get(8..).unwrap_or_default()),
        "A_ALAC" => return codec::alac(private),
        "A_MPEG/L1" | "A_MPEG/L2" | "A_MPEG/L3" => {
            let layer = track.codec.as_bytes()[8] - b'0';
            return codec::mpeg(layer, track.rate as u32, track.channels as usize);
        }
        // (Old ones have their configuration in the name.)
        name if name.starts_with("A_AAC") => {
            let first: Vec<&[u8]> = first.iter().map(|packet| packet.as_slice()).collect();
            let own = aac_config(track);
            return codec::aac(if private.is_empty() { &own } else { private }, &first);
        }
        "A_TRUEHD" | "A_MLP" => return codec::mlp(first),
        name if name.starts_with("A_AC3") || name == "A_EAC3" => return codec::ac3(first),
        name if name.starts_with("A_DTS") => return codec::dts(first),
        "A_OPUS" => return codec::opus(private),
        "A_VORBIS" => {
            let Some([first, _, setup]) = laced(private) else { return invalid("Vorbis with no description") };
            return codec::vorbis(first, setup);
        }
        "A_PCM/INT/LIT" if bytes == 1 => Some(pcm::Kind::U8),
        "A_PCM/INT/LIT" => pcm::Kind::integer(bytes, false),
        "A_PCM/INT/BIG" => pcm::Kind::integer(bytes, true),
        "A_PCM/FLOAT/IEEE" => pcm::Kind::float(bytes, false),
        other => return unsupported(format!("Matroska with {other}")),
    };
    let Some(kind) = kind else { return unsupported(format!("Matroska with {} bits", track.bits)) };
    let (rate, channels) = crate::check(track.rate, u32::try_from(track.channels).unwrap_or(0))?;
    let (float, bits) = (kind.is_float(), track.bits as u32);
    let info = Info { codec: "PCM", rate, channels, bits, float, lossless: true, frames: None };
    Ok(Made { codec: Box::new(Pcm { kind, channels, speakers: 0 }), info, unit: None, lead: 0 })
}

/// The configuration of AAC that a track without one has, from its rate and
/// its channels.
fn aac_config(track: &Track) -> [u8; 2] {
    const RATES: [u32; 13] =
        [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350];
    let index = RATES.iter().position(|&rate| rate <= track.rate as u32).unwrap_or(12) as u8;
    let channels = if track.channels == 8 { 7 } else { track.channels as u8 & 15 };
    [2 << 3 | index >> 1, index << 7 | channels << 3]
}

/// Vorbis's three headers in one: how many less one, the sizes of all but
/// the last, and they.
fn laced(private: &[u8]) -> Option<[&[u8]; 3]> {
    let (&2, mut rest) = private.split_first()? else { return None };
    let mut sizes = [0; 2];
    for size in &mut sizes {
        loop {
            let (&byte, after) = rest.split_first()?;
            rest = after;
            *size += usize::from(byte);
            if byte < 255 {
                break;
            }
        }
    }
    let (first, rest) = rest.split_at_checked(sizes[0])?;
    let (second, third) = rest.split_at_checked(sizes[1])?;
    Some([first, second, third])
}

/// A stretch of sound that can be gone to.
#[derive(Clone, Copy, Debug)]
struct Cluster {
    /// In ticks.
    time: u64,
    at: u64,
    /// The frame after its first packet, when it was counted.
    end: Option<i64>,
}

/// A packet, still in the file.
#[derive(Clone, Copy)]
struct Piece {
    at: u64,
    size: usize,
    /// When its block starts, for the block's first packet.
    time: Option<u64>,
    discard: u64,
    /// The cluster it is in, and whether it is the first there.
    cluster: Option<(u64, u64)>,
}

struct Blocks {
    reader: Reader,
    track: u64,
    at: u64,
    /// The time of the cluster it is in, and where that starts.
    time: u64,
    cluster: u64,
    first: bool,
    pieces: VecDeque<Piece>,
}

impl Blocks {
    fn go(&mut self, at: u64) {
        self.at = at;
        self.pieces.clear();
    }

    /// The next packet of the track. None at the end.
    fn next(&mut self) -> Result<Option<Piece>> {
        loop {
            if let Some(piece) = self.pieces.pop_front() {
                return Ok(Some(piece));
            }
            let Some(e) = element(&mut self.reader, self.at)? else {
                if self.at + 4 > self.reader.length() || !self.resume()? {
                    return Ok(None);
                }
                continue;
            };
            match e.id {
                CLUSTER | SEGMENT => {
                    self.cluster = self.at;
                    self.first = true;
                    self.at = e.body;
                    continue;
                }
                0xe7 => self.time = unsigned(&mut self.reader, e)?,
                0xa3 => self.block(e, 0)?,
                0xa0 => {
                    let (mut block, mut discard) = (None, 0);
                    for e in elements(&mut self.reader, e.body, e.end.unwrap_or(e.body))? {
                        match e.id {
                            0xa1 => block = Some(e),
                            0x75a2 => {
                                let bytes = body(&mut self.reader, e, 8)?;
                                let sign = if bytes.first().is_some_and(|b| b & 0x80 != 0) { -1 } else { 0 };
                                let padding = bytes.iter().fold(sign, |n: i64, &b| n << 8 | i64::from(b));
                                discard = padding.max(0) as u64;
                            }
                            _ => {}
                        }
                    }
                    if let Some(block) = block {
                        self.block(block, discard)?;
                    }
                }
                _ => {}
            }
            match e.end {
                Some(end) if end <= self.reader.length() => self.at = end,
                // Damaged, or cut short.
                _ => {
                    self.at += 1;
                    if !self.resume()? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Looks for the next cluster.
    fn resume(&mut self) -> Result<bool> {
        loop {
            let near = self.reader.get(self.at, 32 << 10)?;
            if near.len() < 4 {
                return Ok(false);
            }
            if let Some(i) = near.windows(4).position(|w| w == CLUSTER.to_be_bytes()) {
                self.at += i as u64;
                return Ok(true);
            }
            self.at += near.len() as u64 - 3;
        }
    }

    /// Takes a block apart.
    fn block(&mut self, e: Element, discard: u64) -> Result<()> {
        let end = e.end.unwrap_or(e.body).min(self.reader.length());
        // (The sizes of up to 256 packets are at the front.)
        let size = (end - e.body) as usize;
        let head = self.reader.get(e.body, size.min(2 << 10))?;
        let Some((Some(track), n)) = number(head) else { return Ok(()) };
        let (Some(time), Some(&flags)) = (head.be16(n), head.get(n + 2)) else { return Ok(()) };
        if track != self.track {
            return Ok(());
        }
        let mut at = n + 3;
        let mut sizes: Vec<usize> = Vec::new();
        if flags & 6 != 0 {
            let Some(&count) = head.get(at) else { return Ok(()) };
            at += 1;
            let count = usize::from(count);
            let listed = match flags >> 1 & 3 {
                1 => xiph(head, &mut at, count),
                3 => ebml(head, &mut at, count),
                _ => Some(vec![size.saturating_sub(at) / (count + 1); count]),
            };
            let Some(listed) = listed else { return Ok(()) };
            sizes = listed;
        }
        let used = sizes.iter().sum::<usize>();
        let Some(last) = size.checked_sub(at + used) else { return Ok(()) };
        sizes.push(last);
        let time = self.time.saturating_add_signed((time as i16).into());
        let mut place = e.body + at as u64;
        let count = sizes.len();
        for (i, size) in sizes.into_iter().enumerate() {
            let cluster = std::mem::take(&mut self.first).then_some((self.time, self.cluster));
            let discard = if i + 1 == count { discard } else { 0 };
            self.pieces.push_back(Piece { at: place, size, time: (i == 0).then_some(time), discard, cluster });
            place += size as u64;
        }
        Ok(())
    }
}

fn xiph(head: &[u8], at: &mut usize, count: usize) -> Option<Vec<usize>> {
    let mut size = || {
        let mut size = 0;
        loop {
            let byte = *head.get(*at)?;
            *at += 1;
            size += usize::from(byte);
            if byte < 255 {
                return Some(size);
            }
        }
    };
    (0..count).map(|_| size()).collect()
}

/// The first size, and then how much each differs from the one before.
fn ebml(head: &[u8], at: &mut usize, count: usize) -> Option<Vec<usize>> {
    let mut size = 0i64;
    let mut next = |i: usize| {
        let (value, n) = number(head.get(*at..)?)?;
        *at += n;
        let value = value? as i64;
        size = if i == 0 { value } else { size + value - ((1 << (7 * n - 1)) - 1) };
        usize::try_from(size).ok()
    };
    (0..count).map(&mut next).collect()
}

pub struct Matroska {
    blocks: Blocks,
    prefix: Vec<u8>,
    clusters: Vec<Cluster>,
    clock: Clock,
    counter: Box<dyn Codec>,
    /// The first packet, or the first after a seek: its place has to be said.
    begin: bool,
    /// The place after the first packet of the cluster gone to.
    end: Option<i64>,
    /// Its place, if its time alone does not tell.
    start: Option<i64>,
    heard: i64,
}

/// From the file's times to frames.
struct Clock {
    /// Nanoseconds in a tick.
    tick: u64,
    rate: u32,
    /// When the first packet starts, in ticks.
    origin: u64,
    /// The frames of each packet, if all are alike.
    unit: Option<u64>,
    /// Frames before the first one heard.
    lead: i64,
    /// Where packets are so short that several have the same time: how far
    /// off the times of a few are, on average.
    off: Option<f64>,
}

/// How many packets tell where such a one is. (The times of those of TrueHD
/// repeat after 6.)
const MANY: usize = 30;

/// The times of packets in a row, and which of them each is of.
type Times = VecDeque<(u64, u64)>;

impl Clock {
    /// How far the times of a few packets in a row are after what the first
    /// of the row, the one numbered 0, would have if it was at 0, on average.
    fn average(&self, times: &Times) -> f64 {
        let unit = self.unit.unwrap_or(0) as f64;
        let frames = self.tick as f64 * f64::from(self.rate) / 1e9;
        let after = |&(index, time): &(u64, u64)| (time as f64 - self.origin as f64) * frames - index as f64 * unit;
        times.iter().map(after).sum::<f64>() / times.len() as f64
    }

    /// The first frame of the packet numbered 0 of a row.
    fn exact(&self, times: &Times) -> Option<i64> {
        let (unit, off) = (self.unit? as f64, self.off?);
        (!times.is_empty()).then(|| ((self.average(times) - off) / unit).round() as i64 * unit as i64 - self.lead)
    }

    fn frames(&self, nanoseconds: u128) -> i64 {
        ((nanoseconds * u128::from(self.rate) + 500_000_000) / 1_000_000_000) as i64
    }

    /// The first frame of a packet of this time.
    fn place(&self, time: u64) -> i64 {
        let frames = self.frames(u128::from(time.saturating_sub(self.origin)) * u128::from(self.tick));
        let slack = self.frames(self.tick.into()) + 2;
        let snapped = self.unit.map(|unit| (frames + unit as i64 / 2) / unit as i64 * unit as i64);
        snapped.filter(|s| (s - frames).abs() <= slack).unwrap_or(frames) - self.lead
    }
}

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let Some(Element { end: Some(at), .. }) = element(&mut reader, start)? else {
        return invalid("a damaged Matroska file");
    };
    let segment = match element(&mut reader, at)? {
        Some(e) if e.id == SEGMENT => e.body,
        _ => return invalid("a damaged Matroska file"),
    };
    let mut tick = 1_000_000;
    let mut tracks = Vec::new();
    let (mut cues, mut elsewhere) = (None, None);
    let mut at = segment;
    let sound = loop {
        let Some(e) = element(&mut reader, at)? else { return invalid("a Matroska file without sound") };
        let end = e.end.unwrap_or(reader.length());
        match e.id {
            CLUSTER => break at,
            CUES => cues = Some(e),
            INFO => {
                for e in elements(&mut reader, e.body, end)? {
                    if e.id == 0x002a_d7b1 {
                        tick = unsigned(&mut reader, e)?.max(1);
                    }
                }
            }
            SEEK_HEAD => elsewhere = head(&mut reader, e, segment)?.or(elsewhere),
            TRACKS => {
                for e in elements(&mut reader, e.body, end)? {
                    tracks.extend(track(&mut reader, e)?);
                }
            }
            _ => {}
        }
        at = end;
    };
    let mut blocks =
        Blocks { reader, track: 0, at: sound, time: 0, cluster: sound, first: true, pieces: VecDeque::new() };
    let mut why = None;
    let mut found = None;
    for track in tracks {
        blocks.track = track.number;
        let first = few(&mut blocks, &track)?;
        blocks.go(sound);
        match make(&track, &first) {
            Ok(made) => {
                found = Some((track, first, made));
                break;
            }
            Err(e) => why = why.or(Some(e)),
        }
    }
    let Some((track, first, made)) = found else {
        return Err(why.unwrap_or_else(|| Error::Invalid("a Matroska file without sound".into())));
    };
    let reader = &mut blocks.reader;
    if cues.is_none()
        && let Some(at) = elsewhere
        && let Some(e) = element(reader, at)?
    {
        cues = Some(e).filter(|e| e.id == CUES);
    }
    let mut clusters = match cues {
        Some(e) => points(reader, e, segment, track.number)?,
        None => Vec::new(),
    };
    clusters.retain(|c| c.at >= sound);
    let mut info = made.info;
    let mut lead = made.lead as i64;
    let mut clock = Clock { tick, rate: info.rate, origin: 0, unit: made.unit, lead: 0, off: None };
    if made.lead == 0
        && let Some(delay) = track.delay
    {
        lead = clock.frames(delay.into());
    }
    clock.lead = lead;
    let mut matroska = Matroska {
        blocks,
        prefix: track.prefix.clone(),
        clusters,
        clock,
        counter: made.codec,
        begin: true,
        end: None,
        start: None,
        heard: i64::MAX,
    };
    matroska.measure(sound)?;
    matroska.heard = matroska.heard.max(0);
    info.frames = Some(matroska.heard as u64);
    Ok(Found { info, codec: make(&track, &first)?.codec, packets: Box::new(matroska) })
}

/// The first packets, of what only they tell everything about.
fn few(blocks: &mut Blocks, track: &Track) -> Result<Vec<Vec<u8>>> {
    let (most, told): (usize, fn(&[u8]) -> bool) = match track.codec.as_str() {
        name if ["A_AAC", "A_AC3", "A_EAC3", "A_DTS"].iter().any(|codec| name.starts_with(codec)) => {
            (codec::FIRST, |_| false)
        }
        "A_TRUEHD" | "A_MLP" => (codec::SYNC, |packet| mlp::Config::parse(packet).is_some()),
        _ => return Ok(Vec::new()),
    };
    let mut all = Vec::new();
    while all.len() < most
        && !all.last().is_some_and(|packet: &Vec<u8>| told(packet))
        && let Some(piece) = blocks.next()?
    {
        let mut packet = track.prefix.clone();
        packet.extend_from_slice(blocks.reader.get(piece.at, piece.size)?);
        all.push(packet);
    }
    Ok(all)
}

/// Where the index is, if it is after the sound.
fn head(reader: &mut Reader, list: Element, segment: u64) -> Result<Option<u64>> {
    for seek in elements(reader, list.body, list.end.unwrap_or(list.body))? {
        let (mut id, mut at) = (0, 0);
        for e in elements(reader, seek.body, seek.end.unwrap_or(seek.body))? {
            match e.id {
                0x53ab => id = unsigned(reader, e)?,
                0x53ac => at = unsigned(reader, e)?,
                _ => {}
            }
        }
        if id == u64::from(CUES) {
            return Ok(segment.checked_add(at));
        }
    }
    Ok(None)
}

/// The clusters that the index lists for a track.
fn points(reader: &mut Reader, cues: Element, segment: u64, track: u64) -> Result<Vec<Cluster>> {
    let mut out: Vec<Cluster> = Vec::new();
    for point in elements(reader, cues.body, cues.end.unwrap_or(cues.body))? {
        let mut time = 0;
        for e in elements(reader, point.body, point.end.unwrap_or(point.body))? {
            match e.id {
                0xb3 => time = unsigned(reader, e)?,
                0xb7 => {
                    let (mut number, mut at) = (0, None);
                    for e in elements(reader, e.body, e.end.unwrap_or(e.body))? {
                        match e.id {
                            0xf7 => number = unsigned(reader, e)?,
                            0xf1 => at = segment.checked_add(unsigned(reader, e)?),
                            _ => {}
                        }
                    }
                    if let Some(at) = at
                        && number == track
                        && out.last().is_none_or(|last| last.at < at && last.time <= time)
                    {
                        out.push(Cluster { time, at, end: None });
                    }
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

impl Matroska {
    fn load(&mut self, piece: Piece, data: &mut Vec<u8>) -> Result<()> {
        data.clear();
        data.extend_from_slice(&self.prefix);
        data.extend_from_slice(self.blocks.reader.get(piece.at, piece.size)?);
        Ok(())
    }

    /// Finds how long the sound is: from the last cluster that the index
    /// lists, or from the first where there is no index or no packet is like
    /// another.
    fn measure(&mut self, sound: u64) -> Result<()> {
        let mut data = Vec::new();
        let Some(first) = self.blocks.next()? else { return invalid("a Matroska file without sound") };
        self.clock.origin = first.time.unwrap_or(0);
        self.load(first, &mut data)?;
        let frames = self.counter.frames(&data) as u64;
        let count = self.clock.unit.is_none() && frames == 0;
        if count {
            // Vorbis: the first packet has no sound of its own, but the delay
            // counts it as if one like it had been before.
            let own = self.counter.frames(&data) as i64;
            self.clock.lead = (self.clock.lead - own).max(0);
        }
        self.clock.unit = self.clock.unit.or(Some(frames).filter(|&n| n > 0 && !count));
        let last = self.clusters.last().copied().filter(|_| !count);
        if last.is_none() {
            self.clusters.clear();
        }
        self.counter.reset();
        if self.clock.unit == Some(frames) && self.clock.frames(u128::from(self.clock.tick) * 2) > frames as i64 {
            self.blocks.go(sound);
            let times = self.times()?;
            self.clock.off = Some(self.clock.average(&times));
        }
        self.blocks.go(last.map_or(sound, |c| c.at));
        // (The place after each packet; what is not heard of the last.)
        let mut end = -self.clock.lead;
        let mut discard = 0;
        let mut tail = None;
        let (mut times, mut index) = (Times::new(), 0);
        while let Some(piece) = self.blocks.next()? {
            if let Some((time, at)) = piece.cluster
                && last.is_none()
            {
                self.clusters.push(Cluster { time, at, end: None });
            }
            discard = piece.discard;
            if count {
                self.load(piece, &mut data)?;
                end += self.counter.frames(&data) as i64;
                if piece.cluster.is_some()
                    && let Some(cluster) = self.clusters.last_mut()
                {
                    cluster.end = Some(end);
                }
            } else if let Some(time) = piece.time {
                times.push_back((index, time));
                if times.len() > MANY {
                    times.pop_front();
                }
                tail = Some((time, index, vec![piece]));
            } else if let Some((.., pieces)) = &mut tail {
                pieces.push(piece);
            }
            index += 1;
        }
        if let Some((time, index, pieces)) = tail {
            let exact = self.clock.exact(&times).map(|first| first + index as i64 * frames as i64);
            end = exact.unwrap_or_else(|| self.clock.place(time));
            for piece in pieces {
                self.load(piece, &mut data)?;
                end += self.counter.frames(&data) as i64;
            }
        }
        self.heard = end - self.clock.frames(discard.into());
        self.counter.reset();
        self.blocks.go(sound);
        Ok(())
    }
}

impl Matroska {
    /// The times of the next few packets.
    fn times(&mut self) -> Result<Times> {
        let mut times = Times::new();
        for index in 0..MANY as u64 {
            let Some(piece) = self.blocks.next()? else { break };
            times.extend(piece.time.map(|time| (index, time)));
        }
        Ok(times)
    }
}

impl Packets for Matroska {
    fn next(&mut self, data: &mut Vec<u8>) -> Result<Option<Packet>> {
        let Some(piece) = self.blocks.next()? else {
            data.clear();
            return Ok(None);
        };
        self.load(piece, data)?;
        let place = match (std::mem::take(&mut self.begin), self.end.take(), piece.time) {
            (false, ..) => Place::Follows,
            (true, Some(end), _) => Place::End(end),
            (true, None, Some(time)) => Place::Start(self.start.take().unwrap_or_else(|| self.clock.place(time))),
            (true, None, None) => {
                self.begin = true;
                Place::Unknown
            }
        };
        let mut packet = Packet::at(place, 0..self.heard);
        packet.discard = self.clock.frames(piece.discard.into()) as usize;
        Ok(Some(packet))
    }

    fn seek(&mut self, frame: i64) -> Result<()> {
        let clock = &self.clock;
        let next = self.clusters.partition_point(|c| c.end.unwrap_or_else(|| clock.place(c.time)) <= frame);
        let Some(first) = self.clusters.first() else { return Ok(()) };
        let cluster = self.clusters[..next].last().unwrap_or(first);
        let at = cluster.at;
        (self.end, self.start, self.begin) = (cluster.end, None, true);
        self.blocks.go(at);
        if self.clock.off.is_some() {
            let times = self.times()?;
            self.start = self.clock.exact(&times);
            self.blocks.go(at);
        }
        Ok(())
    }
}
