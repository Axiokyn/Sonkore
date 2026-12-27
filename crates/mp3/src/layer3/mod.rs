//! Layer III: frequencies in Huffman codes, whose bits may start in earlier
//! frames (the bit reservoir).

mod bands;
mod huffman;
mod hybrid;
mod stereo;
mod tables;

use crate::bits::{Bits, crc16};
use crate::header::{Mode, Version};
use crate::layers12::Rows;
use crate::{Error, Header, invalid};
use bands::{Parts, parts};
use huffman::Regions;
use hybrid::Overlap;
use std::sync::LazyLock;
use stereo::{Intensity, NOWHERE};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Long = 0,
    /// Between a long one and the short ones.
    Start = 1,
    Short = 2,
    Stop = 3,
}

/// How a granule's scale factors are laid out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Long = 0,
    Short = 1,
    /// Short with the lowest bands long.
    Mixed = 2,
}

/// What the side information says of one channel of a granule (576
/// frequencies).
struct Granule {
    /// Bits of its scale factors and frequencies.
    len: usize,
    gain: i32,
    /// How many bits the scale factors have.
    sizes: usize,
    block: Block,
    shape: Shape,
    /// The two lowest bands are long blocks, whatever the others are.
    mixed: bool,
    regions: Regions,
    /// Of each of the three windows.
    window_gains: [i32; 3],
    /// The high scale factors are raised by a fixed amount.
    raised: bool,
    /// Scale factors of 3 dB each instead of 1.5.
    coarse: bool,
}

/// The most that a frame looks back.
const RESERVOIR: usize = 511;

pub struct Layer3 {
    /// The main data of the last frames and of this one.
    main: Vec<u8>,
    overlaps: Box<[Overlap; 2]>,
    frequencies: Box<[[f64; 576]; 2]>,
}

/// A granule's scale factors, and as intensity positions.
struct Factors {
    values: [u8; 40],
    places: [u8; 40],
}

/// 2^(i/4), of whole powers and quarters.
static QUARTERS: LazyLock<[f64; 4]> = LazyLock::new(|| [0.0, 0.25, 0.5, 0.75f64].map(f64::exp2));

fn power(quarters: i32) -> f64 {
    QUARTERS[(quarters & 3) as usize] * f64::from_bits(((1023 + (quarters >> 2)) as u64) << 52)
}

impl Layer3 {
    pub fn new() -> Layer3 {
        Layer3 { main: Vec::new(), overlaps: Box::new([[[0.0; 18]; 32]; 2]), frequencies: Box::new([[0.0; 576]; 2]) }
    }

    /// Forgets the bits of the last frames: what comes next doesn't follow them.
    pub fn forget(&mut self) {
        self.main.clear();
    }

    pub fn silence(&mut self) {
        self.overlaps.as_flattened_mut().as_flattened_mut().fill(0.0);
    }

    /// Reads 18 rows, or 36 of MPEG 1; `trust` as in the other layers. It
    /// may be `NotYet`, but the rows are good to go on from them.
    pub fn decode(
        &mut self,
        header: &Header,
        frame: &[u8],
        rows: &mut Rows,
        trust: impl FnOnce(bool) -> bool,
    ) -> Result<(), Error> {
        let start = if header.crc { 6 } else { 4 } + header.side_len();
        // Some MP4 files give each frame the bits that it needs and no
        // others, whatever its header says: then it may be longer too.
        let len = header.len.unwrap_or(0).max(frame.len());
        if frame.len() < start {
            self.forget();
            return invalid("a frame cut short");
        }
        let before = self.main.len();
        self.main.extend_from_slice(&frame[start..]);
        // The file may end in the middle of the frame, but after what matters.
        self.main.resize(before + len - start, 0);
        let result = self.decode_main(header, frame, before, rows, trust);
        if frame.len() < len {
            self.forget();
        } else {
            let old = self.main.len().saturating_sub(RESERVOIR);
            self.main.copy_within(old.., 0);
            self.main.truncate(self.main.len() - old);
        }
        result
    }

