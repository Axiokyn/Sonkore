//! Core Audio Format.

use sonkore_lossless::{Error, Result};

use crate::adpcm;
use crate::codec;
use crate::fixed::{self, Kind, Sound};
use crate::mp4::decoder_config;
use crate::pcm;
use crate::reader::{Bytes, Reader};
use crate::table::{Chunk, Index, Run, Sizes, Table, few};
use crate::track::Found;
use crate::{check, invalid, unsupported};

pub fn open(mut reader: Reader, start: u64) -> Result<Found> {
    let mut at = start + 8;
    let (mut description, mut cookie, mut packets) = (None, Vec::new(), None);
    let mut data: Option<(u64, u64)> = None;
    while let (Some(id), Some(size)) = {
        let head = reader.get(at, 12)?;
        (head.number::<4>(0), head.be64(4))
    } {
        let body = at + 12;
        // (All ones: to the end of the file, only for the sound.)
        let end = body.saturating_add(size).min(reader.length());
        let all = (end - body) as usize;
        match &id {
            b"desc" => description = Some(reader.exact(body, 32)?.to_vec()),
            b"kuki" => cookie = reader.get(body, all.min(1 << 20))?.to_vec(),
            b"pakt" => packets = Some(reader.get(body, all)?.to_vec()),
            // (An edit count comes before it.)
            b"data" => data = Some((body + 4, end.max(body + 4))),
            _ => {}
        }
        at = end.max(body);
    }
    let (Some(description), Some((start, end))) = (description, data) else {
        return invalid("a CAF file without sound");
    };
    let d = description.as_slice();
    let long = |at: usize| d.be32(at).unwrap_or(0);
    let (rate, channels) = check(d.be64(0).map_or(0.0, f64::from_bits), long(24))?;
    let (flags, size, frames, bits) = (long(12), long(16) as usize, long(20), long(28));
    let packets = packets.as_deref();
    let said = packets.and_then(|p| Some((p.be64(0)?, p.be64(8)?, p.be32(16)?, p.be32(20)?)));
    let id = d.number::<4>(8).unwrap_or_default();
    let kind = match &id {
        b"lpcm" => {
            let (float, big) = (flags & 1 != 0, flags & 2 == 0);
            let bytes = if size.is_multiple_of(channels) { size / channels } else { 0 };
            let kind = if float { pcm::Kind::float(bytes, big) } else { pcm::Kind::integer(bytes, big) };
            let Some(kind) = kind else { return unsupported(format!("CAF with {bits} bits in {size} bytes")) };
            Some(Kind::Pcm(kind))
        }
        b"alaw" => Some(Kind::Pcm(pcm::Kind::ALaw)),
        b"ulaw" => Some(Kind::Pcm(pcm::Kind::MuLaw)),
        b"ima4" => Some(Kind::Adpcm(adpcm::Kind::QuickTime, 34 * channels, Vec::new())),
        _ => None,
    };
    if let Some(kind) = kind {
        let frames = said.map(|(_, valid, ..)| valid);
        return fixed::open(reader, Sound { kind, rate, channels, speakers: 0, bits, start, end, frames });
    }
    let (Some(table), Some((count, valid, lead, rest))) = (packets, said) else {
        return invalid("a CAF file without its packet table");
    };
    let Some(mut index) = index(table.get(24..).unwrap_or_default(), count, size as u32, frames) else {
        return Err(Error::Invalid("a CAF file with a damaged packet table".into()));
    };
    index.chunks.push(Chunk { first: 0, offset: start });
    index.scale = rate;
    let made = match &id {
        b"alac" => codec::alac(&cookie)?,
        b"flac" if cookie.len() >= 34 => codec::flac(&cookie[cookie.len() - 34..])?,
        // (As FFmpeg writes them.)
        b"flac" => {
            let first = few(&mut reader, &index, 1)?;
            let largest = index.runs.iter().map(|run| run.each).max().unwrap_or(0);
            codec::bare_flac(first.first().map_or(&[], |packet| packet.as_slice()), rate, frames, largest)?
        }
        b"aac " | b"aach" | b"aacp" => {
            let first = few(&mut reader, &index, codec::FIRST as u64)?;
            let first: Vec<&[u8]> = first.iter().map(|packet| packet.as_slice()).collect();
            codec::aac(aac_config(&cookie), &first)?
        }
        [b'.', b'm', b'p', layer @ b'1'..=b'3'] => codec::mpeg(layer - b'0', rate, channels)?,
        b"opus" if channels <= 2 => {
            let mut head = b"OpusHead\x01".to_vec();
            head.extend([channels as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            codec::opus(&head)?
        }
        other => return unsupported(format!("CAF with {}", other.escape_ascii())),
    };
    let total = made.unit.map_or(index.ticks(), |unit| index.count * unit);
    let whole = total.saturating_sub(u64::from(lead)).saturating_sub(u64::from(rest));
    let length = if valid > 0 && valid < total { valid } else { whole };
    let mut info = made.info;
    info.frames = Some(length);
    let table = Table::new(reader, index, info.rate, made.unit, lead.into(), length);
    Ok(Found { info, codec: made.codec, packets: Box::new(table) })
}

/// Apple keeps the whole 'esds' of an MP4; others, only the configuration.
fn aac_config(cookie: &[u8]) -> &[u8] {
    match cookie.first() {
        Some(3) => decoder_config(cookie).map_or(&[], |(_, config)| config),
        _ => cookie,
    }
}

/// The packets that a 'pakt' chunk lists: their sizes and their frames, each
/// where the description leaves it open (0).
fn index(mut table: &[u8], count: u64, size: u32, frames: u32) -> Option<Index> {
    let mut number = || -> Option<u32> {
        let mut n = 0u32;
        loop {
            let (&byte, rest) = table.split_first()?;
            table = rest;
            n = n.checked_mul(128)? | u32::from(byte & 127);
            if byte & 128 == 0 {
                return Some(n);
            }
        }
    };
    let mut sizes = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    if frames > 0 {
        runs.push(Run { first: 0, start: 0, each: frames });
    }
    let mut start = 0;
    let mut listed = 0;
    if size == 0 || frames == 0 {
        while listed < count {
            // (Cut short: those that are there.)
            if size == 0 {
                let Some(n) = number() else { break };
                sizes.push(n);
            }
            if frames == 0 {
                let Some(each) = number() else { break };
                if runs.last().is_none_or(|r| r.each != each) {
                    runs.push(Run { first: listed, start, each });
                }
                start += u64::from(each);
            }
            listed += 1;
        }
    } else {
        listed = count;
    }
    (listed > 0).then_some(Index {
        count: listed,
        sizes: if size == 0 { Sizes::Each(sizes) } else { Sizes::All(size) },
        chunks: Vec::new(),
        runs,
        scale: 1,
    })
}
