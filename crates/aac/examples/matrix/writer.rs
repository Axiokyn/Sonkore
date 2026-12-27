//! Writes what no encoder of this machine does: it takes plain AAC LC and
//! adds to its packets SBR, parametric stereo, or the prediction of Main and
//! LTP, with values by chance. What comes out is no music, but it goes
//! through every way of dividing a frame and of telling a level.

use sonkore_aac::adts;

use crate::bits::Bits;
use crate::ps::tables as ps;
use crate::sbr::bands::{Bands, Header};
use crate::sbr::tables::{self, Codes};

/// Chance that is the same each time (xorshift).
pub struct Chance(u64);

impl Chance {
    pub fn new(seed: u64) -> Chance {
        Chance(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// One of the first `count` numbers.
    pub fn below(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % count
    }

    /// Once in so many times.
    pub fn once(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }
}

#[derive(Default, Clone)]
pub struct Writer {
    bits: Vec<bool>,
}

impl Writer {
    fn from(data: &[u8]) -> Writer {
        Writer { bits: data.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 != 0)).collect() }
    }

    fn put(&mut self, value: usize, count: usize) {
        self.bits.extend((0..count).rev().map(|i| value >> i & 1 != 0));
    }

    fn one(&mut self, bit: bool) {
        self.bits.push(bit);
    }

    /// A value of a codebook; false if it has no code.
    fn code(&mut self, codes: Codes, value: i32) -> bool {
        let mut next = 0u64;
        for &(this, len) in codes.0 {
            if i32::from(this) + i32::from(codes.1) == value {
                self.put((next >> (32 - len)) as usize, usize::from(len));
                return true;
            }
            next += 1 << (32 - len);
        }
        false
    }

    fn bytes(&self) -> Vec<u8> {
        self.bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |b, (i, &x)| b | u8::from(x) << (7 - i))).collect()
    }
}

/// How the frame of a channel is divided.
#[derive(Clone)]
struct Grid {
    written: Writer,
    count: usize,
    narrow: Vec<bool>,
    noises: usize,
    end: usize,
    coarse: bool,
    /// A sudden sound is told that starts with the next frame.
    late: bool,
}

/// What was told of a channel, for the next frame.
#[derive(Clone)]
struct Voice {
    over: usize,
    levels: Vec<i32>,
    narrow: bool,
    noise: Vec<i32>,
}

/// What to write.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plan {
    pub stereo: bool,
    pub phases: bool,
    /// The levels are told from those of the frame before only when this is
    /// not the first of so many packets.
    pub group: usize,
}

/// Adds SBR to the packets of a stream of one or two channels.
pub struct High {
    chance: Chance,
    plan: Plan,
    slots: usize,
    channels: usize,
    header: Writer,
    said: Header,
    bands: Bands,
    voices: Vec<Voice>,
    coupled: bool,
    at: usize,
    ps: Stereo,
}

impl High {
    /// `rate` is the core's. The header is by chance, but a possible one.
    pub fn new(seed: u64, rate: u32, channels: usize, frame: usize, plan: Plan) -> High {
        let mut chance = Chance::new(seed);
        loop {
            let mut header = Writer::default();
            header.one(chance.once(2)); // Coarse.
            header.put(chance.below(16), 4);
            header.put(chance.below(16), 4);
            header.put(chance.below(4), 3);
            header.put(0, 2);
            let (more, limits) = (chance.once(2), chance.once(2));
            header.one(more);
            header.one(limits);
            if more {
                header.put(chance.below(4), 2);
                header.put(chance.below(2), 1);
                header.put(chance.below(4), 2);
            }
            if limits {
                header.put(chance.below(4), 2);
                header.put(chance.below(4), 2);
                header.put(chance.below(4), 2);
            }
            let said = Header::read(&mut Bits::new(&header.bytes()));
            if let Some(bands) = Bands::new(&said, 2 * rate)
                && bands.start() >= 6
                // Else FFmpeg leaves the highest bands without a gain.
                && bands.patches.iter().map(|p| p.count).sum::<usize>() == bands.width()
            {
                let voice = |_| Voice { over: 0, levels: Vec::new(), narrow: false, noise: Vec::new() };
                return High {
                    ps: Stereo::new(&mut chance, plan.phases, frame / 32),
                    chance,
                    plan,
                    slots: frame / 64,
                    channels,
                    header,
                    said,
                    bands,
                    voices: (0..channels).map(voice).collect(),
                    coupled: false,
                    at: 0,
                };
            }
        }
    }