    fn decode_main(
        &mut self,
        header: &Header,
        frame: &[u8],
        before: usize,
        rows: &mut Rows,
        trust: impl FnOnce(bool) -> bool,
    ) -> Result<(), Error> {
        let side = &frame[if header.crc { 6 } else { 4 }..][..header.side_len()];
        if header.crc {
            let right = crc16([frame[2], frame[3]], side, 8 * side.len()) == u16::from_be_bytes([frame[4], frame[5]]);
            if !trust(right) {
                return invalid("a wrong checksum");
            }
        }
        let first = header.version == Version::Mpeg1;
        let channels = header.channels;
        let mut side = Bits::new(side);
        let back = side.get(if first { 9 } else { 8 }) as usize;
        side.get(match (first, channels) {
            (true, 1) => 5,
            (true, _) => 3,
            (false, _) => channels as u32,
        });
        // Which groups of scale factors the second granule takes from the first.
        let mut same = [0; 2];
        if first {
            same.iter_mut().take(channels).for_each(|same| *same = side.get(4));
        }
        let rate = rate_index(header);
        // Where the next bits are; before the beginning, they are missing.
        let mut at = 8 * (before as i64 - back as i64);
        let ready = at >= 0;
        let granules = if first { 2 } else { 1 };
        let mut sides: [[Option<Granule>; 2]; 2] = Default::default();
        for granule in sides.iter_mut().take(granules) {
            for one in granule.iter_mut().take(channels) {
                *one = Some(Granule::read(&mut side, first, rate)?);
            }
        }
        let mut factors = [const { Factors { values: [0; 40], places: [0; 40] } }; 2];
        for (index, granule) in sides.iter().enumerate().take(granules) {
            let mut used = [0; 2];
            let missing = at < 0;
            for (ch, granule) in granule.iter().flatten().enumerate() {
                let end = at + granule.len as i64;
                if !missing {
                    if end > 8 * self.main.len() as i64 {
                        return invalid("a frame with less data than it says");
                    }
                    let mut bits = Bits::new(&self.main);
                    bits.pos = at as usize;
                    let end = end as usize;
                    if first {
                        factors[ch].read(&mut bits, granule, if index == 1 { same[ch] } else { 0 });
                    } else {
                        let places = ch == 1 && header.mode == Mode::Joint && header.joint & 1 != 0;
                        factors[ch].read_later(&mut bits, granule, places);
                    }
                    let x = &mut self.frequencies[ch];
                    used[ch] = (bits.pos <= end)
                        .then(|| huffman::read(&mut bits, end, &granule.regions, x))
                        .flatten()
                        .ok_or(Error::Invalid("damaged frequencies"))?;
                    granule.scale(parts(rate, granule.shape), &factors[ch].values, used[ch], x);
                }
                at = end;
            }
            if header.mode == Mode::Joint
                && !missing
                && let Some(right) = &granule[1]
            {
                self.join(header, parts(rate, right.shape), &factors[1], right.sizes & 1, &mut used);
            }
            for (ch, granule) in granule.iter().flatten().enumerate() {
                let parts = parts(rate, granule.shape);
                let x = &mut self.frequencies[ch];
                if granule.block == Block::Short {
                    interleave(parts, &mut used[ch], x);
                }
                let long = if granule.mixed { bands::parts(rate, Shape::Mixed).short_from() / 18 } else { 0 };
                let rows = &mut rows[ch][18 * index..][..18];
                hybrid::run(x, used[ch], granule.block, long, &mut self.overlaps[ch], rows);
            }
        }
        if ready { Ok(()) } else { Err(Error::NotYet) }
    }

    /// Turns the two channels into left and right.
    fn join(&mut self, header: &Header, parts: &Parts, factors: &Factors, scale: usize, used: &mut [usize; 2]) {
        let [left, right] = &mut *self.frequencies;
        let sides = header.joint & 2 != 0;
        let both = used[0].max(used[1]);
        if header.joint & 1 != 0 {
            let scale = if header.version == Version::Mpeg1 { 0 } else { 1 + scale };
            stereo::intensity(parts, &Intensity { places: &factors.places, scale }, sides, left, right);
            *used = [both; 2];
        } else if sides {
            stereo::middle_side(&mut left[..both], &mut right[..both]);
            *used = [both; 2];
        }
    }
}

/// Into the tables of bands: MPEG 1's three rates, MPEG 2's and 2.5's.
fn rate_index(header: &Header) -> usize {
    match header.rate {
        44100 => 0,
        48000 => 1,
        32000 => 2,
        22050 => 3,
        24000 => 4,
        16000 => 5,
        11025 => 6,
        12000 => 7,
        _ => 8,
    }
}

impl Granule {
    fn read(side: &mut Bits, first: bool, rate: usize) -> Result<Granule, Error> {
        let len = side.get(12) as usize;
        let pairs = 2 * side.get(9) as usize;
        if pairs > 576 {
            return invalid("more frequencies than there are");
        }
        let gain = side.get(8) as i32 - 210;
        let sizes = side.get(if first { 4 } else { 9 }) as usize;
        let mut granule = Granule {
            len,
            gain,
            sizes,
            block: Block::Long,
            shape: Shape::Long,
            mixed: false,
            regions: Regions { ends: [pairs; 3], tables: [0; 3], quads: 0 },
            window_gains: [0; 3],
            raised: false,
            coarse: false,
        };
        let long = parts(rate, Shape::Long);
        let regions = &mut granule.regions;
        if side.bit() {
            granule.block = match side.get(2) {
                1 => Block::Start,
                2 => Block::Short,
                3 => Block::Stop,
                _ => return invalid("a kind of block that doesn't exist"),
            };
            granule.mixed = side.bit();
            if granule.block == Block::Short {
                granule.shape = if granule.mixed { Shape::Mixed } else { Shape::Short };
            }
            regions.tables = [side.get(5) as usize, side.get(5) as usize, 0];
            granule.window_gains = std::array::from_fn(|_| side.get(3) as i32);
            // The first three short bands, or eight long ones.
            let end = if granule.block == Block::Short {
                parts(rate, Shape::Short).range(9).start
            } else {
                long.range(8).start
            };
            regions.ends[0] = end.min(pairs);
        } else {
            regions.tables = std::array::from_fn(|_| side.get(5) as usize);
            let one = side.get(4) as usize + 1;
            let two = one + side.get(3) as usize + 1;
            regions.ends[0] = long.range(one).start.min(pairs);
            regions.ends[1] = if two < 22 { long.range(two).start.min(pairs) } else { pairs };
        }
        granule.raised = first && side.bit();
        granule.coarse = side.bit();
        granule.regions.quads = side.get(1) as usize;
        // MPEG 2 says it with the sizes of the scale factors.
        granule.raised |= !first && sizes >= 500;
        Ok(granule)
    }

