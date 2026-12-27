//! Writes syncframes with whatever the syntax allows, which encoders do not
//! make: chance picks the fields, the exponents and the mantissas. It is no
//! encoder: how many bits the mantissas of a block take, which needs all of
//! the allocation, is asked to the decoder. Another one that agrees with what
//! it makes of them has to agree with that too.

use sonkore_ac3::{Header, marks};

#[path = "../../src/tables.rs"]
mod tables;

pub struct Writer {
    pub bytes: Vec<u8>,
    len: usize,
}

impl Writer {
    fn new() -> Writer {
        Writer { bytes: Vec::new(), len: 0 }
    }

    fn put(&mut self, n: u32, value: u32) {
        assert!(n == 32 || value < 1 << n, "{value} in {n} bits");
        for i in (0..n).rev() {
            if self.len % 8 == 0 {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i & 1) as u8) << (7 - self.len % 8);
            self.len += 1;
        }
    }

    fn bit(&mut self, bit: bool) -> bool {
        self.put(1, u32::from(bit));
        bit
    }

    fn cut(&mut self, len: usize) {
        self.len = len;
        self.bytes.truncate(len.div_ceil(8));
        if len % 8 > 0 {
            *self.bytes.last_mut().unwrap() &= 0xff << (8 - len % 8);
        }
    }
}

/// Made up numbers, the same ones for the same seed.
pub struct Chance(u64);

impl Chance {
    pub fn new(seed: u64) -> Chance {
        Chance(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) * u64::from(n) >> 32) as u32
    }

    pub fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }

    fn any(&mut self, out: &mut Writer, n: u32) {
        for _ in 0..n {
            out.put(1, self.below(2));
        }
    }

    /// A field that is there sometimes.
    fn maybe(&mut self, out: &mut Writer, n: u32) {
        if out.bit(self.one_in(2)) {
            self.any(out, n);
        }
    }
}

/// What a stream is like. The rest changes from one syncframe to the next.
#[derive(Clone, Debug)]
pub struct Shape {
    pub enhanced: bool,
    pub mode: u8,
    pub lfe: bool,
    /// Of the rate: 48, 44.1 and 32 kHz, how many times halved.
    pub code: u32,
    pub halved: u32,
    pub blocks: usize,
    pub coupling: bool,
    /// Of the kind that FFmpeg lacks, half of the syncframes.
    pub enhanced_coupling: bool,
    pub extension: bool,
    pub hybrid: bool,
    pub transients: bool,
    pub noise: bool,
    /// Without what FFmpeg does not read as the standard says: offsets block
    /// by block in E-AC-3, and coupling or extension that start after the
    /// first block and leave something to the usual values, where it takes
    /// those of the syncframe before. The hybrid transform has noise there
    /// whatever the flags say.
    pub tame: bool,
    /// The map of a dependent substream.
    pub map: Option<u16>,
    /// The code of the length in AC-3; half the bytes in E-AC-3.
    pub size: u32,
}

impl Shape {
    pub fn plain(mode: u8, lfe: bool) -> Shape {
        Shape {
            enhanced: false,
            mode,
            lfe,
            code: 0,
            halved: 0,
            blocks: 6,
            coupling: true,
            enhanced_coupling: false,
            extension: false,
            hybrid: false,
            transients: false,
            noise: false,
            tame: false,
            map: None,
            size: 36,
        }
    }

    pub fn enhanced(mode: u8, lfe: bool) -> Shape {
        Shape { enhanced: true, size: 1000, ..Shape::plain(mode, lfe) }
    }

    /// Any at all. `tame`: only what can be compared with FFmpeg.
    pub fn any(chance: &mut Chance, tame: bool) -> Shape {
        let mode = chance.below(8) as u8;
        let lfe = chance.one_in(2);
        let enhanced = !chance.one_in(3);
        let mut shape = if enhanced { Shape::enhanced(mode, lfe) } else { Shape::plain(mode, lfe) };
        shape.tame = tame;
        shape.code = chance.below(3);
        shape.coupling = !chance.one_in(4);
        if enhanced {
            shape.blocks = [1, 2, 3, 6, 6, 6][chance.below(6) as usize];
            shape.extension = chance.one_in(3);
            shape.hybrid = shape.blocks == 6 && chance.one_in(3);
            if shape.hybrid && tame {
                // There FFmpeg always has noise, and also in the low channel.
                shape.noise = true;
                shape.lfe = false;
            }
            shape.size = 1600 + chance.below(448);
        } else {
            shape.halved = [0, 0, 1, 2][chance.below(4) as usize];
            shape.size = 36 + chance.below(2);
        }
        if !tame && enhanced {
            shape.halved = u32::from(shape.blocks == 6 && chance.one_in(3));
            shape.enhanced_coupling = chance.one_in(2);
            shape.transients = chance.one_in(2);
        }
        if !tame {
            shape.noise = chance.one_in(2);
        }
        shape
    }

