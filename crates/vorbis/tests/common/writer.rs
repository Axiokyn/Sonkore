//! Writes streams that use all the format has, with numbers from the dice:
//! what no encoder does, and the decoder must understand anyway.

use super::ogg::Stream;
use super::signal::random;

pub struct Dice(pub u64);

impl Dice {
    /// Less than `count`.
    pub fn roll(&mut self, count: usize) -> usize {
        (random(&mut self.0) % count as u64) as usize
    }

    pub fn within(&mut self, from: usize, to: usize) -> usize {
        from + self.roll(to - from + 1)
    }
}

#[derive(Default)]
pub struct Bits {
    pub bytes: Vec<u8>,
    count: usize,
}

impl Bits {
    pub fn put(&mut self, value: usize, size: usize) {
        assert!(size == 64 || value >> size == 0, "{value} in {size} bits");
        for i in 0..size {
            if self.count % 8 == 0 {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i & 1) as u8) << (self.count % 8);
            self.count += 1;
        }
    }
}

fn length(n: usize) -> usize {
    (usize::BITS - n.leading_zeros()) as usize
}

/// Which decoder has to understand them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum For {
    /// FFmpeg's own lacks some things, and understands others in its way.
    Ffmpeg,
    Libvorbis,
}

struct Book {
    dimensions: usize,
    /// The bits of each entry's code, in the order they are written; none if
    /// it isn't used.
    codes: Vec<Vec<bool>>,
    header: Bits,
}

/// The format's floating point.
fn float(x: f64) -> usize {
    if x == 0.0 {
        return 0;
    }
    let exponent = x.abs().log2().floor() as i32 - 20;
    let number = (x.abs() * f64::from(-exponent).exp2()).round() as usize;
    number.min(0x1F_FFFF) | ((exponent + 788) as usize) << 21 | usize::from(x < 0.0) << 31
}

/// Vectors of numbers from `low` to `high`, each one added or not to the one
/// before.
struct Vectors {
    low: f64,
    high: f64,
    sequence: bool,
}

impl Book {
    fn new(dice: &mut Dice, dimensions: usize, entries: usize, vectors: Option<Vectors>, reader: For) -> Book {
        // A tree that grows from any leaf, or always from one of the last.
        let mut lengths = vec![0usize];
        let deep = dice.roll(3) == 0;
        let (ordered, sparse) = [(true, false), (false, true), (false, false)][dice.roll(3)];
        let used = if sparse { dice.within(2, entries) } else { entries };
        while lengths.len() < used {
            let last = if deep && dice.roll(8) > 0 { 2.min(lengths.len()) } else { lengths.len() };
            let leaf = lengths.len() - 1 - dice.roll(last);
            if lengths[leaf] < 32 {
                lengths[leaf] += 1;
                lengths.insert(leaf, lengths[leaf]);
            }
        }
        if ordered {
            lengths.sort_unstable();
        } else {
            lengths.resize(entries, 0);
            for i in 0..lengths.len() {
                lengths.swap(i, dice.roll(entries));
            }
        }
        let mut free = vec![Vec::new()];
        let codes = lengths.iter().map(|&length| {
            if length == 0 {
                return Vec::new();
            }
            // The free branches are from left to right.
            let first = free.iter().position(|branch: &Vec<bool>| branch.len() <= length).unwrap();
            let mut code = free.remove(first);
            while code.len() < length {
                let mut right = code.clone();
                right.push(true);
                free.insert(first, right);
                code.push(false);
            }
            code
        });
        let codes = codes.collect();
        let mut header = Bits::default();
        header.put(0x564342, 24);
        header.put(dimensions, 16);
        header.put(entries, 24);
        header.put(ordered.into(), 1);
        if ordered {
            header.put(lengths[0] - 1, 5);
            let (mut done, mut now) = (0, lengths[0]);
            while done < entries {
                let count = lengths.iter().filter(|&&length| length == now).count();
                header.put(count, length(entries - done));
                done += count;
                now += 1;
            }
        } else {
            header.put(sparse.into(), 1);
            for length in lengths {
                header.put((sparse && length > 0).into(), sparse.into());
                header.put(length.saturating_sub(1), if length > 0 { 5 } else { 0 });
            }
        }
        let Some(Vectors { low, high, sequence }) = vectors else {
            header.put(0, 4);
            return Book { dimensions, codes, header };
        };
        let explicit = reader == For::Libvorbis && dice.roll(2) == 0;
        header.put(if explicit { 2 } else { 1 }, 4);
        let count = if explicit {
            entries * dimensions
        } else {
            (1..).take_while(|n: &usize| n.pow(dimensions as u32) <= entries).last().unwrap()
        };
        let size = dice.within(3, 12);
        header.put(float(low), 32);
        // Exact numbers if those are: which of two channels is louder can't
        // depend on how each decoder rounds.
        header.put(float((high - low) / (1 << size) as f64), 32);
        header.put(size - 1, 4);
        header.put(sequence.into(), 1);
        (0..count).for_each(|_| header.put(dice.roll(1 << size), size));
        Book { dimensions, codes, header }
    }
}