    /// Applies the gains.
    fn scale(&self, parts: &Parts, factors: &[u8; 40], used: usize, x: &mut [f64; 576]) {
        const RAISE: [u8; 22] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0];
        let shift = if self.coarse { 2 } else { 1 };
        for part in 0..parts.count {
            let range = parts.range(part);
            if range.start >= used {
                break;
            }
            let mut gain = self.gain;
            let mut factor = i32::from(factors[part]);
            if part >= parts.long {
                gain -= 8 * self.window_gains[(part - parts.long) % 3];
            } else if self.raised {
                factor += i32::from(RAISE[part]);
            }
            let gain = power(gain - (factor << shift));
            x[range].iter_mut().for_each(|x| *x *= gain);
        }
    }
}

impl Factors {
    /// MPEG 1's; `same`: the groups that stay as they were, the first one highest.
    fn read(&mut self, bits: &mut Bits, granule: &Granule, same: u32) {
        const LOW: [u8; 16] = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];
        const HIGH: [u8; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3];
        let (low, high) = (LOW[granule.sizes].into(), HIGH[granule.sizes].into());
        let groups = match granule.shape {
            Shape::Long => [(6, low), (5, low), (5, high), (5, high)],
            Shape::Short => [(18, low), (18, high), (0, 0), (0, 0)],
            Shape::Mixed => [(17, low), (18, high), (0, 0), (0, 0)],
        };
        let same = if granule.shape == Shape::Long { same } else { 0 };
        let mut at = 0;
        for (group, (count, size)) in groups.into_iter().enumerate() {
            if same & 8 >> group == 0 {
                self.values[at..at + count].iter_mut().for_each(|value| *value = bits.get(size) as u8);
            }
            at += count;
        }
        self.values[at..].fill(0);
        // Seven is none, and more than that isn't a position.
        self.places = self.values.map(|value| if value < 7 { value } else { NOWHERE });
    }

    /// Those of MPEG 2 and 2.5. `places`: they are the right channel's, with
    /// intensity.
    fn read_later(&mut self, bits: &mut Bits, granule: &Granule, places: bool) {
        /// How many there are of each size, by table and shape (ISO/IEC
        /// 13818-3, 2.4.3.2; taken from FFmpeg's `mpegaudiodec_common.c`).
        const COUNTS: [[[usize; 4]; 3]; 6] = [
            [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
            [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
        ];
        let n = granule.sizes as u32;
        let (table, sizes) = if places {
            let n = n >> 1;
            match n {
                ..180 => (3, [n / 36, n % 36 / 6, n % 6, 0]),
                180..244 => (4, [(n - 180) >> 4, (n - 180) >> 2 & 3, (n - 180) & 3, 0]),
                _ => (5, [(n - 244) / 3, (n - 244) % 3, 0, 0]),
            }
        } else {
            match n {
                ..400 => (0, [(n >> 4) / 5, (n >> 4) % 5, n >> 2 & 3, n & 3]),
                400..500 => (1, [((n - 400) >> 2) / 5, ((n - 400) >> 2) % 5, n & 3, 0]),
                _ => (2, [(n - 500) / 3, (n - 500) % 3, 0, 0]),
            }
        };
        let mut at = 0;
        for (count, size) in COUNTS[table][granule.shape as usize].into_iter().zip(sizes) {
            // The highest value of its size is none.
            let none = if size > 0 { (1 << size) - 1 } else { u32::MAX };
            for i in at..at + count {
                let value = bits.get(size);
                self.values[i] = value as u8;
                self.places[i] = if value == none { NOWHERE } else { value as u8 };
            }
            at += count;
        }
        self.values[at..].fill(0);
        self.places[at..].fill(0);
    }
}

/// From one window after another to the three together, frequency by frequency.
fn interleave(parts: &Parts, used: &mut usize, x: &mut [f64; 576]) {
    let mut end = *used;
    for part in (parts.long..parts.count).step_by(3) {
        let first = parts.range(part);
        if first.start >= *used {
            break;
        }
        let width = first.len();
        end = first.start + 3 * width;
        let mut three = [0.0; 3 * 66];
        for (i, three) in three[..3 * width].iter_mut().enumerate() {
            *three = x[first.start + i % 3 * width + i / 3];
        }
        x[first.start..end].copy_from_slice(&three[..3 * width]);
    }
    *used = end;
}
