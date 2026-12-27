//! MP4 and QuickTime: M4A, M4B, and the sound of a film. The whole files and
//! the ones in fragments.

use std::ops::Range;

use sonkore_lossless::{Error, Result};

use crate::codec::{self, Made};
use crate::pcm::{self, Pcm};
use crate::reader::{Bytes, Reader};
use crate::table::{self, Chunk, Index, Run, Sizes, Table, few, frames};
use crate::track::Found;
use crate::{Info, invalid, unsupported};

struct Atom {
    kind: [u8; 4],
    /// Its contents.
    body: Range<u64>,
}

/// The atoms one after another in a stretch of the file.
struct Atoms<'a> {
    reader: &'a mut Reader,
    at: u64,
    end: u64,
}

impl Atoms<'_> {
    fn next(&mut self) -> Result<Option<Atom>> {
        if self.at + 8 > self.end {
            return Ok(None);
        }
        let head = self.reader.get(self.at, 16)?;
        let (Some(size), Some(kind)) = (head.be32(0), head.number(4)) else { return Ok(None) };
        let (head, size) = match size {
            0 => (8, self.end - self.at),
            1 => (16, head.be64(8).unwrap_or(0)),
            n => (8, u64::from(n)),
        };
        if size < head {
            return Ok(None);
        }
        let start = self.at;
        self.at = start.saturating_add(size).min(self.end);
        Ok(Some(Atom { kind, body: (start + head).min(self.end)..self.at }))
    }
}

fn atoms(reader: &mut Reader, body: Range<u64>) -> Atoms<'_> {
    Atoms { reader, at: body.start, end: body.end }
}

/// The first atom at the end of a path of them.
fn find(reader: &mut Reader, body: &Range<u64>, path: &[&[u8; 4]]) -> Result<Option<Range<u64>>> {
    let mut body = body.clone();
    for wanted in path {
        let mut inside = atoms(reader, body);
        body = loop {
            match inside.next()? {
                Some(atom) if atom.kind == **wanted => break atom.body,
                Some(_) => {}
                None => return Ok(None),
            }
        };
    }
    Ok(Some(body))
}

fn bytes(reader: &mut Reader, body: &Range<u64>) -> Result<Vec<u8>> {
    let size = usize::try_from(body.end - body.start).unwrap_or(usize::MAX);
    Ok(reader.get(body.start, size)?.to_vec())
}

fn table_of(reader: &mut Reader, body: &Range<u64>, kind: &[u8; 4]) -> Result<Vec<u8>> {
    match find(reader, body, &[kind])? {
        Some(body) => bytes(reader, &body),
        None => Ok(Vec::new()),
    }
}

/// The time scale and the length of an mvhd or mdhd atom.
fn scale(head: &[u8]) -> (u32, u64) {
    if head.first() == Some(&1) {
        (head.be32(20).unwrap_or(0), head.be64(24).unwrap_or(0))
    } else {
        (head.be32(12).unwrap_or(0), head.be32(16).unwrap_or(0).into())
    }
}

/// A sound track, as its atoms describe it.
struct Sound {
    id: u32,
    scale: u32,
    /// What its edit list plays: the first tick (of the track) and how many
    /// (of the film; 0 for all).
    edit: Option<(u64, u64)>,
    index: Index,
    entry: Entry,
}

