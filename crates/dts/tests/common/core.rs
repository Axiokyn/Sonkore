//! Writing core frames and what extends them: all that the format has, with
//! numbers drawn at random at a reasonable level.

use super::write::{Asset, Bits, Part, any, substream};
use super::{Dice, books};

/// Levels of the quantisers that pack four samples in a number, and the bits
/// of it.
const PACKED: [(u32, u32); 7] = [(3, 7), (5, 10), (7, 12), (9, 13), (13, 15), (17, 17), (25, 19)];
/// Bits of the choice of codebook.
const CHOICE: [u32; 10] = [1, 2, 2, 2, 2, 3, 3, 3, 3, 3];
const CHANNELS: [usize; 10] = [1, 2, 2, 2, 2, 3, 3, 4, 4, 5];

/// What comes with the core.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum More {
    Nothing,
    /// A centre channel behind, in the core's frame.
    Xch,
    /// So many channels more, in the core's frame or in the substream.
    Xxch(usize),
    XxchApart(usize),
}

/// A stream.
#[derive(Clone, Copy, Debug)]
pub struct Core {
    /// Code of the rate: 13 is 48 kHz, 8 is 44.1.
    pub rate: u32,
    pub mode: usize,
    /// Samples of each subband.
    pub blocks: usize,
    /// None, 128 times fewer samples or 64.
    pub bass: u32,
    pub perfect: bool,
    /// Quantised finely, as at open bit rates.
    pub open: bool,
    /// With checksums, a sync word after each group of samples, dynamic range
    /// and time.
    pub extras: bool,
    /// Channels that share subbands, and those that are differences.
    pub joint: bool,
    pub difference: bool,
    pub more: More,
    /// The subbands over 24 kHz, in the core's frame.
    pub x96: bool,
    /// The same, and a finer residual, in the substream.
    pub x96_apart: bool,
    pub xbr: bool,
}

impl Core {
    pub const PLAIN: Core = Core {
        rate: 13,
        mode: 2,
        blocks: 16,
        bass: 0,
        perfect: false,
        open: false,
        extras: false,
        joint: false,
        difference: false,
        more: More::Nothing,
        x96: false,
        x96_apart: false,
        xbr: false,
    };

    /// The loudspeakers of the core, as a mask.
    fn mask(&self) -> u32 {
        const CORE: [u32; 10] = [1, 6, 6, 6, 6, 7, 0x46, 0x47, 0x1e, 0x1f];
        CORE[self.mode] | u32::from(self.bass > 0) << 5
    }

    /// Packets, one after the other.
    pub fn stream(&self, dice: &mut Dice, frames: usize) -> Vec<u8> {
        let mut data = Vec::new();
        for i in 0..frames {
            let (core, parts) = self.frame(dice, i > 0 && !i.is_multiple_of(7));
            data.extend(core);
            data.resize(data.len().next_multiple_of(4), 0);
            if !parts.is_empty() {
                let parts: Vec<(Part, &[u8])> = parts.iter().map(|(p, d)| (*p, &d[..])).collect();
                data.extend(substream(&self.asset(), i % 4 == 0, &parts));
            }
        }
        data
    }

    fn asset(&self) -> Asset {
        let rate = [(13, 12), (8, 6), (3, 2)].iter().find(|r| r.0 == self.rate).map_or(12, |r| r.1);
        let channels = CHANNELS[self.mode] as u32 + self.bass.min(1);
        Asset { rate, resolution: 24, channels, mask: 0, duration: self.blocks as u32 / 16, sync: None }
    }