enum Floor {
    Zero { order: usize, bits: usize, books: Vec<usize> },
    One { range: usize, groups: Vec<Class> },
}

#[derive(Clone)]
struct Class {
    count: usize,
    bits: usize,
    chooser: usize,
    books: Vec<Option<usize>>,
}

struct Mapping {
    /// The floor of each channel.
    floors: Vec<usize>,
    /// How many bytes its residues need at most.
    residue: usize,
    /// A channel can't be left out.
    all: bool,
}

pub struct Writer {
    channels: usize,
    blocks: [usize; 2],
    reader: For,
    books: Vec<Book>,
    floors: Vec<Floor>,
    residues: usize,
    mappings: Vec<Mapping>,
    /// Whether each one is of long blocks, and its mapping.
    modes: Vec<(bool, usize)>,
    /// The parts of the setup.
    said: [Bits; 3],
}

/// A stream with everything from the dice, always the same for each seed.
pub fn stream(seed: u64, count: usize, reader: For) -> Stream {
    let mut dice = Dice(seed * 7919 + 1);
    let (a, b) = (dice.within(6, 13), dice.within(6, 13));
    let channels = dice.within(1, 8);
    let writer = Writer::new(&mut dice, channels, [1 << a.min(b), 1 << a.max(b)], reader);
    let mut packets = writer.headers(48000);
    packets.extend(writer.packets(&mut dice, count));
    Stream { packets, ..Stream::default() }
}

impl Writer {
    pub fn new(dice: &mut Dice, channels: usize, blocks: [usize; 2], reader: For) -> Writer {
        let mut writer = Writer {
            channels,
            blocks,
            reader,
            books: Vec::new(),
            floors: Vec::new(),
            residues: 0,
            mappings: Vec::new(),
            modes: Vec::new(),
            said: Default::default(),
        };
        let most = dice.within(20, 100);
        // There can't be more than 256 books, and the last ones may be many.
        while writer.books.len() < most {
            for long in [false, true] {
                writer.mapping(dice, blocks[usize::from(long)] / 2);
                writer.modes.push((long, writer.mappings.len() - 1));
            }
        }
        // Not always as many as a power of two.
        if dice.roll(2) == 0 {
            writer.modes.push(writer.modes[0]);
        }
        writer
    }

    fn book(&mut self, dice: &mut Dice, dimensions: usize, entries: usize, vectors: Option<Vectors>) -> usize {
        self.books.push(Book::new(dice, dimensions, entries, vectors, self.reader));
        self.books.len() - 1
    }