/// The first description of 'stsd'.
struct Entry {
    kind: [u8; 4],
    channels: u32,
    bits: u32,
    rate: f64,
    /// QuickTime's flags, for its second version of 'lpcm'.
    flags: Option<u32>,
    /// The atoms after it.
    rest: Vec<u8>,
}

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let file = start..reader.length();
    let (mut film, mut fragments) = (None, Vec::new());
    let mut all = atoms(&mut reader, file);
    while let Some(atom) = all.next()? {
        match &atom.kind {
            b"moov" => film = film.or(Some(atom.body)),
            b"moof" => fragments.push(atom.body),
            _ => {}
        }
    }
    let Some(film) = film else { return invalid("an MP4 file without its index") };
    let film_scale = match find(&mut reader, &film, &[b"mvhd"])? {
        Some(body) => scale(&bytes(&mut reader, &body)?).0.max(1),
        None => 1,
    };
    let mut tracks = Vec::new();
    let mut inside = atoms(&mut reader, film.clone());
    while let Some(atom) = inside.next()? {
        if &atom.kind == b"trak" {
            tracks.push(atom.body);
        }
    }
    let mut why = Error::Invalid("an MP4 file without sound".into());
    for body in tracks {
        let Some(mut sound) = track(&mut reader, &body)? else { continue };
        if sound.index.count == 0 {
            fragmented(&mut reader, &film, &fragments, &mut sound)?;
        }
        if sound.index.count == 0 {
            continue;
        }
        match describe(&mut reader, &sound) {
            Ok(made) => return finish(reader, &film, film_scale, sound, made),
            Err(e) => why = e,
        }
    }
    Err(why)
}

fn finish(mut reader: Reader, film: &Range<u64>, film_scale: u32, sound: Sound, mut made: Made) -> Result<Found> {
    let (scale, rate) = (sound.scale, made.info.rate);
    let total = match made.unit {
        // (Or only shows it.)
        Some(unit) if matches!(made.info.codec, "TrueHD" | "MLP") => {
            let last = table::one(&mut reader, &sound.index, sound.index.count - 1)?;
            sound.index.count * unit - unit.saturating_sub(made.codec.frames(&last) as u64)
        }
        // (The last packet may say that it is shorter.)
        Some(unit) => (sound.index.count * unit).min(frames(sound.index.ticks(), rate, scale)),
        None => frames(sound.index.ticks(), rate, scale),
    };
    let mut lead = made.lead.min(total);
    let mut length = total - lead;
    if let Some((skip, played)) = sound.edit {
        lead = frames(skip, rate, scale).min(total);
        length = total - lead;
        // The edit's length is often in milliseconds: when the track's own
        // agrees within that, it is the exact one.
        let said = frames(played, rate, film_scale);
        if played > 0 && said + u64::from(rate.div_ceil(film_scale)) + 1 < length {
            length = said;
        }
    }
    if lead == 0
        && length == total
        && let Some((skip, played)) = itunes(&mut reader, film)?
    {
        lead = frames(skip, rate, scale).min(total);
        length = frames(played, rate, scale).min(total - lead);
    }
    let mut info = made.info;
    info.frames = Some(length);
    let alike = matches!(sound.index.sizes, Sizes::All(_)) && info.codec == "PCM";
    let mut table = Table::new(reader, sound.index, rate, made.unit, lead, length);
    if alike {
        table.together = 4096;
    }
    Ok(Found { info, codec: made.codec, packets: Box::new(table) })
}

/// What iTunes writes beside the titles: the encoder's delay and the length
/// of the original.
fn itunes(reader: &mut Reader, film: &Range<u64>) -> Result<Option<(u64, u64)>> {
    let Some(meta) = find(reader, film, &[b"udta", b"meta"])? else { return Ok(None) };
    let Some(list) = find(reader, &(meta.start + 4..meta.end), &[b"ilst"])? else { return Ok(None) };
    let mut own = Vec::new();
    let mut inside = atoms(reader, list);
    while let Some(atom) = inside.next()? {
        if &atom.kind == b"----" {
            own.push(atom.body);
        }
    }
    for body in own {
        if table_of(reader, &body, b"name")?.get(4..) != Some(b"iTunSMPB") {
            continue;
        }
        let data = table_of(reader, &body, b"data")?;
        let text = String::from_utf8_lossy(data.get(8..).unwrap_or_default()).into_owned();
        let mut numbers = text.split_whitespace().skip(1).map(|n| u64::from_str_radix(n, 16).ok());
        if let (Some(Some(delay)), Some(Some(_)), Some(Some(length))) = (numbers.next(), numbers.next(), numbers.next())
        {
            return Ok(Some((delay, length)).filter(|_| length > 0));
        }
    }
    Ok(None)
}

