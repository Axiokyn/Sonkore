//! Writing DTS, to have streams of every kind to decode: they are made of
//! what the format allows, mostly at random, and sound like nothing.
#![allow(dead_code)]

use sonkore_dts::Packing;

use super::Dice;

/// Bits, from the highest of each byte down.
#[derive(Clone, Default)]
pub struct Bits {
    pub data: Vec<u8>,
    free: u32,
}

impl Bits {
    pub fn put(&mut self, n: u32, value: u32) -> &mut Self {
        assert!(n == 32 || value >> n == 0, "{value} does not fit in {n} bits");
        for i in (0..n).rev() {
            if self.free == 0 {
                self.data.push(0);
                self.free = 8;
            }
            self.free -= 1;
            *self.data.last_mut().unwrap() |= ((value >> i & 1) as u8) << self.free;
        }
        self
    }

    pub fn all(&mut self, n: u32, values: impl IntoIterator<Item = u32>) -> &mut Self {
        for value in values {
            self.put(n, value);
        }
        self
    }

    pub fn random(&mut self, dice: &mut Dice, n: usize) -> &mut Self {
        for _ in 0..n {
            self.put(1, dice.below(2) as u32);
        }
        self
    }

    /// The code of a value in a codebook of the ones that the decoder has.
    pub fn symbol(&mut self, book: &[(u8, u8)], value: usize) -> &mut Self {
        let mut next = 0u32;
        for &(v, len) in book {
            if usize::from(v) == value {
                return self.put(len.into(), next >> (32 - len));
            }
            next = next.wrapping_add(1 << (32 - len));
        }
        panic!("the codebook lacks {value}");
    }

    pub fn len(&self) -> usize {
        self.data.len() * 8 - self.free as usize
    }

    /// Zeros up to a multiple of `n` bits.
    pub fn align(&mut self, n: usize) -> &mut Self {
        while !self.len().is_multiple_of(n) {
            self.put(1, 0);
        }
        self
    }

    /// The checksum of all from byte `from` on.
    pub fn sum(&mut self, from: usize) -> &mut Self {
        self.align(8);
        let sum = crc(&self.data[from..]);
        self.put(16, sum.into())
    }

    /// Writes over what is there.
    pub fn patch(&mut self, at: usize, n: u32, value: u32) {
        for i in 0..n {
            let at = at + i as usize;
            let bit = 0x80 >> (at % 8);
            let on = value >> (n - 1 - i) & 1 != 0;
            self.data[at / 8] = self.data[at / 8] & !bit | if on { bit } else { 0 };
        }
    }
}

/// Any value of a codebook, those with short codes more often.
pub fn any(book: &[(u8, u8)], dice: &mut Dice) -> usize {
    let mut at = dice.next() as u32;
    for &(v, len) in book {
        match at.checked_sub(1 << (32 - len)) {
            Some(rest) => at = rest,
            None => return v.into(),
        }
    }
    unreachable!("a codebook that is not complete")
}

/// CCITT's, which is what all of DTS uses.
pub fn crc(data: &[u8]) -> u16 {
    data.iter().fold(0xffff, |crc, &b| {
        (0..8).fold(crc ^ u16::from(b) << 8, |crc, _| if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 })
    })
}

/// A core frame in another packing.
pub fn pack(core: &[u8], packing: Packing) -> Vec<u8> {
    let words: Vec<u16> = match packing {
        Packing::Big | Packing::Little => {
            core.chunks(2).map(|w| u16::from_be_bytes([w[0], w.get(1).copied().unwrap_or(0)])).collect()
        }
        Packing::Big14 | Packing::Little14 => {
            let bit = |i: usize| core.get(i / 8).map_or(0, |b| u16::from(b >> (7 - i % 8) & 1));
            let word = |i: usize| (0..14).fold(0, |word, n| word << 1 | bit(14 * i + n));
            // The two bits to spare are as the highest one, as in a sample.
            (0..(core.len() * 8).div_ceil(14)).map(|i| ((word(i) << 2) as i16 >> 2) as u16).collect()
        }
    };
    match packing {
        Packing::Big | Packing::Big14 => words.iter().flat_map(|w| w.to_be_bytes()).collect(),
        Packing::Little | Packing::Little14 => words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// A component of an extension substream.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Core,
    Xbr,
    Xxch,
    X96,
    Lbr,
    Xll,
}

/// What an extension substream says of its sound.
#[derive(Clone)]
pub struct Asset {
    /// Code of the highest rate.
    pub rate: u32,
    pub resolution: u32,
    pub channels: u32,
    /// Of its loudspeakers; 0 if its channels are not each one's.
    pub mask: u32,
    /// The frame's length, in units of 512 at its clock.
    pub duration: u32,
    /// For a smoothed bit rate: packets to wait, and where a frame starts.
    pub sync: Option<(u32, u32)>,
}

/// An extension substream with an asset of these parts, which are in the
/// order of their kinds. `fixed`: with the fields that hold for all the
/// stream.
pub fn substream(asset: &Asset, fixed: bool, parts: &[(Part, &[u8])]) -> Vec<u8> {
    let total: usize = parts.iter().map(|(_, d)| d.len()).sum();
    let mut about = Bits::default();
    about.put(9, 0).put(3, 0);
    if fixed {
        about.put(3, 0).put(5, asset.resolution - 1).put(4, asset.rate).put(8, asset.channels - 1);
        about.put(1, u32::from(asset.mask != 0));
        if asset.mask == 0 {
            about.put(3, 0);
        } else {
            if asset.channels > 2 {
                about.put(1, 0);
            }
            if asset.channels > 6 {
                about.put(1, 0);
            }
            about.put(1, 1).put(2, 3).put(16, asset.mask).put(3, 0);
        }
    }
    about.put(2, 0);
    let alone = match parts {
        [(Part::Xll, _)] => 1,
        [(Part::Lbr, _)] => 2,
        _ => 0,
    };
    about.put(2, alone);
    if alone == 0 {
        about.put(12, parts.iter().map(|&(p, _)| 0x10 << p as u32).sum());
    }
    for &(part, data) in parts {
        let len = data.len() as u32 - 1;
        match part {
            Part::Core | Part::Lbr => about.put(14, len).put(1, 0),
            Part::Xbr | Part::Xxch => about.put(14, len),
            Part::X96 => about.put(12, len),
            Part::Xll => {
                about.put(20, len).put(1, u32::from(asset.sync.is_some()));
                if let Some((delay, offset)) = asset.sync {
                    about.put(4, 0).put(5, 7).put(8, delay).put(20, offset);
                }
                about.put(3, 0)
            }
        };
    }
    about.align(8);
    about.patch(0, 9, about.data.len() as u32 - 1);

    let mut bits = Bits::default();
    bits.put(32, 0x64582025).put(8, 0).put(2, 0).put(1, 1).put(12, 0).put(20, 0).put(1, u32::from(fixed));
    if fixed {
        bits.put(2, 2).put(3, asset.duration - 1).put(1, 0).put(3, 0).put(3, 0).put(1, 1).put(8, 1).put(1, 0);
    }
    bits.put(20, total as u32 - 1);
    for &b in &about.data {
        bits.put(8, b.into());
    }
    bits.align(8);
    // The header with its checksum, and all of it a multiple of four bytes.
    let head = bits.data.len() + 2;
    let len = (head + total).next_multiple_of(4);
    bits.patch(43, 12, head as u32 - 1);
    bits.patch(55, 20, len as u32 - 1);
    bits.sum(5);
    let mut data = bits.data;
    parts.iter().for_each(|(_, d)| data.extend_from_slice(d));
    data.resize(len, 0);
    data
}