    /// The packet with SBR for its only element.
    pub fn add(&mut self, packet: &[u8]) -> Vec<u8> {
        let fresh = self.at % self.plan.group == 0;
        self.at += 1;
        let before = (self.voices.clone(), self.coupled, self.ps.clone());
        let mut data = loop {
            let mut data = Writer::default();
            data.put(13, 4);
            data.one(fresh);
            if fresh {
                data.bits.extend(&self.header.bits);
            }
            self.write(&mut data, fresh);
            // What there is room for.
            if data.bits.len() <= 8 * 269 {
                break data;
            }
            (self.voices, self.coupled, self.ps) = before.clone();
        };
        let mut out = Writer::from(packet);
        // Without the end, `111` and zeros.
        while out.bits.pop() == Some(false) {}
        out.bits.truncate(out.bits.len() - 2);
        let count = data.bits.len().div_ceil(8);
        out.put(6, 3);
        if count < 15 {
            out.put(count, 4);
        } else {
            out.put(15, 4);
            out.put(count - 14, 8);
        }
        data.bits.resize(8 * count, false);
        out.bits.extend(&data.bits);
        out.put(7, 3);
        out.bytes()
    }

    fn write(&mut self, data: &mut Writer, fresh: bool) {
        let extra = self.chance.once(4);
        data.one(extra);
        if extra {
            data.put(0, 4 * self.channels);
        }
        let mut grids = vec![self.grid(0)];
        if self.channels == 2 {
            let coupled = self.chance.once(2) && self.voices[0].over == self.voices[1].over;
            data.one(coupled);
            data.bits.extend(&grids[0].written.bits);
            grids.push(if coupled { grids[0].clone() } else { self.grid(1) });
            if !coupled {
                data.bits.extend(&grids[1].written.bits);
            }
            // Levels and shares do not follow from one another.
            if coupled != self.coupled {
                self.voices.iter_mut().for_each(|v| v.levels.clear());
                self.voices.iter_mut().for_each(|v| v.noise.clear());
            }
            self.coupled = coupled;
        } else {
            data.bits.extend(&grids[0].written.bits);
        }
        if fresh {
            self.voices.iter_mut().for_each(|v| {
                v.levels.clear();
                v.noise.clear();
            });
        }
        let ways: Vec<(Vec<bool>, Vec<bool>)> = grids
            .iter()
            .zip(&self.voices)
            .map(|(grid, voice)| {
                let mut way = |first: bool, count: usize| -> Vec<bool> {
                    (0..count).map(|i| (i > 0 || first) && self.chance.once(2)).collect()
                };
                (way(!voice.levels.is_empty(), grid.count), way(!voice.noise.is_empty(), grid.noises))
            })
            .collect();
        for (envelope, noise) in &ways {
            data.bits.extend(envelope);
            data.bits.extend(noise);
        }
        for _ in 0..if self.coupled { 1 } else { self.channels } {
            for _ in 1..self.bands.noise.len() {
                data.put(self.chance.below(4), 2);
            }
        }
        if self.coupled {
            self.levels(data, &grids[0], &ways[0].0, 0, false);
            self.noise(data, &ways[0].1, 0, false);
            self.levels(data, &grids[1], &ways[1].0, 1, true);
            self.noise(data, &ways[1].1, 1, true);
        } else {
            (0..self.channels).for_each(|c| self.levels(data, &grids[c], &ways[c].0, c, false));
            (0..self.channels).for_each(|c| self.noise(data, &ways[c].1, c, false));
        }
        for voice in 0..self.channels {
            self.voices[voice].over = grids[voice].end - self.slots;
            // With a sound that starts with the next frame, FFmpeg forgets the
            // tones of this one. An official stream (al_sbr_cm_48_5) shows
            // that they count.
            let tones = self.chance.once(3) && !grids[voice].late;
            data.one(tones);
            for _ in 1..if tones { self.bands.envelope[1].len() } else { 0 } {
                data.one(self.chance.once(6));
            }
        }
        data.one(self.plan.stereo);
        if self.plan.stereo {
            let mut more = Writer::default();
            more.put(2, 2);
            self.ps.write(&mut more, &mut self.chance, fresh);
            let count = more.bits.len().div_ceil(8);
            more.bits.resize(8 * count, false);
            data.put(count.min(15), 4);
            if count >= 15 {
                data.put(count - 15, 8);
            }
            data.bits.extend(&more.bits);
        }
    }