    /// A core frame and the components of its substream. `history`: the
    /// prediction goes on from the frame before.
    pub fn frame(&self, dice: &mut Dice, history: bool) -> (Vec<u8>, Vec<(Part, Vec<u8>)>) {
        let mut groups = Vec::new();
        while groups.iter().sum::<usize>() * 8 < self.blocks {
            let left = self.blocks / 8 - groups.iter().sum::<usize>();
            // No more than 16 subframes.
            groups.push(if self.blocks > 64 { left.min(4) } else { 1 + dice.below(left.min(4)) });
        }
        let mut writer = Writer { of: self, dice, groups, channels: Vec::new() };
        let core = writer.core(history);
        let mut parts = Vec::new();
        if self.xbr {
            parts.push((Part::Xbr, writer.xbr()));
        }
        if let More::XxchApart(count) = self.more {
            // The residual is of the core's channels alone.
            parts.push((Part::Xxch, writer.xxch(count)));
        }
        if self.x96_apart {
            parts.push((Part::X96, writer.x96_apart()));
        }
        (core, parts)
    }
}

/// How a channel is coded.
#[derive(Clone, Default)]
struct Channel {
    bands: usize,
    shapes: usize,
    joint: usize,
    transient_book: usize,
    scale_book: u32,
    alloc_book: u32,
    books: [usize; 10],
    /// By subframe.
    transients: Vec<[u8; 32]>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Core,
    Centre,
    Added,
}

struct Writer<'a> {
    of: &'a Core,
    dice: &'a mut Dice,
    groups: Vec<usize>,
    channels: Vec<Channel>,
}