    /// One for blocks of `n` frequencies.
    fn mapping(&mut self, dice: &mut Dice, n: usize) {
        let channels = self.channels;
        let parts = dice.within(1, 3);
        let mux: Vec<usize> = (0..channels).map(|_| dice.roll(parts)).collect();
        let mut uses = Vec::new();
        let mut residue = 0;
        for part in 0..parts {
            // That of libvorbis isn't precise enough to compare with.
            if self.reader == For::Ffmpeg && dice.roll(3) == 0 {
                self.floor0(dice)
            } else {
                self.floor1(dice, n)
            }
            let count = mux.iter().filter(|&&of| of == part).count().max(1);
            residue += self.residue(dice, n, count);
            uses.push((self.floors.len() - 1, self.residues - 1));
        }
        // FFmpeg takes the steps in the other order to see what channels are
        // empty: it only matters if one is in two of them.
        let mut steps = Vec::new();
        let chained = channels > 2 && dice.roll(2) == 0;
        if chained {
            for _ in 0..dice.within(1, 4) {
                let first = dice.roll(channels);
                steps.push((first, (first + dice.within(1, channels - 1)) % channels));
            }
        } else if channels > 1 && dice.roll(4) > 0 {
            steps.extend(
                (0..channels / 2).map(|i| if dice.roll(2) == 0 { (2 * i, 2 * i + 1) } else { (2 * i + 1, 2 * i) }),
            );
        }
        let said = &mut self.said[2];
        said.put(0, 16);
        said.put((parts > 1).into(), 1);
        said.put(parts - 1, if parts > 1 { 4 } else { 0 });
        said.put((!steps.is_empty()).into(), 1);
        if !steps.is_empty() {
            said.put(steps.len() - 1, 8);
            for (magnitude, angle) in steps {
                said.put(magnitude, length(channels - 1));
                said.put(angle, length(channels - 1));
            }
        }
        said.put(0, 2);
        if parts > 1 {
            mux.iter().for_each(|&part| said.put(part, 4));
        }
        for &(floor, residue) in &uses {
            said.put(0, 8);
            said.put(floor, 8);
            said.put(residue, 8);
        }
        let floors = mux.iter().map(|&part| uses[part].0).collect();
        self.mappings.push(Mapping { floors, residue, all: chained && self.reader == For::Ffmpeg });
    }

    fn floor0(&mut self, dice: &mut Dice) {
        // With more of them the peaks are so sharp that the single precision
        // of FFmpeg says little.
        let order = dice.within(1, 12);
        let (rate, places, bits, offset) =
            (dice.within(4000, 48000), dice.within(16, 1024), dice.within(4, 63), dice.within(20, 60));
        // The pairs go up from 0 to half a turn, more or less.
        let step = std::f64::consts::PI / (order + 1) as f64;
        let books: Vec<usize> = (0..dice.within(1, 3))
            .map(|_| {
                let vectors = Vectors { low: 0.9 * step, high: 1.1 * step, sequence: true };
                let (dimensions, entries) = (dice.within(1, 4), dice.within(2, 100));
                self.book(dice, dimensions, entries, Some(vectors))
            })
            .collect();
        let said = &mut self.said[0];
        for (value, size) in
            [(0, 16), (order, 8), (rate, 16), (places, 16), (bits, 6), (offset, 8), (books.len() - 1, 4)]
        {
            said.put(value, size);
        }
        books.iter().for_each(|&book| said.put(book, 8));
        self.floors.push(Floor::Zero { order, bits, books });
    }

    fn floor1(&mut self, dice: &mut Dice, n: usize) {
        let multiplier = dice.within(1, 4);
        let range = [256, 128, 86, 64][multiplier - 1];
        let own = [0; 3].map(|_| {
            let entries = dice.within(2, range);
            self.book(dice, 1, entries, None)
        });
        let mut classes = Vec::new();
        for _ in 0..dice.within(1, 4) {
            let bits = dice.roll(4);
            let count = dice.within(1, if bits > 0 { 8 / bits } else { 8 });
            let entries = dice.within(2, (1 << (bits * count)).max(2));
            let chooser = if bits > 0 { self.book(dice, count, entries, None) } else { 0 };
            let books = (0..1 << bits).map(|_| (dice.roll(5) > 0).then(|| own[dice.roll(own.len())]));
            classes.push(Class { count, bits, chooser, books: books.collect() });
        }
        let highest = (length(n) - 1).min(12);
        let size = if self.reader == For::Libvorbis { dice.within(4, 12) } else { highest };
        let mut list: Vec<usize> = (0..dice.roll(12)).map(|_| dice.roll(classes.len())).collect();
        // The points must fit.
        let count = |list: &[usize]| list.iter().map(|&class| classes[class].count).sum::<usize>();
        while count(&list) > 63.min((1 << size) - 1) {
            list.pop();
        }
        let mut places: Vec<usize> = (1..1 << size).collect();
        for i in 0..count(&list) {
            let other = i + dice.roll(places.len() - i);
            places.swap(i, other);
        }
        places.truncate(count(&list));
        let said = &mut self.said[0];
        said.put(1, 16);
        said.put(list.len(), 5);
        list.iter().for_each(|&class| said.put(class, 4));
        for class in &classes[..list.iter().max().map_or(0, |highest| highest + 1)] {
            said.put(class.count - 1, 3);
            said.put(class.bits, 2);
            said.put(class.chooser, if class.bits > 0 { 8 } else { 0 });
            class.books.iter().for_each(|book| said.put(book.map_or(0, |book| book + 1), 8));
        }
        said.put(multiplier - 1, 2);
        said.put(size, 4);
        places.iter().for_each(|&place| said.put(place, size));
        self.floors.push(Floor::One { range, groups: list.iter().map(|&class| classes[class].clone()).collect() });
    }