/// A track's tables, if it is sound.
fn track(reader: &mut Reader, body: &Range<u64>) -> Result<Option<Sound>> {
    let Some(media) = find(reader, body, &[b"mdia"])? else { return Ok(None) };
    if table_of(reader, &media, b"hdlr")?.get(8..12) != Some(b"soun") {
        return Ok(None);
    }
    let head = table_of(reader, body, b"tkhd")?;
    let id = head.as_slice().be32(if head.first() == Some(&1) { 20 } else { 12 }).unwrap_or(0);
    let (scale, _) = scale(&table_of(reader, &media, b"mdhd")?);
    let edit = match find(reader, body, &[b"edts", b"elst"])? {
        Some(list) => edit(&bytes(reader, &list)?),
        None => None,
    };
    let Some(tables) = find(reader, &media, &[b"minf", b"stbl"])? else { return Ok(None) };
    let Some(entry) = entry(&table_of(reader, &tables, b"stsd")?) else { return Ok(None) };

    let sizes = table_of(reader, &tables, b"stsz")?;
    let sizes = sizes.as_slice();
    let mut count = u64::from(sizes.be32(8).unwrap_or(0));
    let sizes = match sizes.be32(4) {
        Some(size) if size > 0 => Sizes::All(size),
        _ => {
            let each: Vec<u32> = words(sizes, 12).take(count as usize).collect();
            count = each.len() as u64;
            Sizes::Each(each)
        }
    };
    let mut places: Vec<u64> = words(&table_of(reader, &tables, b"stco")?, 8).map(u64::from).collect();
    if places.is_empty() {
        let long = table_of(reader, &tables, b"co64")?;
        places = long.get(8..).unwrap_or_default().as_chunks().0.iter().map(|&b| u64::from_be_bytes(b)).collect();
    }
    let chunks = chunks(&places, &table_of(reader, &tables, b"stsc")?, count);
    let mut runs: Vec<Run> = Vec::new();
    let (mut first, mut start) = (0, 0u64);
    for pair in words(&table_of(reader, &tables, b"stts")?, 8).collect::<Vec<_>>().chunks_exact(2) {
        runs.push(Run { first, start, each: pair[1] });
        first += u64::from(pair[0]);
        start = start.saturating_add(u64::from(pair[0]) * u64::from(pair[1]));
    }
    // (What no time or place is said of is not played.)
    let count = if chunks.is_empty() { 0 } else { count.min(first) };
    let index = Index { count, sizes, chunks, runs, scale: scale.max(1) };
    Ok(Some(Sound { id, scale: scale.max(1), edit, index, entry }))
}

/// The big-endian words of a table, from `at` on.
fn words(table: &[u8], at: usize) -> impl Iterator<Item = u32> + '_ {
    table.get(at..).unwrap_or_default().as_chunks().0.iter().map(|&b| u32::from_be_bytes(b))
}

fn chunks(places: &[u64], groups: &[u8], count: u64) -> Vec<Chunk> {
    let groups: Vec<u32> = words(groups, 8).collect();
    let groups: Vec<_> = groups.chunks_exact(3).map(|g| (g[0], g[1])).collect();
    let mut out = Vec::with_capacity(places.len());
    let (mut group, mut first) = (0, 0);
    for (i, &offset) in places.iter().enumerate() {
        while groups.get(group + 1).is_some_and(|&(from, _)| from as usize <= i + 1) {
            group += 1;
        }
        let Some(&(_, together)) = groups.get(group) else { break };
        if first >= count {
            break;
        }
        if together > 0 {
            out.push(Chunk { first, offset });
            first += u64::from(together);
        }
    }
    out
}

/// The first stretch that an edit list plays.
fn edit(list: &[u8]) -> Option<(u64, u64)> {
    let long = list.first()? == &1;
    let size = if long { 20 } else { 12 };
    for entry in list.get(8..)?.chunks_exact(size).take(list.be32(4)? as usize) {
        let (length, start) = if long {
            (entry.be64(0)?, entry.be64(8)? as i64)
        } else {
            (entry.be32(0)?.into(), i64::from(entry.be32(4)? as i32))
        };
        // (Below 0: nothing for a while.)
        if start >= 0 {
            return Some((start as u64, length));
        }
    }
    None
}