impl Writer<'_> {
    fn core(&mut self, history: bool) -> Vec<u8> {
        let of = self.of;
        let extension = match of.more {
            _ if of.x96 => Some(2),
            More::Xch => Some(0),
            More::Xxch(_) => Some(6),
            _ => None,
        };
        let mut bits = Bits::default();
        bits.put(32, 0x7ffe8001).put(1, 1).put(5, 31).put(1, of.extras.into()).put(7, of.blocks as u32 - 1);
        bits.put(14, 0).put(6, of.mode as u32).put(4, of.rate).put(5, if of.open { 31 } else { 24 }).put(1, 0);
        bits.put(1, of.extras.into()).put(1, of.extras.into()).put(1, 0).put(1, 0);
        bits.put(3, extension.unwrap_or(0)).put(1, extension.is_some().into());
        bits.put(1, of.extras.into()).put(2, of.bass).put(1, history.into());
        if of.extras {
            bits.random(self.dice, 16);
        }
        // Of 24 bits; 5 if the centre channel behind is in the surround ones.
        let resolution = if of.more == More::Xch { 5 } else { 6 };
        bits.put(1, of.perfect.into()).put(4, 7).put(2, 0).put(3, resolution);
        bits.put(1, of.difference.into()).put(1, of.difference.into()).put(4, 0);
        let count = CHANNELS[of.mode];
        bits.put(4, self.groups.len() as u32 - 1).put(3, count as u32 - 1);
        self.coding(&mut bits, Kind::Core, count);
        self.subframes(&mut bits, Kind::Core, 0);
        bits.align(32);
        if of.extras {
            bits.random(self.dice, 32);
        }
        match of.more {
            More::Xch => {
                let mut more = Bits::default();
                more.put(32, 0x5a5a5a5a).put(10, 0).put(7, 8);
                self.coding(&mut more, Kind::Centre, 1);
                self.subframes(&mut more, Kind::Centre, count);
                more.align(32);
                // Its size has to be one that can be told.
                more.data.resize(more.data.len().max(96), 0);
                more.patch(32, 10, more.data.len() as u32 - 1);
                bits.data.extend(more.data);
            }
            More::Xxch(added) => {
                let more = self.xxch(added);
                bits.data.extend(more);
                bits.data.resize(bits.data.len().next_multiple_of(4), 0);
            }
            _ => {}
        }
        if of.x96 {
            let mut more = Bits::default();
            // Its revision tells whether the first subband is said.
            let revision = 7 + self.dice.below(2) as u32;
            more.put(32, 0x1d95f262).put(12, 0).put(4, revision);
            self.x96(&mut more, revision, false, 0..self.channels.len());
            more.align(32);
            more.data.resize(more.data.len().max(96), 0);
            more.patch(32, 12, more.data.len() as u32 - 1);
            bits.data.extend(more.data);
        }
        bits.align(8);
        bits.data.resize(bits.data.len().max(96), 0);
        assert!(bits.data.len() <= 16384, "a frame of {} bytes", bits.data.len());
        bits.patch(46, 14, bits.data.len() as u32 - 1);
        bits.data
    }

    /// The part of a header that says how channels are coded.
    fn coding(&mut self, bits: &mut Bits, kind: Kind, count: usize) {
        let base = self.channels.len();
        let dice = &mut *self.dice;
        for i in 0..count {
            let bands = 8 + dice.below(25);
            let mut c = Channel {
                bands,
                shapes: 1 + dice.below(bands),
                transient_book: dice.below(4),
                scale_book: dice.below(7) as u32,
                alloc_book: dice.below(7) as u32,
                books: CHOICE.map(|wide| dice.below(1 << wide)),
                ..Channel::default()
            };
            if self.of.joint && i > 0 {
                // From the first of these channels.
                c.joint = base + 1;
                c.bands = c.bands.min(12);
                c.shapes = c.shapes.min(c.bands);
            }
            self.channels.push(c);
        }
        let channels = &self.channels[base..];
        for c in channels.iter() {
            bits.put(5, c.bands as u32 - 2);
        }
        for c in channels.iter() {
            bits.put(5, c.shapes as u32 - 1);
        }
        for c in channels {
            let joint = if kind == Kind::Added { from_base(c.joint, base) } else { c.joint };
            bits.put(3, joint as u32);
        }
        for c in channels.iter() {
            bits.put(2, c.transient_book as u32);
        }
        for c in channels.iter() {
            bits.put(3, c.scale_book);
        }
        for c in channels.iter() {
            bits.put(3, c.alloc_book);
        }
        for (n, wide) in CHOICE.into_iter().enumerate() {
            for c in channels.iter() {
                bits.put(wide, c.books[n] as u32);
            }
        }
        for (n, books) in books::QUANT.iter().enumerate() {
            for _ in channels.iter().filter(|c| c.books[n] < books.len()) {
                bits.put(2, dice.below(4) as u32);
            }
        }
        if kind != Kind::Added && self.of.extras {
            bits.random(dice, 16);
        }
    }

    /// The subframes of the channels from `base` on.
    fn subframes(&mut self, bits: &mut Bits, kind: Kind, base: usize) {
        for subframe in 0..self.groups.len() {
            let groups = self.groups[subframe];
            if kind == Kind::Core {
                bits.put(2, groups as u32 - 1).put(3, 0);
            }
            let mut predicted = Vec::new();
            for c in &self.channels[base..] {
                for _ in 0..c.bands {
                    let some = self.dice.below(8) == 0;
                    bits.put(1, some.into());
                    predicted.push(some);
                }
            }
            for _ in predicted.iter().filter(|p| **p) {
                bits.put(12, self.dice.below(4096) as u32);
            }
            let mut allocs = Vec::new();
            for c in &self.channels[base..] {
                let mut alloc = [0usize; 32];
                for alloc in &mut alloc[..c.shapes] {
                    if let Some(book) = books::ALLOC.get(c.alloc_book as usize) {
                        let v = any(book, self.dice);
                        bits.symbol(book, v);
                        *alloc = v + 1;
                    } else {
                        // The finest ones take many bits: not so often.
                        let most = match self.dice.below(8) {
                            0 if c.alloc_book == 5 => 16,
                            0 => 27,
                            _ => 12,
                        };
                        *alloc = self.dice.below(most);
                        bits.put(c.alloc_book - 1, *alloc as u32);
                    }
                }
                allocs.push(alloc);
            }
            for (c, alloc) in self.channels[base..].iter_mut().zip(&allocs) {
                let mut transients = [0; 32];
                if groups > 1 {
                    let book = books::TRANSIENT[c.transient_book];
                    for (transient, _) in transients.iter_mut().zip(&alloc[..c.shapes]).filter(|(_, a)| **a > 0) {
                        let v = Some(any(book, self.dice)).filter(|&v| v < groups).unwrap_or(0);
                        bits.symbol(book, v);
                        *transient = v as u8;
                    }
                }
                c.transients.resize(subframe, [0; 32]);
                c.transients.push(transients);
            }
            for (c, alloc) in self.channels[base..].iter().zip(&allocs) {
                let mut last = 0;
                for band in 0..c.shapes.max(c.bands) {
                    let count = match (band < c.shapes, alloc[band]) {
                        (true, 0) => 0,
                        (true, _) => 1 + usize::from(c.transients[subframe][band] > 0),
                        _ => 1,
                    };
                    (0..count).for_each(|_| scale(bits, self.dice, c.scale_book, &mut last));
                }
            }
            joint(bits, self.dice, &self.channels, base);
            if kind == Kind::Core && self.of.extras {
                bits.random(self.dice, 8);
            }
            if self.of.extras {
                bits.random(self.dice, 16);
            }
            for c in &self.channels[base..] {
                for _ in c.shapes..c.bands {
                    bits.random(self.dice, 10);
                }
            }
            if kind == Kind::Core && self.of.bass > 0 {
                bits.random(self.dice, 8 * 2 * self.of.bass as usize * groups);
                bits.put(8, 60 + self.dice.below(20) as u32);
            }
            for group in 0..groups {
                for (c, alloc) in self.channels[base..].iter().zip(&allocs) {
                    for &alloc in alloc[..c.shapes].iter().filter(|a| **a > 0) {
                        levels(bits, self.dice, alloc, &c.books);
                    }
                }
                if group + 1 == groups || self.of.extras {
                    bits.put(16, 0xffff);
                }
            }
        }
    }

    /// Two channels at the sides, or others.
    fn xxch(&mut self, count: usize) -> Vec<u8> {
        const WIDE: u32 = 28;
        let core = self.of.mask();
        let base = self.channels.len();
        // Those of 7.1, or one behind.
        let added: u32 = if count == 2 { 1 << 7 | 1 << 8 } else { 1 << 6 };
        let mut set = Bits::default();
        set.put(7, 0).put(3, count as u32 - 1).put(WIDE - 6, added >> 6);
        let mixed = self.dice.below(4) > 0;
        set.put(1, mixed.into());
        if mixed {
            // Within the core's channels, which were made smaller for it.
            set.put(1, 1).put(6, 30 + self.dice.below(25) as u32);
            let into = [core & 0b01010, core & 0b10101];
            for &m in into[..count].iter() {
                set.put(WIDE, m);
            }
            for _ in 0..into[..count].iter().map(|m| m.count_ones()).sum() {
                set.put(1, self.dice.below(2) as u32).put(6, self.dice.below(56) as u32);
            }
        }
        self.coding(&mut set, Kind::Added, count);
        set.align(8);
        set.patch(0, 7, set.data.len() as u32 + 1);
        set.sum(0);
        let mut body = set.data;
        let mut frames = Bits::default();
        self.subframes(&mut frames, Kind::Added, base);
        frames.align(32);
        body.extend(frames.data);

        let mut head = Bits::default();
        head.put(32, 0x47004a03).put(6, 0).put(1, 1).put(5, WIDE - 1).put(2, 0);
        head.put(14, body.len() as u32 - 1).put(WIDE, core).align(8);
        head.patch(32, 6, head.data.len() as u32 + 1);
        head.sum(4);
        let mut data = head.data;
        data.extend(body);
        data
    }

    fn xbr(&mut self) -> Vec<u8> {
        let count = self.channels.len();
        let transients = self.dice.below(2) == 0;
        let bands: Vec<usize> = (0..count).map(|_| 1 + self.dice.below(32)).collect();
        let mut body = Bits::default();
        for (subframe, &groups) in self.groups.iter().enumerate() {
            // Bits of the quantisers, plus two, and those of the scales.
            let wide: Vec<u32> = bands.iter().map(|_| self.dice.below(4) as u32).collect();
            for &w in wide.iter() {
                body.put(2, w);
            }
            let mut allocs = Vec::new();
            for (&bands, &wide) in bands.iter().zip(&wide) {
                let alloc: Vec<usize> = (0..bands).map(|_| self.dice.below((4 << wide).min(14))).collect();
                for &a in alloc.iter() {
                    body.put(wide + 2, a as u32);
                }
                allocs.push(alloc);
            }
            for _ in bands.iter() {
                body.put(3, 5);
            }
            for (c, alloc) in self.channels.iter().zip(&allocs) {
                for (band, _) in alloc.iter().enumerate().filter(|(_, a)| **a > 0) {
                    let two = transients && c.transients[subframe][band] > 0;
                    for _ in 0..1 + usize::from(two) {
                        body.put(5, self.dice.below(28) as u32);
                    }
                }
            }
            for group in 0..groups {
                for alloc in &allocs {
                    alloc.iter().filter(|a| **a > 0).for_each(|&a| levels(&mut body, self.dice, a, &[9; 10]));
                }
                if group + 1 == groups || self.of.extras {
                    body.put(16, 0xffff);
                }
            }
        }
        body.align(8);
        let mut head = Bits::default();
        head.put(32, 0x655e315e).put(6, 0).put(2, 0).put(14, body.data.len() as u32 - 1).put(1, transients.into());
        head.put(3, count as u32 - 1).put(2, 0);
        for &b in bands.iter() {
            head.put(5, b as u32 - 1);
        }
        head.align(8);
        head.patch(32, 6, head.data.len() as u32 + 1);
        head.sum(4);
        let mut data = head.data;
        data.extend(body.data);
        data
    }

    /// The subbands over 24 kHz in sets of channels.
    fn x96_apart(&mut self) -> Vec<u8> {
        let count = self.channels.len();
        let first = count.min(2);
        let sets = [0..first, first..count];
        let sets = &sets[..if first < count { 2 } else { 1 }];
        let revision = 7 + self.dice.below(2) as u32;
        let mut bodies = Vec::new();
        for channels in sets {
            let mut body = Bits::default();
            self.x96(&mut body, revision, true, channels.clone());
            bodies.push(body.align(8).data.clone());
        }
        let mut head = Bits::default();
        head.put(32, 0x1d95f262).put(6, 0).put(4, revision).put(1, 1).put(2, sets.len() as u32 - 1);
        for b in bodies.iter() {
            head.put(12, b.len() as u32 - 1);
        }
        for s in sets {
            head.put(3, s.len() as u32 - 1);
        }
        head.align(8);
        head.patch(32, 6, head.data.len() as u32 + 1);
        head.sum(4);
        let mut data = head.data;
        bodies.iter().for_each(|b| data.extend(b));
        data
    }

    fn x96(&mut self, bits: &mut Bits, revision: u32, own: bool, range: std::ops::Range<usize>) {
        let dice = &mut *self.dice;
        let base = range.start;
        let fine = dice.below(2) == 0;
        let first = if revision < 8 { 20 + dice.below(8) } else { 32 };
        for c in &mut self.channels[range.clone()] {
            c.bands = 33 + dice.below(32);
            c.scale_book = dice.below(6) as u32;
            c.alloc_book = dice.below(8) as u32;
            c.books = CHOICE.map(|wide| dice.below(1 << wide));
            c.joint = 0;
        }
        if self.of.joint && range.len() > 1 {
            let c = &mut self.channels[base + 1];
            c.joint = base + 1;
            c.bands = 32 + dice.below(8);
        }
        if own {
            bits.put(7, 0);
        }
        bits.put(1, fine.into());
        if revision < 8 {
            bits.put(5, first as u32);
        }
        let channels = &self.channels[range.clone()];
        for c in channels.iter() {
            bits.put(6, c.bands as u32 - 1);
        }
        for c in channels.iter() {
            bits.put(3, from_base(c.joint, base) as u32);
        }
        for c in channels.iter() {
            bits.put(3, c.scale_book);
        }
        for c in channels.iter() {
            bits.put(3, c.alloc_book);
        }
        for (n, &wide) in CHOICE.iter().enumerate().take(if fine { 10 } else { 6 }) {
            for c in channels.iter() {
                bits.put(wide, c.books[n] as u32);
            }
        }
        if own {
            bits.align(8);
            bits.patch(0, 7, bits.data.len() as u32 + 1);
            bits.sum(0);
        } else if self.of.extras {
            bits.random(dice, 16);
        }
        let (kind, most) = if fine { (7, 15) } else { (5, 7) };
        for &groups in &self.groups {
            let mut predicted = 0;
            for c in channels {
                for _ in first..c.bands {
                    let some = dice.below(8) == 0;
                    bits.put(1, some.into());
                    predicted += usize::from(some);
                }
            }
            bits.random(dice, 12 * predicted);
            let mut allocs = Vec::new();
            for c in channels {
                let mut alloc = [0usize; 64];
                let mut last = 0;
                for alloc in &mut alloc[first..c.bands] {
                    *alloc = dice.below(most.min(9) + 1);
                    match books::QUANT[kind].get(c.alloc_book as usize) {
                        Some(book) => bits.symbol(book, *alloc + BIAS[kind] - last),
                        None => bits.put(if fine { 4 } else { 3 }, *alloc as u32),
                    };
                    last = *alloc;
                }
                allocs.push(alloc);
            }
            for c in channels {
                let mut last = 0;
                (first..c.bands).for_each(|_| scale(bits, dice, c.scale_book, &mut last));
            }
            joint(bits, dice, &self.channels[..range.end], base);
            if self.of.extras {
                bits.random(dice, 16);
            }
            for alloc in &allocs {
                for _ in alloc.iter().filter(|a| **a == 1) {
                    bits.random(dice, 10 * groups.div_ceil(2));
                }
            }
            for group in 0..groups {
                for (c, alloc) in channels.iter().zip(&allocs) {
                    alloc.iter().filter(|a| **a > 1).for_each(|&a| levels(bits, dice, a - 1, &c.books));
                }
                if group + 1 == groups || self.of.extras {
                    bits.put(16, 0xffff);
                }
            }
        }
    }
}

