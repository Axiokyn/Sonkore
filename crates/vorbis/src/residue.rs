//! What is left of the frequencies once divided by their envelope: vectors of
//! some codebooks, added up in passes, partition by partition.

use crate::bits::Bits;
use crate::book::{Allowance, Book};
use crate::{Error, invalid};

pub struct Residue {
    kind: Kind,
    begin: usize,
    end: usize,
    /// Numbers in each partition.
    size: usize,
    /// The book each class of partition uses in each pass, if any.
    classes: Vec<[Option<usize>; 8]>,
    /// Each of its entries says the classes of as many partitions as it has
    /// dimensions, and this is how many of them mean something.
    chooser: usize,
    words: usize,
    /// Up to the last one that any class uses. If there are none the classes
    /// aren't in the packet either: the specification doesn't say so, but
    /// libvorbis neither writes nor reads them.
    passes: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The numbers of a vector are spread over the partition.
    Spread,
    /// They go together.
    Together,
    /// The same, and the channels go in turns as if they were only one.
    Turns,
}

/// What is needed while reading.
#[derive(Default)]
pub struct Work {
    classes: Vec<u8>,
    turns: Vec<f64>,
}

impl Residue {
    pub fn parse(bits: &mut Bits, books: &mut [Book], allowance: &mut Allowance) -> Result<Residue, Error> {
        let kind = match bits.need(16)? {
            0 => Kind::Spread,
            1 => Kind::Together,
            2 => Kind::Turns,
            _ => return invalid("a kind of residue that doesn't exist"),
        };
        let begin = bits.need(24)? as usize;
        let end = bits.need(24)? as usize;
        let size = bits.need(24)? as usize + 1;
        let count = bits.need(6)? as usize + 1;
        let chooser = bits.need(8)? as usize;
        let mut cascades = Vec::new();
        for _ in 0..count {
            let low = bits.need(3)?;
            cascades.push(low | if bits.flag()? { bits.need(5)? << 3 } else { 0 });
        }
        let mut classes = Vec::new();
        for cascade in &cascades {
            let mut passes = [None; 8];
            for (pass, book) in passes.iter_mut().enumerate() {
                if cascade >> pass & 1 != 0 {
                    let number = bits.need(8)? as usize;
                    books.get_mut(number).ok_or(Error::Invalid("a codebook that isn't there"))?.unpack(allowance)?;
                    *book = Some(number);
                }
            }
            classes.push(passes);
        }
        let Some(book) = books.get(chooser) else { return invalid("a codebook that isn't there") };
        let mut words = 1;
        for _ in 0..if count > 1 { book.dimensions } else { 0 } {
            words *= count;
            if words > book.entries {
                return invalid("a codebook too small for the classes");
            }
        }
        if book.dimensions == 0 || words > book.entries {
            return invalid("a codebook too small for the classes");
        }
        let passes = cascades.iter().map(|&cascade| crate::bits::length(cascade as usize)).max().unwrap_or(0) as usize;
        Ok(Residue { kind, begin, end, size, classes, chooser, words, passes })
    }

    /// Adds it to the first `n` frequencies of the channels of `list`, that
    /// must be 0. A packet that ends before is right: there is no more.
    pub fn read(
        &self,
        bits: &mut Bits,
        books: &[Book],
        (list, used): (&[usize], &[bool]),
        (spectra, n): (&mut [Vec<f64>], usize),
        work: &mut Work,
    ) {
        let Work { classes, turns } = work;
        // How many of the list have something: they take the places of the rest.
        let targets = || list.iter().copied().filter(|&channel| used[channel]);
        let count = targets().count();
        if count == 0 {
            return;
        }
        if self.kind == Kind::Turns {
            turns.clear();
            turns.resize(n * list.len(), 0.0);
            self.run(bits, books, classes, 1, turns.len(), |book, bits, _, from, to| {
                together(book, bits, &mut turns[from..to])
            });
            for (i, &channel) in list.iter().enumerate() {
                let turns = turns.iter().skip(i).step_by(list.len());
                spectra[channel][..n].iter_mut().zip(turns).for_each(|(x, turn)| *x = *turn);
            }
            return;
        }
        let mut places = [0; 256];
        places.iter_mut().zip(targets()).for_each(|(place, channel)| *place = channel);
        self.run(bits, books, classes, count, n, |book, bits, i, from, to| {
            let out = &mut spectra[places[i]][from..to];
            if self.kind == Kind::Spread { spread(book, bits, out) } else { together(book, bits, out) }
        });
    }

    /// Calls `add` for each partition of `count` vectors of `n` numbers, with
    /// its place, until the packet ends.
    #[inline(always)]
    fn run(
        &self,
        bits: &mut Bits,
        books: &[Book],
        classes: &mut Vec<u8>,
        count: usize,
        n: usize,
        mut add: impl FnMut(&Book, &mut Bits, usize, usize, usize) -> Option<()>,
    ) -> Option<()> {
        let partitions = self.end.min(n).checked_sub(self.begin)? / self.size;
        let chooser = &books[self.chooser];
        classes.clear();
        classes.resize(partitions * count, 0);
        for pass in 0..self.passes {
            for first in (0..partitions).step_by(chooser.dimensions) {
                let group = first..partitions.min(first + chooser.dimensions);
                if pass == 0 {
                    for i in 0..count {
                        let word = chooser.read(bits).filter(|&word| word < self.words)?;
                        self.digits(word, chooser.dimensions, |place, class| {
                            if first + place < partitions {
                                classes[(first + place) * count + i] = class;
                            }
                        });
                    }
                }
                for partition in group {
                    let from = self.begin + partition * self.size;
                    for i in 0..count {
                        let class = classes[partition * count + i];
                        if let Some(book) = self.classes[usize::from(class)][pass] {
                            add(&books[book], bits, i, from, from + self.size)?;
                        }
                    }
                }
            }
        }
        Some(())
    }

    /// The classes a word stands for: its digits, the first one highest.
    #[inline(always)]
    fn digits(&self, mut word: usize, count: usize, mut set: impl FnMut(usize, u8)) {
        let base = self.classes.len();
        if base > 1 {
            for place in (0..count).rev() {
                set(place, (word % base) as u8);
                word /= base;
            }
        }
    }
}

#[inline(always)]
fn together(book: &Book, bits: &mut Bits, out: &mut [f64]) -> Option<()> {
    for out in out.chunks_mut(book.dimensions) {
        let vector = book.vector(bits)?;
        out.iter_mut().zip(vector).for_each(|(x, value)| *x += value);
    }
    Some(())
}

#[inline(always)]
fn spread(book: &Book, bits: &mut Bits, out: &mut [f64]) -> Option<()> {
    let step = out.len() / book.dimensions;
    for from in 0..step {
        let vector = book.vector(bits)?;
        out[from..].iter_mut().step_by(step).zip(vector).for_each(|(x, value)| *x += value);
    }
    Some(())
}