    /// One for parts of `channels`; how many bytes it takes at most.
    fn residue(&mut self, dice: &mut Dice, n: usize, channels: usize) -> usize {
        let kind = dice.roll(3);
        let whole = if kind == 2 { n * channels } else { n };
        let dimensions = [[1, 2, 4], [2, 8, 4], [3, 1, 6], [5, 1, 5]][dice.roll(4)];
        let unit = dimensions.iter().copied().max().unwrap();
        let mut size = (unit * dice.within(1, 6)).min(whole / unit * unit);
        let mut begin = if dice.roll(2) == 0 { 0 } else { dice.roll(whole / 4) };
        if self.reader == For::Libvorbis {
            if dice.roll(2) == 0 {
                // The last vector of each partition is cut.
                size += 1;
            }
            if kind == 2 {
                // It starts each partition in the first channel, always.
                size = size.next_multiple_of(channels);
                begin -= begin % channels;
            }
        }
        let mut end = begin + dice.within(1, ((whole - begin) / size).max(1)) * size;
        if self.reader == For::Ffmpeg {
            while end > whole {
                end -= size;
            }
        }
        let classes = dice.within(2, 5);
        let group = dice.within(1, 3);
        let chooser = self.book(dice, group, classes.pow(group as u32), None);
        let level = 1.0 / f64::from(1 << (length(n) / 2 + dice.roll(3)));
        let mut books = Vec::new();
        let mut cascades = Vec::new();
        for class in 0..classes {
            // Each of the eight passes in some, but only a few in each. With
            // none at all, FFmpeg reads the classes and libvorbis doesn't.
            let least = usize::from(class == 0 && self.reader == For::Ffmpeg);
            let cascade = (0..dice.within(least, 3)).fold(0, |cascade, _| cascade | 1 << dice.roll(8));
            cascades.push(cascade);
            for pass in 0..8 {
                if cascade >> pass & 1 != 0 {
                    let vectors = Vectors { low: -level, high: level, sequence: dice.roll(5) == 0 };
                    let (dimensions, entries) = (dimensions[dice.roll(3)], dice.within(2, 300));
                    books.push(self.book(dice, dimensions, entries, Some(vectors)));
                }
            }
        }
        let longest = books.iter().chain([&chooser]).flat_map(|&book| &self.books[book].codes).map(Vec::len).max();
        let said = &mut self.said[1];
        for (value, bits) in [(kind, 16), (begin, 24), (end, 24), (size - 1, 24), (classes - 1, 6), (chooser, 8)] {
            said.put(value, bits);
        }
        for cascade in cascades {
            said.put(cascade & 7, 3);
            said.put((cascade > 7).into(), 1);
            said.put(cascade >> 3, if cascade > 7 { 5 } else { 0 });
        }
        books.iter().for_each(|&book| said.put(book, 8));
        self.residues += 1;
        // In general it is much less.
        n * channels * longest.unwrap().min(12) * 4 / 8 + 100
    }