fn entry(table: &[u8]) -> Option<Entry> {
    let size = table.be32(8)? as usize;
    let e = table.get(8..table.len().min(8 + size))?;
    let kind = e.number(4)?;
    let version = e.be16(16)?;
    let mut entry = Entry {
        kind,
        channels: e.be16(24)?.into(),
        bits: e.be16(26)?.into(),
        rate: f64::from(e.be32(32)?) / 65536.0,
        flags: None,
        rest: Vec::new(),
    };
    // (Version 1 means nothing more in an MP4 whose table is of version 1.)
    let rest = match version {
        1 if table.first() == Some(&0) => 52,
        2 => {
            entry.rate = f64::from_bits(e.be64(40)?);
            entry.channels = e.be32(48)?;
            entry.bits = e.be32(56)?;
            entry.flags = Some(e.be32(60)?);
            72
        }
        _ => 36,
    };
    entry.rest = e.get(rest..).unwrap_or_default().to_vec();
    Some(entry)
}

/// An atom among the ones after a description, or inside 'wave'.
fn part<'a>(mut rest: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    while let (Some(size), Some(found)) = (rest.be32(0), rest.number::<4>(4)) {
        let size = (size as usize).clamp(8, rest.len());
        let body = &rest[8..size];
        if &found == kind {
            return Some(body);
        }
        if &found == b"wave"
            && let Some(body) = part(body, kind)
        {
            return Some(body);
        }
        rest = &rest[size..];
    }
    None
}

/// The decoder for a track.
fn describe(reader: &mut Reader, sound: &Sound) -> Result<Made> {
    let entry = &sound.entry;
    let rest = entry.rest.as_slice();
    let float = |big| pcm::Kind::float(if &entry.kind == b"fl64" { 8 } else { 4 }, big);
    // QuickTime says in 'enda' that the low byte goes first.
    let big = part(rest, b"enda").and_then(|b| b.be16(0)) != Some(1);
    let bytes = entry.bits.div_ceil(8) as usize;
    let kind = match &entry.kind {
        b"alac" => match part(rest, b"alac").and_then(|b| b.get(4..)) {
            Some(cookie) => return codec::alac(cookie),
            None => return invalid("ALAC with no description"),
        },
        b"fLaC" => match part(rest, b"dfLa").and_then(|b| b.get(8..)) {
            Some(description) => return codec::flac(description),
            None => return invalid("FLAC with no description"),
        },
        b"mp4a" => return elementary(reader, sound),
        b".mp3" | b"ms\0U" => return mpeg(reader, sound),
        b"Opus" => match part(rest, b"dOps") {
            Some(description) => return codec::opus(&opus_head(description)),
            None => return invalid("Opus with no description"),
        },
        b"sowt" => pcm::Kind::integer(bytes, false),
        b"twos" => pcm::Kind::integer(bytes, true),
        b"raw " if bytes == 1 => Some(pcm::Kind::U8),
        b"raw " | b"NONE" => pcm::Kind::integer(bytes, true),
        b"in24" => pcm::Kind::integer(3, big),
        b"in32" => pcm::Kind::integer(4, big),
        b"fl32" | b"fl64" => float(big),
        b"alaw" => Some(pcm::Kind::ALaw),
        b"ulaw" => Some(pcm::Kind::MuLaw),
        b"lpcm" => {
            let flags = entry.flags.unwrap_or(0);
            let big = flags & 2 != 0;
            if flags & 1 != 0 { pcm::Kind::float(bytes, big) } else { pcm::Kind::integer(bytes, big) }
        }
        b"ipcm" | b"fpcm" => match part(rest, b"pcmC").and_then(|b| b.number::<2>(4)) {
            Some([order, bits]) => {
                let (bytes, big) = (usize::from(bits).div_ceil(8), order & 1 == 0);
                if &entry.kind == b"fpcm" { pcm::Kind::float(bytes, big) } else { pcm::Kind::integer(bytes, big) }
            }
            None => return invalid("PCM with no description"),
        },
        b"ac-3" | b"ec-3" | b"sac3" => return codec::ac3(&few(reader, &sound.index, codec::FIRST as u64)?),
        [b'd', b't', b's', _] => return codec::dts(&few(reader, &sound.index, codec::FIRST as u64)?),
        b"mlpa" => return codec::mlp(&few(reader, &sound.index, codec::SYNC as u64)?),
        b"drms" | b"enca" => return unsupported("a file protected against copying"),
        other => return unsupported(format!("MP4 with {}", other.escape_ascii())),
    };
    let Some(kind) = kind else { return unsupported(format!("MP4 with {} bits", entry.bits)) };
    let (rate, channels) = crate::check(entry.rate, entry.channels)?;
    let (name, bits) = match kind {
        pcm::Kind::ALaw => ("A-law", 0),
        pcm::Kind::MuLaw => ("µ-law", 0),
        _ => ("PCM", kind.bytes() as u32 * 8),
    };
    let float = kind.is_float() || bits == 0;
    let info = Info { codec: name, rate, channels, bits, float, lossless: bits > 0, frames: None };
    Ok(Made { codec: Box::new(Pcm { kind, channels, speakers: 0 }), info, unit: None, lead: 0 })
}