/// What is added to the values of each sample codebook.
const BIAS: [usize; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 32, 64];

/// The number of a channel as sets after the first count them: from the last
/// one before the set.
fn from_base(joint: usize, base: usize) -> usize {
    if joint > 0 { joint - base.saturating_sub(1) } else { 0 }
}

fn scale(bits: &mut Bits, dice: &mut Dice, book: u32, last: &mut i32) {
    let next = if book > 5 { 50 + dice.below(24) } else { 25 + dice.below(12) } as i32;
    match books::SCALE.get(book as usize) {
        Some(book) => bits.symbol(book, (next - *last + 64) as usize),
        None => bits.put(book + 1, next as u32),
    };
    *last = next;
}

/// The scales of subbands taken from other channels.
fn joint(bits: &mut Bits, dice: &mut Dice, channels: &[Channel], base: usize) {
    let shared: Vec<(&Channel, usize)> =
        channels[base..].iter().filter(|c| c.joint > 0).map(|c| (c, dice.below(7))).collect();
    for (_, book) in &shared {
        bits.put(3, *book as u32);
    }
    for (c, book) in shared {
        for _ in c.bands..channels[c.joint - 1].bands {
            let index = 64 + dice.below(12);
            match books::SCALE.get(book) {
                Some(book) => bits.symbol(book, index),
                None => bits.put(book as u32 + 1, index as u32 - 64),
            };
        }
    }
}

/// Eight samples of a quantiser.
fn levels(bits: &mut Bits, dice: &mut Dice, alloc: usize, choice: &[usize; 10]) {
    if let Some(book) = books::QUANT.get(alloc - 1).and_then(|books| books.get(choice[alloc - 1])) {
        for _ in 0..8 {
            let v = any(book, dice);
            bits.symbol(book, v);
        }
    } else if let Some(&(count, wide)) = PACKED.get(alloc - 1) {
        for _ in 0..2 {
            bits.put(wide, dice.below(count.pow(4) as usize) as u32);
        }
    } else {
        bits.random(dice, 8 * (alloc - 3));
    }
}
