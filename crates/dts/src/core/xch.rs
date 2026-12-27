//! The channels that extensions add to the core: one behind (XCH) or any two
//! (XXCH).

use super::{Core, DAMAGED, Part};
use crate::Error;
use crate::bits::{Bits, crc};
use crate::header::CHANNELS;
use crate::number::Number;
use crate::speaker::{self, CS, LFE, LS, LSS, RS, RSS};
use crate::tables::xll::{MIX, MIX_INVERSE};

const CENTRE: u32 = 0x5a5a5a5a;
const CHANNELS_SYNC: u32 = 0x47004a03;

/// First mixing coefficient with an inverse in its table.
pub const MIX_FIRST: usize = 41;

/// How the added channels were mixed into the core's, for who only decodes
/// that. It has to be undone.
#[derive(Clone, Default, Debug)]
pub struct Mix {
    /// One over what the core was scaled by, over 2^16. `None`: they are not
    /// in the core.
    pub inverse: Option<u32>,
    /// Channel added, loudspeaker it was mixed into and how much, over 2^15.
    pub parts: Vec<(usize, usize, i32)>,
}

/// The words of 32 bits of a frame, from the last one back: where, the word
/// and the one after it. The extension is looked for from the end, as its
/// first word can also turn up by chance among the samples.
fn words(data: &[u8]) -> impl Iterator<Item = (usize, u32, u32)> {
    let word = |at: usize| data.get(at..at + 4).map_or(0, |w| u32::from_be_bytes(w.try_into().unwrap()));
    (0..data.len() / 4).rev().map(move |i| (i * 4, word(i * 4), word(i * 4 + 4)))
}

/// Finds an extension that reaches the end of the frame: after its first word
/// comes its size, in `wide` bits.
pub fn find(data: &[u8], size: usize, sync: u32, wide: u32, allow: usize) -> impl Iterator<Item = (usize, u32)> {
    words(&data[..size.min(data.len())]).filter_map(move |(at, word, next)| {
        let len = (next >> (32 - wide)) as usize + 1;
        let left = size - at;
        (word == sync && len >= 96 && (len == left || len == left + allow)).then_some((at, next))
    })
}

/// The XXCH extension within a core frame: its header has a checksum.
pub fn find_channels(data: &[u8], size: usize) -> Option<Bits<'_>> {
    let (at, ..) = words(&data[..size.min(data.len())]).find(|&(at, word, next)| {
        let len = (next >> 26) as usize + 1;
        word == CHANNELS_SYNC && len >= 11 && data.get(at + 4..at + len).is_some_and(|head| crc(head) == 0)
    })?;
    Some(Bits::new(&data[at..]))
}

impl<N: Number> Core<N> {
    /// The XCH extension within a core frame.
    pub fn find_centre<'a>(&self, data: &'a [u8]) -> Option<Bits<'a>> {
        // The arrangement of its channels is always the same. Some encoders
        // write its size one byte longer.
        let (at, _) = find(data, self.head.size, CENTRE, 10, 1).find(|(_, next)| next >> 15 & 0x7f == 8)?;
        let mut bits = Bits::new(data);
        bits.seek(at * 8 + 49);
        Some(bits)
    }

    pub(super) fn read_centre(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let base = CHANNELS[self.head.mode];
        if self.speakers[..base].contains(&CS) {
            return Err(DAMAGED);
        }
        self.speakers[base] = CS;
        self.count = base + 1;
        self.read_coding(bits, Part::Centre, base)?;
        self.read_subframes(bits, Part::Centre, base)?;
        if bits.over() { Err(DAMAGED) } else { Ok(()) }
    }

    pub(super) fn read_channels(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let start = bits.pos();
        if bits.get(32) != CHANNELS_SYNC {
            return Err(DAMAGED);
        }
        let header = start + (bits.get(6) as usize + 1) * 8;
        if !bits.sound(start + 32, header) {
            return Err(DAMAGED);
        }
        let checksum = bits.bit();
        let wide = bits.get(5) + 1;
        if wide <= CS as u32 {
            return Err(DAMAGED);
        }
        if bits.get(2) > 0 {
            return Err(Error::Unsupported("DTS with several sets of added channels"));
        }
        let end = header + (bits.get(14) as usize + 1) * 8;
        let core = bits.get(wide);
        // The surround channels may be said to be at the sides.
        let base = CHANNELS[self.head.mode];
        for speaker in &mut self.speakers[..base] {
            match *speaker {
                LS if core >> LSS & 1 != 0 => *speaker = LSS,
                RS if core >> RSS & 1 != 0 => *speaker = RSS,
                _ => {}
            }
        }
        let bass = if self.head.bass > 0 { 1 << LFE } else { 0 };
        if core != speaker::set(&self.speakers[..base]) | bass || !bits.reach(header) {
            return Err(DAMAGED);
        }
        self.read_channel_set(bits, base, core, wide, checksum)?;
        self.read_subframes(bits, Part::Channels, base)?;
        if bits.reach(end) { Ok(()) } else { Err(DAMAGED) }
    }

    fn read_channel_set(
        &mut self,
        bits: &mut Bits,
        base: usize,
        core: u32,
        wide: u32,
        checksum: bool,
    ) -> Result<(), Error> {
        let start = bits.pos();
        let end = start + (bits.get(7) as usize + 1) * 8;
        if checksum && !bits.sound(start, end) {
            return Err(DAMAGED);
        }
        let added = bits.get(3) as usize + 1;
        if added > 2 {
            return Err(Error::Unsupported("DTS with more than two channels added at once"));
        }
        let set = bits.get(wide - CS as u32) << CS;
        if set.count_ones() as usize != added || set & core != 0 {
            return Err(DAMAGED);
        }
        self.count = base + added;
        let speakers = (0..speaker::COUNT).filter(|s| set >> s & 1 != 0);
        self.speakers[base..].iter_mut().zip(speakers).for_each(|(to, s)| *to = s);
        self.mix.parts.clear();
        self.mix.inverse = None;
        if bits.bit() {
            let embedded = bits.bit();
            let scale = (bits.get(6) as usize * 4).checked_sub(MIX_FIRST + 3).ok_or(DAMAGED)?;
            let inverse = *MIX_INVERSE.get(scale).ok_or(DAMAGED)?;
            self.mix.inverse = embedded.then_some(inverse);
            let mut into = [0; 2];
            into[..added].iter_mut().for_each(|set| *set = bits.get(wide));
            for (i, set) in into.iter().enumerate() {
                if set & !core != 0 {
                    return Err(DAMAGED);
                }
                for speaker in (0..speaker::COUNT).filter(|s| set >> s & 1 != 0) {
                    let gain = read_gain(bits, 7).ok_or(DAMAGED)?;
                    self.mix.parts.push((base + i, speaker, gain));
                }
            }
        }
        self.read_coding(bits, Part::Channels, base)?;
        if bits.reach(end) { Ok(()) } else { Err(DAMAGED) }
    }
}

/// A mixing gain of 7 bits (in steps of four of the table) or 9, over 2^15.
pub fn read_gain(bits: &mut Bits, wide: u32) -> Option<i32> {
    let code = bits.get(wide);
    let index = (code & (1 << (wide - 1)) - 1) as usize;
    let index = if wide == 7 { (index * 4).saturating_sub(3) } else { index };
    let gain = i32::from(*MIX.get(index)?);
    Some(if code >> (wide - 1) != 0 { gain } else { -gain })
}