    /// The packets of a stream of its own for each seed.
    pub fn stream(seed: u64, tame: bool) -> (Shape, Vec<Vec<u8>>) {
        let mut chance = Chance::new(seed + 1);
        let shape = Shape::any(&mut chance, tame);
        // At the first block in which the channels do not have the same
        // transform FFmpeg mixes them up: better if there is nothing in it.
        let mut packets = vec![shape.silent(&mut chance)];
        packets.extend((0..6).map(|_| shape.write(&mut chance)));
        (shape, packets)
    }

    pub fn full(&self) -> usize {
        [2, 1, 2, 3, 3, 4, 4, 5][usize::from(self.mode)]
    }

    pub fn channels(&self) -> usize {
        self.full() + usize::from(self.lfe)
    }

    pub fn write(&self, chance: &mut Chance) -> Vec<u8> {
        // Less loud each time that it does not fit.
        for loud in (1..36).rev() {
            if let Some(bytes) = Frame::new(self, chance, loud).write() {
                return bytes;
            }
        }
        panic!("{self:?} has no room");
    }

    /// One without mantissas, in which not all the channels have the same
    /// transform.
    pub fn silent(&self, chance: &mut Chance) -> Vec<u8> {
        Frame::new(self, chance, 0).write().unwrap()
    }
}

const REUSE: u8 = 0;

struct Frame<'a> {
    shape: &'a Shape,
    chance: &'a mut Chance,
    out: Writer,
    full: usize,
    channels: usize,
    /// The coarse offset, at most. With 0 there are no mantissas.
    loud: u32,
    // What the start of an E-AC-3 syncframe says of all its blocks.
    switches: bool,
    dithers: bool,
    allocation: bool,
    fast_gains: bool,
    deltas: bool,
    skips: bool,
    offsets: u32,
    news: [bool; 6],
    coupled: [bool; 6],
    strategies: [[u8; 7]; 6],
    // What goes on from a block to the next.
    in_coupling: [bool; 7],
    begins: u32,
    bins: (usize, usize),
    bands: usize,
    joins: Vec<bool>,
    phases: bool,
    /// If its coupling is enhanced.
    wide: bool,
    sent: [bool; 7],
    leaks: bool,
    /// Which have had corrections to their allocation.
    corrected: [bool; 7],
    extended: bool,
    in_extension: [bool; 7],
    extension_begins: u32,
    extension_bin: usize,
    extension_bands: usize,
    extension_joins: Vec<bool>,
    extension_sent: [bool; 7],
    ends: [usize; 7],
}