    /// A way of dividing the frame that starts where the last one ended.
    fn grid(&mut self, voice: usize) -> Grid {
        let chance = &mut self.chance;
        let over = self.voices[voice].over;
        loop {
            let mut out = Writer::default();
            let class = if over > 0 { 2 + chance.below(2) } else { chance.below(4) };
            out.put(class, 2);
            if class == 0 {
                let power = chance.below(3);
                out.put(power, 2);
                let narrow = chance.once(2);
                out.one(narrow);
                let count = 1 << power;
                return Grid {
                    written: out,
                    count,
                    narrow: vec![narrow; count],
                    noises: count.min(2),
                    end: self.slots,
                    coarse: self.said.coarse && count > 1,
                    late: false,
                };
            }
            let (from_start, from_end) = (class & 2 != 0, class & 1 != 0);
            let mut end = self.slots;
            if from_start {
                out.put(over, 2);
            }
            if from_end {
                let more = chance.below(4);
                out.put(more, 2);
                end += more;
            }
            let first = if from_start { chance.below(4) } else { 0 };
            let last = if from_end { chance.below(4) } else { 0 };
            if from_start {
                out.put(first, 2);
            }
            if from_end {
                out.put(last, 2);
            }
            let count = first + last + 1;
            if count > if class == 3 { 5 } else { 4 } {
                continue;
            }
            let steps: Vec<usize> = (0..first + last).map(|_| chance.below(4)).collect();
            if over + steps.iter().map(|s| 2 * s + 2).sum::<usize>() >= end {
                continue;
            }
            steps.iter().for_each(|&s| out.put(s, 2));
            let pointer = chance.below(count + 2);
            let room = [1, 2, 2, 3, 3][count - 1];
            if pointer >= 1 << room {
                continue;
            }
            out.put(pointer, room);
            let mut narrow: Vec<bool> = (0..count).map(|_| chance.once(2)).collect();
            out.bits.extend(&narrow);
            if !from_start {
                narrow.reverse();
            }
            let late = pointer == if class == 2 { count + 1 } else { 1 };
            return Grid { written: out, count, narrow, noises: count.min(2), end, coarse: self.said.coarse, late };
        }
    }