/// 'mp4a': AAC as a rule, or MPEG audio. Its description says which.
fn elementary(reader: &mut Reader, sound: &Sound) -> Result<Made> {
    let entry = &sound.entry;
    let Some(description) = part(&entry.rest, b"esds").and_then(|b| b.get(4..)) else {
        return invalid("AAC with no description");
    };
    let (kind, config) = decoder_config(description).unwrap_or((0x40, &[]));
    match kind {
        0x40 | 0x66..=0x68 => {
            let first = few(reader, &sound.index, codec::FIRST as u64)?;
            let first: Vec<&[u8]> = first.iter().map(|packet| packet.as_slice()).collect();
            codec::aac(config, &first)
        }
        0x69 | 0x6b => mpeg(reader, sound),
        0xa5 | 0xa6 => codec::ac3(&few(reader, &sound.index, codec::FIRST as u64)?),
        0xa9..=0xac => codec::dts(&few(reader, &sound.index, codec::FIRST as u64)?),
        other => unsupported(format!("MP4 with codec {other:#x}")),
    }
}

/// What an 'esds' atom says: the kind of codec, and its configuration.
pub fn decoder_config(mut rest: &[u8]) -> Option<(u8, &[u8])> {
    let mut kind = 0;
    loop {
        let (&tag, after) = rest.split_first()?;
        let mut size = 0;
        rest = after;
        loop {
            let (&byte, after) = rest.split_first()?;
            rest = after;
            size = size << 7 | usize::from(byte & 127);
            if byte & 128 == 0 {
                break;
            }
        }
        match tag {
            // Its number and its flags, which say what else there is.
            3 => {
                let flags = *rest.get(2)?;
                let mut skip = 3 + if flags & 0x80 != 0 { 2 } else { 0 };
                skip += if flags & 0x40 != 0 { 1 + usize::from(*rest.get(skip)?) } else { 0 };
                skip += if flags & 0x20 != 0 { 2 } else { 0 };
                rest = rest.get(skip..)?;
            }
            4 => {
                kind = *rest.first()?;
                rest = rest.get(13..)?;
                if rest.first() != Some(&5) {
                    return Some((kind, &[]));
                }
            }
            5 => return Some((kind, &rest[..size.min(rest.len())])),
            _ => rest = rest.get(size..)?,
        }
    }
}

/// MPEG audio: its first packet says which.
fn mpeg(reader: &mut Reader, sound: &Sound) -> Result<Made> {
    let first = few(reader, &sound.index, 1)?;
    let Some(header) = first.first().and_then(|packet| sonkore_mp3::Header::parse(packet)) else {
        return invalid("MPEG audio with a damaged start");
    };
    codec::mpeg(header.layer, header.rate, header.channels)
}