impl Frame<'_> {
    fn new<'a>(shape: &'a Shape, chance: &'a mut Chance, loud: u32) -> Frame<'a> {
        Frame {
            full: shape.full(),
            channels: shape.channels(),
            loud,
            out: Writer::new(),
            switches: true,
            dithers: true,
            allocation: true,
            fast_gains: true,
            deltas: true,
            skips: true,
            offsets: 2,
            news: [false; 6],
            coupled: [false; 6],
            strategies: [[0; 7]; 6],
            in_coupling: [false; 7],
            begins: 0,
            bins: (0, 0),
            bands: 0,
            joins: tables::COUPLING_JOINS.iter().map(|j| *j != 0).collect(),
            phases: false,
            wide: shape.enhanced_coupling && chance.one_in(2),
            sent: [false; 7],
            leaks: false,
            corrected: [false; 7],
            extended: false,
            in_extension: [false; 7],
            extension_begins: 0,
            extension_bin: 0,
            extension_bands: 0,
            extension_joins: tables::EXTENSION_JOINS.iter().map(|j| *j != 0).collect(),
            extension_sent: [false; 7],
            ends: [0; 7],
            shape,
            chance,
        }
    }

    fn write(mut self) -> Option<Vec<u8>> {
        let len = if self.shape.enhanced {
            self.enhanced_start();
            self.shape.size as usize * 2
        } else {
            self.start();
            usize::from(tables::FRAME_WORDS[self.shape.size as usize][self.shape.code as usize]) * 2
        };
        for block in 0..self.shape.blocks {
            self.block(block);
            let start = self.out.len;
            if start > len * 8 {
                return None;
            }
            // No two ones together: so no code is above the ones there are.
            let mut last = false;
            while self.out.len < len * 8 {
                last = !last && self.chance.one_in(2);
                self.out.bit(last);
            }
            let end = marks(&self.out.bytes)[block];
            if end == 0 || end > len * 8 - 18 {
                return None;
            }
            assert!(end >= start);
            self.out.cut(end);
        }
        self.out.bytes.resize(len, 0);
        let mut bytes = self.out.bytes;
        seal(&mut bytes, self.shape.enhanced);
        let header = Header::parse(&bytes).unwrap();
        assert_eq!((header.len, header.mode, header.lfe), (len, self.shape.mode, self.shape.lfe));
        Some(bytes)
    }

    fn programmes(&self) -> usize {
        if self.shape.mode == 0 { 2 } else { 1 }
    }

    fn start(&mut self) {
        let Shape { mode, lfe, code, halved, size, .. } = *self.shape;
        self.out.put(16, 0x0b77);
        self.out.put(16, 0);
        self.out.put(2, code);
        self.out.put(6, size);
        self.out.put(5, 8 + halved);
        self.out.put(3, 0);
        self.out.put(3, u32::from(mode));
        if mode & 1 != 0 && mode != 1 {
            self.out.put(2, 1);
        }
        if mode & 4 != 0 {
            self.out.put(2, 1);
        }
        if mode == 2 {
            self.out.put(2, 0);
        }
        self.out.bit(lfe);
        for _ in 0..self.programmes() {
            self.out.put(5, 31);
            for n in [8, 8, 7] {
                self.chance.maybe(&mut self.out, n);
            }
        }
        self.out.put(2, 3);
        self.chance.maybe(&mut self.out, 14);
        self.chance.maybe(&mut self.out, 14);
        self.additional();
    }

    fn additional(&mut self) {
        if self.out.bit(self.chance.one_in(4)) {
            // At least two: FFmpeg reads the second one even if it is not
            // there, when the first one says that the sound is Atmos.
            let bytes = 1 + self.chance.below(6);
            self.out.put(6, bytes);
            self.chance.any(&mut self.out, 8 * (bytes + 1));
        }
    }

    fn enhanced_start(&mut self) {
        let Shape { mode, lfe, code, halved, size, blocks, map, .. } = *self.shape;
        self.out.put(16, 0x0b77);
        self.out.put(2, u32::from(map.is_some()));
        self.out.put(3, 0);
        self.out.put(11, size - 1);
        let more = [1, 2, 3, 6].iter().position(|n| *n == blocks).unwrap() as u32;
        if halved > 0 {
            self.out.put(4, 12 + code);
        } else {
            self.out.put(4, code * 4 + more);
        }
        self.out.put(3, u32::from(mode));
        self.out.bit(lfe);
        self.out.put(5, 16);
        for _ in 0..self.programmes() {
            self.out.put(5, 31);
            self.chance.maybe(&mut self.out, 8);
        }
        if let Some(map) = map {
            self.out.bit(true);
            self.out.put(16, u32::from(map));
        }
        if self.out.bit(self.chance.one_in(2)) {
            self.mixing();
        }
        if self.out.bit(self.chance.one_in(2)) {
            self.chance.any(&mut self.out, 5);
            if mode == 2 {
                self.chance.any(&mut self.out, 4);
            }
            if mode >= 6 {
                self.chance.any(&mut self.out, 2);
            }
            for _ in 0..self.programmes() {
                self.chance.maybe(&mut self.out, 8);
            }
            if halved == 0 {
                self.out.bit(false);
            }
        }
        if map.is_none() && blocks != 6 {
            self.out.bit(true);
        }
        self.additional();
        self.frame();
    }

    fn mixing(&mut self) {
        let Shape { mode, lfe, blocks, map, .. } = *self.shape;
        if mode > 2 {
            self.out.put(2, 1);
        }
        if mode & 1 != 0 && mode > 2 {
            self.chance.any(&mut self.out, 6);
        }
        if mode & 4 != 0 {
            self.chance.any(&mut self.out, 6);
        }
        if lfe {
            self.chance.maybe(&mut self.out, 5);
        }
        if map.is_some() {
            return;
        }
        for _ in 0..=self.programmes() {
            self.chance.maybe(&mut self.out, 6);
        }
        let kind = self.chance.below(4);
        self.out.put(2, kind);
        match kind {
            0 => {}
            1 => self.chance.any(&mut self.out, 5),
            2 => self.chance.any(&mut self.out, 12),
            _ => {
                let bytes = self.chance.below(5);
                self.out.put(5, bytes);
                self.chance.any(&mut self.out, 8 * (bytes + 2));
            }
        }
        if mode < 2 {
            for _ in 0..self.programmes() {
                self.chance.maybe(&mut self.out, 14);
            }
        }
        if self.out.bit(self.chance.one_in(2)) {
            if blocks == 1 {
                self.chance.any(&mut self.out, 5);
            } else {
                for _ in 0..blocks {
                    self.chance.maybe(&mut self.out, 5);
                }
            }
        }
    }

    /// What is said once for all the blocks.
    fn frame(&mut self) {
        let Shape { mode, blocks, hybrid, transients, extension, map, .. } = *self.shape;
        let each = blocks != 6 || self.chance.one_in(2);
        if blocks == 6 {
            self.out.bit(each);
            self.out.bit(hybrid);
        }
        self.offsets = if self.shape.tame { 0 } else { self.chance.below(3) };
        self.out.put(2, self.offsets);
        self.out.bit(transients);
        self.switches = self.out.bit(self.loud == 0 || self.chance.one_in(2));
        self.dithers = self.out.bit(!self.shape.noise || self.chance.one_in(2));
        self.allocation = self.out.bit(self.chance.one_in(2));
        self.fast_gains = self.out.bit(self.chance.one_in(2));
        self.deltas = self.out.bit(self.chance.one_in(2));
        self.skips = self.out.bit(self.chance.one_in(2));
        let notches = self.out.bit(extension && self.chance.one_in(2));
        // The strategies first, since coupling can only change with them. The
        // hybrid transform is for the channels with only one.
        let mut codes = [0; 7];
        for channel in 0..=self.channels {
            let once = hybrid && self.chance.one_in(2);
            for block in 0..blocks {
                self.strategies[block][channel] = match block {
                    0 => 1 + self.chance.below(3) as u8,
                    _ if once => REUSE,
                    _ => self.chance.below(8).saturating_sub(4) as u8,
                };
            }
            if !each && channel <= self.full {
                let fit: Vec<usize> = (0..32)
                    .filter(|c| !once || tables::FRAME_STRATEGIES[*c][1..].iter().all(|s| *s == REUSE))
                    .collect();
                codes[channel] = fit[self.chance.below(fit.len() as u32) as usize];
                for block in 0..6 {
                    self.strategies[block][channel] = tables::FRAME_STRATEGIES[codes[channel]][block];
                }
            }
        }
        for block in 0..blocks {
            if each && self.chance.one_in(4) && !hybrid {
                self.strategies[block][..=self.full].fill(3);
            }
            if self.shape.lfe {
                let lfe = &mut self.strategies[block][self.channels];
                *lfe = (*lfe).min(1);
            }
        }
        if mode > 1 {
            for block in 0..blocks {
                let free = block == 0 || self.strategies[block][..=self.full].iter().all(|s| *s != REUSE);
                self.news[block] = block == 0 || self.out.bit(free && self.chance.one_in(2));
                self.coupled[block] = if self.news[block] {
                    let late = self.shape.tame && block > 0 && !self.coupled[0];
                    self.out.bit(self.shape.coupling && !late && !self.chance.one_in(4))
                } else {
                    self.coupled[block - 1]
                };
            }
        }
        let count = self.coupled.iter().filter(|c| **c).count();
        if each {
            for block in 0..blocks {
                for channel in usize::from(!self.coupled[block])..=self.full {
                    self.out.put(2, u32::from(self.strategies[block][channel]));
                }
            }
        } else {
            for channel in usize::from(count == 0)..=self.full {
                self.out.put(5, codes[channel] as u32);
            }
        }
        if self.shape.lfe {
            for block in 0..blocks {
                self.out.put(1, u32::from(self.strategies[block][self.channels]));
            }
        }
        if map.is_none() && (blocks == 6 || self.out.bit(self.chance.one_in(2))) {
            self.chance.any(&mut self.out, 5 * self.full as u32);
        }
        if hybrid {
            for channel in usize::from(count != 6)..=self.channels {
                let once = (1..6).all(|b| self.strategies[b][channel] == REUSE && !(channel == 0 && self.news[b]));
                if once {
                    self.out.bit(!self.chance.one_in(4));
                }
            }
        }
        if self.offsets == 0 {
            let coarse = self.coarse();
            self.out.put(6, coarse);
            self.fine(1);
        }
        if transients {
            for _ in 0..self.full {
                if self.out.bit(self.chance.one_in(2)) {
                    let at = 100 + self.chance.below(450);
                    self.out.put(10, at);
                    self.chance.any(&mut self.out, 8);
                }
            }
        }
        if notches {
            for _ in 0..self.full {
                self.chance.maybe(&mut self.out, 5);
            }
        }
        if blocks > 1 {
            self.out.bit(false);
        }
    }

    fn block(&mut self, block: usize) {
        let enhanced = self.shape.enhanced;
        if self.switches {
            for channel in 1..=self.full {
                self.out.bit(if self.loud == 0 { channel == 1 } else { self.chance.one_in(6) });
            }
        }
        if self.dithers {
            for _ in 0..self.full {
                self.out.bit(self.shape.noise && (self.shape.tame || !self.chance.one_in(4)));
            }
        }
        for _ in 0..self.programmes() {
            self.chance.maybe(&mut self.out, 8);
        }
        if enhanced {
            self.extension(block);
            self.coupling(block);
        } else {
            self.plain_coupling(block);
        }
        if self.shape.mode == 2 && (enhanced && block == 0 || self.out.bit(block == 0 || self.chance.one_in(2))) {
            let bands = self.rematrixed(block);
            self.chance.any(&mut self.out, bands);
        }
        self.exponents(block);
        if self.allocation && self.out.bit(block == 0 || self.chance.one_in(3)) {
            self.chance.any(&mut self.out, 11);
        }
        self.offsets(block);
        if self.coupled[block] {
            let first = enhanced && !std::mem::replace(&mut self.leaks, true);
            if first || self.out.bit(block == 0 || !enhanced && self.news[block] || self.chance.one_in(3)) {
                self.chance.any(&mut self.out, 6);
            }
        }
        // Those of the coupling channel may not fit where it is now.
        let new = self.coupled[block] && self.news[block];
        let must = new && std::mem::take(&mut self.corrected[0]) || new && self.shape.tame;
        if self.deltas && self.out.bit(must || self.chance.one_in(2)) {
            self.deltas();
        }
        if self.skips && self.out.bit(self.chance.one_in(4)) {
            let bytes = self.chance.below(12);
            self.out.put(9, bytes);
            self.chance.any(&mut self.out, bytes * 8);
        }
    }

    /// The kinds of [`Self::block`] that begin with whether they change.
    fn extension(&mut self, block: usize) {
        let free = block == 0 || self.strategies[block][..=self.full].iter().all(|s| *s != REUSE) && self.news[block];
        let new = block == 0 || self.out.bit(free && self.chance.one_in(2));
        if new {
            self.extended = self.out.bit(self.shape.extension && !self.chance.one_in(5));
            self.in_extension.fill(false);
            if self.extended {
                for channel in 1..=self.full {
                    self.in_extension[channel] = self.shape.mode == 1 || self.out.bit(!self.chance.one_in(4));
                }
                let source = self.chance.below(4);
                self.out.put(2, source);
                self.extension_begins = source.max(1) + self.chance.below(8 - source.max(1));
                self.out.put(3, self.extension_begins);
                let begin = match self.extension_begins as usize {
                    code @ ..6 => code + 2,
                    code => code * 2 - 3,
                };
                let ends: Vec<(u32, usize)> = (0..8usize)
                    .map(|code| (code as u32, if code < 3 { code + 5 } else { code * 2 + 3 }))
                    .filter(|(_, end)| *end > begin)
                    .collect();
                let (code, end) = ends[self.chance.below(ends.len() as u32) as usize];
                self.out.put(3, code);
                if self.out.bit(self.shape.tame && block > 0 || self.chance.one_in(2)) {
                    for band in begin + 1..end {
                        self.extension_joins[band] = self.out.bit(self.chance.one_in(2));
                    }
                }
                self.extension_bands = 1 + self.extension_joins[begin + 1..end].iter().filter(|j| !**j).count();
                self.extension_bin = 25 + 12 * begin;
            }
        }
        for channel in 1..=self.full {
            if !self.extended || !self.in_extension[channel] {
                self.extension_sent[channel] = false;
                continue;
            }
            let first = !std::mem::replace(&mut self.extension_sent[channel], true);
            if first || self.out.bit(new || self.chance.one_in(2)) {
                self.chance.any(&mut self.out, 5);
                self.out.put(2, 1);
                for _ in 0..self.extension_bands {
                    let exponent = self.chance.below(5);
                    self.out.put(4, exponent);
                    self.chance.any(&mut self.out, 2);
                }
            }
        }
    }

    fn plain_coupling(&mut self, block: usize) {
        self.news[block] = self.out.bit(block == 0 || self.chance.one_in(4));
        if self.news[block] {
            self.coupled[block] = self.out.bit(self.shape.coupling && self.shape.mode > 1 && !self.chance.one_in(4));
        } else {
            self.coupled[block] = self.coupled[block - 1];
        }
        if self.news[block] {
            self.in_coupling.fill(false);
            if self.coupled[block] {
                self.members();
                self.bands(None);
            }
        }
        if self.coupled[block] {
            self.levels(block);
        }
    }

    fn members(&mut self) {
        let mut some = 0;
        for channel in 1..=self.full {
            let last = channel == self.full && some < 1;
            self.in_coupling[channel] = self.out.bit(last || !self.chance.one_in(4));
            some += usize::from(self.in_coupling[channel]);
        }
    }

    /// `end`: the band where it has to end.
    fn bands(&mut self, end: Option<usize>) {
        if self.shape.mode == 2 {
            self.phases = self.out.bit(self.chance.one_in(2));
        }
        let last = end.unwrap_or(18);
        self.begins = self.chance.below(last.min(14) as u32);
        self.out.put(4, self.begins);
        let begin = self.begins as usize;
        let end = end.unwrap_or_else(|| {
            let end = (begin + 1).max(3) + self.chance.below(18 - (begin as u32 + 1).max(3) + 1) as usize;
            self.out.put(4, end as u32 - 3);
            end
        });
        if !self.shape.enhanced || self.out.bit(self.chance.one_in(2)) {
            for band in begin + 1..end {
                self.joins[band] = self.out.bit(self.chance.one_in(2));
            }
        }
        self.bands = 1 + self.joins[begin + 1..end].iter().filter(|j| !**j).count();
        self.bins = (37 + 12 * begin, 37 + 12 * end);
    }

    fn levels(&mut self, block: usize) {
        let mut any = false;
        for channel in 1..=self.full {
            if !self.in_coupling[channel] {
                self.sent[channel] = false;
                continue;
            }
            let first = !std::mem::replace(&mut self.sent[channel], true);
            if first && self.shape.enhanced || self.out.bit(self.news[block] || self.chance.one_in(2)) {
                any = true;
                self.chance.any(&mut self.out, 1);
                self.out.put(1, 0);
                self.chance.any(&mut self.out, 8 * self.bands as u32);
            }
        }
        if self.shape.mode == 2 && self.phases && any {
            self.chance.any(&mut self.out, self.bands as u32);
        }
    }

    fn coupling(&mut self, block: usize) {
        if self.news[block] {
            self.in_coupling.fill(false);
            self.phases = false;
            if !self.coupled[block] {
                self.sent.fill(false);
                self.leaks = false;
                return;
            }
            self.out.bit(self.wide);
            if self.shape.mode == 2 {
                self.in_coupling[1..3].fill(true);
            } else {
                self.members();
            }
            if self.wide {
                self.wide_bands();
            } else {
                self.bands(self.extended.then(|| (self.extension_bin - 37) / 12));
            }
        }
        if self.coupled[block] {
            if self.wide { self.wide_levels() } else { self.levels(block) }
        }
    }

    /// Those of enhanced coupling, which can start from lower.
    fn wide_bands(&mut self) {
        // Not past where an extension can start.
        self.begins = self.chance.below(if self.extended { 4 } else { 5 });
        self.out.put(4, self.begins);
        let begin = if self.begins < 3 { self.begins * 2 } else { self.begins + 2 } as usize;
        let end = if self.extended {
            let code = self.extension_begins as usize;
            if code < 6 { code + 5 } else { code * 2 }
        } else {
            let code = self.chance.below(16);
            self.out.put(4, code);
            code as usize + 7
        };
        let mut joins: Vec<bool> = (0..22).map(|band| [9, 11, 13, 15, 16, 17, 19, 20, 21].contains(&band)).collect();
        if self.out.bit(true) {
            for join in &mut joins[(begin + 1).max(9).min(end)..end] {
                *join = self.out.bit(self.chance.one_in(2));
            }
        }
        self.bands = 1 + joins[begin + 1..end].iter().filter(|j| !**j).count();
        let bin = |band: usize| if band < 4 { 13 + 6 * band } else { 37 + 12 * (band - 4) };
        self.bins = (bin(begin), bin(end));
    }

    fn wide_levels(&mut self) {
        self.out.bit(false);
        let mut first = true;
        for channel in 1..=self.full {
            if !self.in_coupling[channel] {
                self.sent[channel] = false;
                continue;
            }
            let sent = std::mem::replace(&mut self.sent[channel], true);
            let new = !sent || self.out.bit(self.chance.one_in(2));
            let reserved = !first && (!sent || self.out.bit(self.chance.one_in(2)));
            if new {
                self.chance.any(&mut self.out, 5 * self.bands as u32);
            }
            if reserved {
                self.chance.any(&mut self.out, 9 * (self.bands as u32 - 1));
            }
            if !std::mem::take(&mut first) {
                self.chance.any(&mut self.out, 1);
            }
        }
    }

    fn rematrixed(&self, block: usize) -> u32 {
        let coupled = self.coupled[block];
        if coupled && self.wide {
            return [0, 1, 2, 3, 3, 4][self.begins.min(5) as usize];
        }
        match self.begins {
            0 if coupled => 2,
            1..3 if coupled => 3,
            _ if !coupled && self.extended && self.extension_begins < 2 => 3,
            _ => 4,
        }
    }

    fn exponents(&mut self, block: usize) {
        let first = usize::from(!self.coupled[block]);
        if !self.shape.enhanced {
            let must = self.news[block];
            for channel in first..=self.channels {
                let lfe = self.shape.lfe && channel == self.channels;
                let some = if lfe { 1 } else { 3 };
                let strategy = if must || self.chance.one_in(4) { 1 + self.chance.below(some) } else { 0 };
                self.out.put(if lfe { 1 } else { 2 }, strategy);
                self.strategies[block][channel] = strategy as u8;
            }
        }
        let strategies = self.strategies[block];
        for channel in 1..=self.full {
            if strategies[channel] == REUSE {
                continue;
            }
            self.ends[channel] = if self.in_coupling[channel] {
                self.bins.0
            } else if self.in_extension[channel] {
                self.extension_bin
            } else {
                let code = self.chance.below(61);
                self.out.put(6, code);
                73 + 3 * code as usize
            };
        }
        for channel in first..=self.channels {
            if strategies[channel] == REUSE {
                continue;
            }
            let each = 3 << (strategies[channel] - 1);
            let start = 1 + self.chance.below(6);
            self.out.put(4, start);
            let (mut value, groups) = if channel == 0 {
                (start as i32 * 2, (self.bins.1 - self.bins.0) / each)
            } else if self.shape.lfe && channel == self.channels {
                (start as i32, 2)
            } else {
                (start as i32, (self.ends[channel] + each - 4) / each)
            };
            for _ in 0..groups {
                let mut code = 0;
                for _ in 0..3 {
                    // Around 6 to 12, where there are mantissas.
                    let low = if value < 6 { 0 } else { -2 };
                    let high = if value > 12 { 0 } else { 2 };
                    let step = low + self.chance.below((high - low + 1) as u32) as i32;
                    value += step;
                    code = code * 5 + (step + 2) as u32;
                }
                self.out.put(7, code);
            }
            if channel > 0 && channel <= self.full {
                self.chance.any(&mut self.out, 2);
            }
        }
    }

    fn offsets(&mut self, block: usize) {
        let enhanced = self.shape.enhanced;
        let channels = self.channels + usize::from(self.coupled[block]);
        let must = block == 0 || self.coupled[block] && self.news[block];
        if enhanced {
            if self.offsets > 0 && (block == 0 || self.out.bit(must || self.chance.one_in(3))) {
                let coarse = self.coarse();
                self.out.put(6, coarse);
                self.fine(if self.offsets == 1 { 1 } else { channels });
            }
            if self.fast_gains && self.out.bit(self.chance.one_in(2)) {
                self.chance.any(&mut self.out, 3 * channels as u32);
            }
            if self.shape.map.is_none() {
                self.chance.maybe(&mut self.out, 10);
            }
        } else if self.out.bit(must || self.chance.one_in(3)) {
            let coarse = self.coarse();
            self.out.put(6, coarse);
            for _ in 0..channels {
                self.fine(1);
                self.chance.any(&mut self.out, 3);
            }
        }
    }

    fn coarse(&mut self) -> u32 {
        if self.loud > 5 { 6 + self.chance.below(self.loud - 5) } else { self.loud }
    }

    fn fine(&mut self, n: usize) {
        if self.loud > 0 {
            self.chance.any(&mut self.out, 4 * n as u32)
        } else {
            (0..n).for_each(|_| self.out.put(4, 0))
        }
    }

    fn deltas(&mut self) {
        let kinds: Vec<(usize, u32)> = (0..=self.full)
            .filter(|channel| *channel > 0 || self.in_coupling.contains(&true))
            .map(|channel| {
                (channel, if self.corrected[channel] { self.chance.below(3) } else { 1 + self.chance.below(2) })
            })
            .collect();
        kinds.iter().for_each(|(_, kind)| self.out.put(2, *kind));
        for (channel, _) in kinds.into_iter().filter(|(_, kind)| *kind == 1) {
            self.corrected[channel] = true;
            let first = if channel == 0 { u32::from(tables::BAND_OF[self.bins.0]) } else { 0 };
            // No more bands than there are.
            let segments = self.chance.below(4);
            let most = (50 - first) / (segments + 1);
            self.out.put(3, segments);
            for segment in 0..=segments {
                let skip = self.chance.below(most.min(31));
                let mut len = self.chance.below((most - skip).min(15) + 1);
                if segment == 0 {
                    // So that it can be told from where they count.
                    len = len.max(1);
                }
                self.out.put(5, skip);
                self.out.put(4, len);
                self.chance.any(&mut self.out, 3);
            }
        }
    }
}