    /// The identification, a comment and the setup.
    pub fn headers(&self, rate: u32) -> Vec<Vec<u8>> {
        let start = |kind: u8| {
            let mut bits = Bits::default();
            bits.put(kind.into(), 8);
            b"vorbis".iter().for_each(|&letter| bits.put(letter.into(), 8));
            bits
        };
        let mut first = start(1);
        for (value, size) in [
            (0, 32),
            (self.channels, 8),
            (rate as usize, 32),
            (0, 32),
            (0, 32),
            (0, 32),
            (length(self.blocks[0]) - 1, 4),
            (length(self.blocks[1]) - 1, 4),
            (1, 1),
        ] {
            first.put(value, size);
        }
        let mut comment = start(3);
        comment.put(0, 32);
        comment.put(0, 32);
        comment.put(1, 1);
        let mut setup = start(5);
        let add = |setup: &mut Bits, more: &Bits| {
            (0..more.count).for_each(|i| setup.put((more.bytes[i / 8] >> (i % 8) & 1).into(), 1));
        };
        setup.put(self.books.len() - 1, 8);
        self.books.iter().for_each(|book| add(&mut setup, &book.header));
        setup.put(0, 6 + 16);
        for (count, said) in [self.floors.len(), self.residues, self.mappings.len()].into_iter().zip(&self.said) {
            setup.put(count - 1, 6);
            add(&mut setup, said);
        }
        setup.put(self.modes.len() - 1, 6);
        for &(long, mapping) in &self.modes {
            setup.put(long.into(), 1);
            setup.put(0, 32);
            setup.put(mapping, 8);
        }
        setup.put(1, 1);
        vec![first.bytes, comment.bytes, setup.bytes]
    }

    fn entry(&self, dice: &mut Dice, book: usize, packet: &mut Bits) -> usize {
        let codes = &self.books[book].codes;
        let from = dice.roll(codes.len());
        let entry = (0..codes.len()).map(|i| (from + i) % codes.len()).find(|&entry| !codes[entry].is_empty()).unwrap();
        codes[entry].iter().for_each(|&bit| packet.put(bit.into(), 1));
        entry
    }

    pub fn packets(&self, dice: &mut Dice, count: usize) -> Vec<Vec<u8>> {
        let modes: Vec<usize> = (0..=count).map(|_| dice.roll(self.modes.len())).collect();
        let long = |i: usize| self.modes[modes[i]].0;
        (0..count)
            .map(|i| {
                let mut packet = Bits::default();
                packet.put(0, 1);
                packet.put(modes[i], length(self.modes.len() - 1));
                if long(i) {
                    packet.put(long(i.saturating_sub(1)).into(), 1);
                    packet.put(long(i + 1).into(), 1);
                }
                let mapping = &self.mappings[self.modes[modes[i]].1];
                for &floor in &mapping.floors {
                    self.envelope(dice, &self.floors[floor], mapping.all, &mut packet);
                }
                (0..mapping.residue).for_each(|_| packet.put(dice.roll(256), 8));
                packet.bytes
            })
            .collect()
    }

    fn envelope(&self, dice: &mut Dice, floor: &Floor, all: bool, packet: &mut Bits) {
        let empty = !all && dice.roll(5) == 0;
        match floor {
            &Floor::Zero { order, bits, ref books } => {
                if empty {
                    return packet.put(0, bits);
                }
                packet.put(1 + dice.roll((1 << bits) / 8), bits);
                let book = dice.roll(books.len());
                packet.put(book, length(books.len()));
                let mut count = 0;
                while count < order {
                    self.entry(dice, books[book], packet);
                    count += self.books[books[book]].dimensions;
                }
            }
            &Floor::One { range, ref groups } => {
                packet.put((!empty).into(), 1);
                if empty {
                    return;
                }
                packet.put(dice.roll(range), length(range - 1));
                packet.put(dice.roll(range), length(range - 1));
                for class in groups {
                    let mut choice = if class.bits > 0 { self.entry(dice, class.chooser, packet) } else { 0 };
                    for _ in 0..class.count {
                        if let Some(book) = class.books[choice % (1 << class.bits)] {
                            self.entry(dice, book, packet);
                        }
                        choice >>= class.bits;
                    }
                }
            }
        }
    }
}
