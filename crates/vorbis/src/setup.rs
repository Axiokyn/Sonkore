//! The headers.

use crate::bits::{Bits, length};
use crate::book::{Allowance, Book};
use crate::floor0::Floor0;
use crate::floor1::Floor1;
use crate::residue::Residue;
use crate::{Error, Info, invalid};

pub struct Setup {
    pub books: Vec<Book>,
    pub floors: Vec<Floor>,
    pub residues: Vec<Residue>,
    pub mappings: Vec<Mapping>,
    pub modes: Vec<Mode>,
}

pub enum Floor {
    Zero(Floor0),
    One(Floor1),
}

pub struct Mapping {
    /// The two channels that are magnitude and angle in each step.
    pub coupling: Vec<[usize; 2]>,
    /// The part each channel is in.
    pub parts: Vec<usize>,
    /// The channels of each part.
    pub lists: Vec<Vec<usize>>,
    /// The floor and the residue of each part.
    pub uses: Vec<[usize; 2]>,
}

pub struct Mode {
    pub long: bool,
    pub mapping: usize,
}

/// Checks the start that all the headers have.
fn start(packet: &[u8], kind: u8) -> Result<Bits<'_>, Error> {
    match packet.strip_prefix(&[kind]).and_then(|rest| rest.strip_prefix(b"vorbis")) {
        Some(rest) => Ok(Bits::new(rest)),
        None => invalid("not that header of Vorbis"),
    }
}

pub fn identification(packet: &[u8]) -> Result<Info, Error> {
    let mut bits = start(packet, 1)?;
    if bits.need(32)? != 0 {
        return Err(Error::Unsupported("another version of Vorbis"));
    }
    let channels = bits.need(8)? as usize;
    let rate = bits.need(32)?;
    // The highest, the nominal and the lowest bit rates, that often lie.
    for _ in 0..3 {
        bits.need(32)?;
    }
    let blocks = [bits.need(4)?, bits.need(4)?].map(|size| 1 << size);
    if channels == 0 || rate == 0 || blocks[0] < 64 || blocks[1] > 8192 || blocks[0] > blocks[1] || !bits.flag()? {
        return invalid("an identification with impossible numbers");
    }
    Ok(Info { rate, channels, blocks })
}

/// Reads a list that says how many things it has, less one.
fn list<T>(bits: &mut Bits, size: u32, mut read: impl FnMut(&mut Bits) -> Result<T, Error>) -> Result<Vec<T>, Error> {
    (0..=bits.need(size)?).map(|_| read(bits)).collect()
}

pub fn setup(packet: &[u8], info: &Info) -> Result<Setup, Error> {
    let bits = &mut start(packet, 5)?;
    let mut allowance = Allowance::new();
    let mut books = list(bits, 8, |bits| Book::parse(bits, &mut allowance))?;
    // Something that was going to be about time, and was never used.
    if list(bits, 6, |bits| bits.need(16))?.iter().any(|&kind| kind != 0) {
        return invalid("a kind of time that doesn't exist");
    }
    let floors = list(bits, 6, |bits| match bits.need(16)? {
        0 => Ok(Floor::Zero(Floor0::parse(bits, &mut books, &mut allowance, info.blocks)?)),
        1 => Ok(Floor::One(Floor1::parse(bits, &books)?)),
        _ => invalid("a kind of envelope that doesn't exist"),
    })?;
    let residues = list(bits, 6, |bits| Residue::parse(bits, &mut books, &mut allowance))?;
    let mappings = list(bits, 6, |bits| mapping(bits, info.channels, floors.len(), residues.len()))?;
    let modes = list(bits, 6, |bits| {
        let long = bits.flag()?;
        let zeros = bits.need(32)?;
        let mapping = bits.need(8)? as usize;
        if zeros != 0 || mapping >= mappings.len() {
            return invalid("a mode with impossible numbers");
        }
        Ok(Mode { long, mapping })
    })?;
    if !bits.flag()? {
        return invalid("a setup without its end");
    }
    Ok(Setup { books, floors, residues, mappings, modes })
}

fn mapping(bits: &mut Bits, channels: usize, floors: usize, residues: usize) -> Result<Mapping, Error> {
    if bits.need(16)? != 0 {
        return invalid("a kind of mapping that doesn't exist");
    }
    let count = if bits.flag()? { bits.need(4)? as usize + 1 } else { 1 };
    let mut coupling = Vec::new();
    if bits.flag()? {
        let size = length(channels - 1);
        coupling = list(bits, 8, |bits| {
            let pair = [bits.need(size)? as usize, bits.need(size)? as usize];
            if pair[0] == pair[1] || pair.iter().any(|&channel| channel >= channels) {
                return invalid("a coupling of impossible channels");
            }
            Ok(pair)
        })?;
    }
    if bits.need(2)? != 0 {
        return invalid("a mapping with impossible numbers");
    }
    let mut parts = vec![0; channels];
    if count > 1 {
        for part in &mut parts {
            *part = bits.need(4)? as usize;
        }
    }
    let mut uses = Vec::new();
    for _ in 0..count {
        // About time, again.
        bits.need(8)?;
        uses.push([bits.need(8)? as usize, bits.need(8)? as usize]);
    }
    if parts.iter().any(|&part| part >= count) || uses.iter().any(|&[a, b]| a >= floors || b >= residues) {
        return invalid("a mapping to something that isn't there");
    }
    let lists = (0..count).map(|part| (0..channels).filter(|&channel| parts[channel] == part).collect()).collect();
    Ok(Mapping { coupling, parts, lists, uses })
}