/// Puts the checksums.
pub fn seal(bytes: &mut [u8], enhanced: bool) {
    let len = bytes.len();
    if !enhanced {
        // The first one is at the start of what it covers: it has to be the
        // one that leaves zero. Each of its bits adds something of its own.
        let part = (len / 2 / 2 + len / 2 / 8) * 2;
        bytes[2..4].fill(0);
        let without = checksum(&bytes[2..part]);
        let adds: Vec<u16> = (0..16)
            .map(|bit| {
                bytes[2..4].copy_from_slice(&(1u16 << bit).to_be_bytes());
                checksum(&bytes[2..part]) ^ without
            })
            .collect();
        // By elimination.
        let mut rows: Vec<(u16, u16)> = adds.iter().enumerate().map(|(i, a)| (*a, 1 << i)).collect();
        let (mut left, mut crc) = (without, 0);
        for bit in (0..16).rev() {
            let i = rows.iter().position(|(a, _)| a >> bit & 1 == 1).unwrap();
            let (add, which) = rows.swap_remove(i);
            for row in rows.iter_mut().filter(|(a, _)| a >> bit & 1 == 1) {
                *row = (row.0 ^ add, row.1 ^ which);
            }
            if left >> bit & 1 == 1 {
                left ^= add;
                crc ^= which;
            }
        }
        bytes[2..4].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(checksum(&bytes[2..part]), 0);
    }
    let crc = checksum(&bytes[2..len - 2]);
    bytes[len - 2..].copy_from_slice(&crc.to_be_bytes());
}

fn checksum(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte) << 8, |crc, _| if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 })
    })
}