    /// The levels of a channel's envelopes, or how a pair shares them.
    fn levels(&mut self, data: &mut Writer, grid: &Grid, by_time: &[bool], voice: usize, balance: bool) {
        let odd = (self.bands.envelope[1].len() - 1) % 2;
        let books = [
            [[tables::ENV_FREQ_15, tables::ENV_TIME_15], [tables::BAL_FREQ_15, tables::BAL_TIME_15]],
            [[tables::ENV_FREQ_30, tables::ENV_TIME_30], [tables::BAL_FREQ_30, tables::BAL_TIME_30]],
        ][usize::from(grid.coarse)][usize::from(balance)];
        let (step, fine) = (1 + i32::from(balance), if grid.coarse { 1 } else { 2 });
        for (&by_time, &narrow) in by_time.iter().zip(&grid.narrow) {
            let count = self.bands.envelope[usize::from(narrow)].len() - 1;
            let mut told: Vec<i32> = Vec::new();
            let loud = 10 + self.chance.below(8) as i32;
            for band in 0..count {
                let voice = &self.voices[voice];
                let before = match (by_time, band) {
                    (true, _) => {
                        voice.levels[match (voice.narrow, narrow) {
                            (false, true) => (band + odd) / 2,
                            (true, false) => (2 * band).saturating_sub(odd),
                            _ => band,
                        }]
                    }
                    (false, 0) => 0,
                    (false, _) => told[band - 1],
                };
                let wanted = if balance {
                    2 * self.chance.below(12 * fine as usize + 1) as i32
                } else {
                    fine * (loud - (8 * band / count) as i32) + self.chance.below(4) as i32
                };
                if !by_time && band == 0 {
                    data.put((wanted / step) as usize, 7 - usize::from(grid.coarse) - usize::from(balance));
                    told.push(wanted / step * step);
                    continue;
                }
                let mut change = (wanted - before) / step;
                while !data.code(books[usize::from(by_time)], change) {
                    change -= change.signum();
                }
                told.push(before + step * change);
            }
            self.voices[voice].levels = told;
            self.voices[voice].narrow = narrow;
        }
    }

    fn noise(&mut self, data: &mut Writer, by_time: &[bool], voice: usize, balance: bool) {
        let books = if balance {
            [tables::BAL_FREQ_30, tables::NOISE_BAL_TIME]
        } else {
            [tables::ENV_FREQ_30, tables::NOISE_TIME]
        };
        let step = 1 + i32::from(balance);
        for &by_time in by_time {
            let mut told: Vec<i32> = Vec::new();
            for band in 0..self.bands.noise.len() - 1 {
                let wanted = step * self.chance.below(if balance { 13 } else { 25 }) as i32;
                if !by_time && band == 0 {
                    data.put((wanted / step) as usize, 5);
                    told.push(wanted);
                    continue;
                }
                let before = if by_time { self.voices[voice].noise[band] } else { told[band - 1] };
                let mut change = (wanted - before) / step;
                while !data.code(books[usize::from(by_time)], change) {
                    change -= change.signum();
                }
                told.push(before + step * change);
            }
            self.voices[voice].noise = told;
        }
    }
}

/// Parametric stereo.
#[derive(Clone)]
struct Stereo {
    /// How many bands the shares, the likeness and the phases come in.
    modes: [usize; 2],
    phases: bool,
    slots: usize,
    last: [Vec<i32>; 4],
}

impl Stereo {
    fn new(chance: &mut Chance, phases: bool, slots: usize) -> Stereo {
        Stereo { modes: [chance.below(6), chance.below(6)], phases, slots, last: Default::default() }
    }

    fn write(&mut self, data: &mut Writer, chance: &mut Chance, fresh: bool) {
        data.one(fresh);
        if fresh {
            for mode in self.modes {
                data.one(true);
                data.put(mode, 3);
            }
            data.one(self.phases);
            self.last = Default::default();
        }
        let free = chance.once(2);
        data.one(free);
        let mut count = [0, 1, 2, 4][chance.below(4)];
        if fresh {
            count = count.max(1);
        }
        if free {
            count = count.max(1);
            data.put(count - 1, 2);
            let mut edge = 0;
            for left in (1..=count).rev() {
                edge += 1 + chance.below((self.slots - edge - left) / left + 1);
                data.put(edge - 1, 5);
            }
        } else {
            data.put([0, 1, 2, 0, 3][count], 2);
        }
        let fine = self.modes[0] >= 3;
        let most = if fine { 15 } else { 7 };
        let shares = if fine { [ps::IID_FREQ_FINE, ps::IID_TIME_FINE] } else { [ps::IID_FREQ, ps::IID_TIME] };
        let bands = |mode: usize| [10, 20, 34][mode % 3];
        for _ in 0..count {
            self.values(data, chance, 0, bands(self.modes[0]), shares, (-most, most));
        }
        for _ in 0..count {
            self.values(data, chance, 1, bands(self.modes[1]), [ps::ICC_FREQ, ps::ICC_TIME], (0, 7));
        }
        if self.phases {
            let mut more = Writer::default();
            more.put(0, 2);
            more.one(true);
            let bands = [5, 11, 17][self.modes[0] % 3];
            for _ in 0..count {
                self.values(&mut more, chance, 2, bands, [ps::IPD_FREQ, ps::IPD_TIME], (0, 7));
                self.values(&mut more, chance, 3, bands, [ps::OPD_FREQ, ps::OPD_TIME], (0, 7));
            }
            more.one(false);
            let count = more.bits.len().div_ceil(8);
            more.bits.resize(8 * count, false);
            data.put(count.min(15), 4);
            if count >= 15 {
                data.put(count - 15, 8);
            }
            data.bits.extend(&more.bits);
        }
    }