/// The header of an Ogg file, from what an MP4 has: the same, with the high
/// byte first.
fn opus_head(description: &[u8]) -> Vec<u8> {
    let mut head = b"OpusHead\x01".to_vec();
    let turned = |range: Range<usize>| description.get(range).unwrap_or_default().iter().rev();
    head.extend(description.get(1));
    head.extend(turned(2..4));
    head.extend(turned(4..8));
    head.extend(turned(8..10));
    head.extend(description.get(10..).unwrap_or_default());
    head
}

/// The packets that a file in fragments lists in each of them.
fn fragmented(reader: &mut Reader, film: &Range<u64>, fragments: &[Range<u64>], sound: &mut Sound) -> Result<()> {
    let mut usual = [0; 2];
    if let Some(extends) = find(reader, film, &[b"mvex"])? {
        let mut inside = atoms(reader, extends);
        while let Some(atom) = inside.next()? {
            if &atom.kind == b"trex" {
                let t = inside.reader.get(atom.body.start, 24)?;
                if t.be32(4) == Some(sound.id) {
                    usual = [t.be32(12).unwrap_or(0), t.be32(16).unwrap_or(0)];
                }
            }
        }
    }
    let mut sizes = Vec::new();
    let mut index = Index { count: 0, sizes: Sizes::All(0), chunks: Vec::new(), runs: Vec::new(), scale: sound.scale };
    let mut start = 0u64;
    for fragment in fragments {
        // (Offsets count from the fragment's own atom, 8 bytes before.)
        let base = fragment.start - 8;
        let mut parts = Vec::new();
        let mut inside = atoms(reader, fragment.clone());
        while let Some(atom) = inside.next()? {
            if &atom.kind == b"traf" {
                parts.push(atom.body);
            }
        }
        for part in parts {
            let head = table_of(reader, &part, b"tfhd")?;
            let head = head.as_slice();
            if head.be32(4) != Some(sound.id) {
                continue;
            }
            let flags = head.be32(0).unwrap_or(0);
            let mut at = 8;
            let mut field = |flag: u32, size: usize| {
                let here = (flags & flag != 0).then_some(at);
                at += here.map_or(0, |_| size);
                here
            };
            let origin = field(1, 8).and_then(|at| head.be64(at)).unwrap_or(base);
            field(2, 4);
            let each = field(8, 4).and_then(|at| head.be32(at)).unwrap_or(usual[0]);
            let size = field(16, 4).and_then(|at| head.be32(at)).unwrap_or(usual[1]);
            let mut runs = Vec::new();
            let mut inside = atoms(reader, part.clone());
            while let Some(atom) = inside.next()? {
                if &atom.kind == b"trun" {
                    runs.push(atom.body);
                }
            }
            let mut offset = origin;
            for run in runs {
                let run = bytes(reader, &run)?;
                let run = run.as_slice();
                let (flags, count) = (run.be32(0).unwrap_or(0), run.be32(4).unwrap_or(0));
                let mut at = 8;
                if flags & 1 != 0 {
                    offset = origin.saturating_add_signed(run.be32(at).unwrap_or(0) as i32 as i64);
                    at += 4;
                }
                at += if flags & 4 != 0 { 4 } else { 0 };
                index.chunks.push(Chunk { first: index.count, offset });
                for _ in 0..count {
                    let mut own = |flag: u32, usual: u32| {
                        let here = (flags & flag != 0).then_some(at);
                        at += here.map_or(0, |_| 4);
                        here.map_or(Some(usual), |at| run.be32(at))
                    };
                    let (Some(each), Some(size), Some(_), Some(_)) =
                        (own(0x100, each), own(0x200, size), own(0x400, 0), own(0x800, 0))
                    else {
                        break;
                    };
                    if size == 0 || offset >= reader.length() {
                        break;
                    }
                    if index.runs.last().is_none_or(|r| r.each != each) {
                        index.runs.push(Run { first: index.count, start, each });
                    }
                    sizes.push(size);
                    index.count += 1;
                    start = start.saturating_add(each.into());
                    offset += u64::from(size);
                }
            }
        }
    }
    index.sizes = Sizes::Each(sizes);
    sound.index = index;
    Ok(())
}