    fn values(
        &mut self,
        data: &mut Writer,
        chance: &mut Chance,
        kind: usize,
        bands: usize,
        books: [Codes; 2],
        (least, most): (i32, i32),
    ) {
        let last = &mut self.last[kind];
        let by_time = !last.is_empty() && chance.once(2);
        last.resize(bands, 0);
        data.one(by_time);
        let mut before = 0;
        let middle = least + chance.below((most - least) as usize + 1) as i32;
        for value in last {
            let old = if by_time { *value } else { before };
            let wanted = (middle + chance.below(5) as i32 - 2).clamp(least, most);
            let mut change = wanted - old;
            if kind >= 2 {
                change = change.rem_euclid(8);
            }
            while !data.code(books[usize::from(by_time)], change) {
                change -= change.signum();
            }
            *value = old + change;
            if kind >= 2 {
                *value &= 7;
            }
            before = *value;
        }
    }
}

/// Turns on the prediction of Main (`profile` 0) or LTP (3) in some of the
/// long frames of a stream with one element. `bands` are those that Main can
/// predict.
pub fn predict(packet: &[u8], profile: u8, bands: usize, chance: &mut Chance) -> Vec<u8> {
    let mut old = Writer::from(packet);
    while old.bits.last() == Some(&false) {
        old.bits.pop();
    }
    let get = |at: usize, count: usize| old.bits[at..at + count].iter().fold(0, |v, &b| v << 1 | usize::from(b));
    let pair = match get(0, 3) {
        0 => false,
        1 => true,
        _ => return packet.to_vec(),
    };
    if pair && get(7, 1) == 0 {
        return packet.to_vec();
    }
    let info = if pair { 8 } else { 15 };
    if get(info + 1, 2) == 2 || chance.once(4) {
        return packet.to_vec();
    }
    let count = get(info + 4, 6);
    let flag = info + 10;
    let mut new = Writer { bits: old.bits[..flag].to_vec() };
    new.one(true);
    if profile == 0 {
        let reset = chance.once(4);
        new.one(reset);
        if reset {
            new.put(1 + chance.below(30), 5);
        }
        (0..count.min(bands)).for_each(|_| new.one(chance.once(2)));
    } else {
        for _ in 0..1 + usize::from(pair) {
            let on = !chance.once(4);
            new.one(on);
            if on {
                new.put(chance.below(2048), 11);
                new.put(chance.below(4), 3);
                (0..count.min(40)).for_each(|_| new.one(chance.once(2)));
            }
        }
    }
    new.bits.extend(&old.bits[flag + 1..]);
    new.bytes()
}

/// An ADTS file out of packets. `config` is that of the plain stream.
pub fn file(packets: &[Vec<u8>], config: &[u8], profile: u8) -> Vec<u8> {
    let config = usize::from(config[0]) << 8 | usize::from(config[1]);
    let mut out = Vec::new();
    for packet in packets {
        let mut head = Writer::default();
        head.put(0xFFF1, 16);
        head.put(usize::from(profile), 2);
        head.put(config >> 7 & 15, 4);
        head.put(0, 1);
        head.put(config >> 3 & 15, 3);
        head.put(0, 4);
        head.put(packet.len() + adts::HEADER, 13);
        head.put(0x7FF, 11);
        head.put(0, 2);
        out.extend(head.bytes());
        out.extend(packet);
    }
    out
}
