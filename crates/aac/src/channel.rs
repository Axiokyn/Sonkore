//! One channel of a packet: how its frame is cut into windows, the gains of
//! its bands and its spectrum (`individual_channel_stream`).

use crate::Error;
use crate::bits::Bits;
use crate::config::Profile;
use crate::ltp::Ltp;
use crate::predict::Prediction;
use crate::tables::{LARGEST, TABLES, UNITY, bands};
use crate::tns::Tns;

/// Bands of a channel, at most: 8 groups of 15 or one of 51.
pub const BANDS: usize = 120;

/// Books that are not of the spectrum.
pub const NOISE: u8 = 13;
pub const INTENSITY_INVERTED: u8 = 14;
pub const INTENSITY: u8 = 15;

/// What is the same for the whole stream.
#[derive(Clone, Copy)]
pub struct Setup {
    pub profile: Profile,
    /// Row of the band tables.
    pub index: usize,
    /// Samples of a frame: 1024 or 960.
    pub frame: usize,
}

impl Setup {
    /// Coefficients of a short window.
    pub fn short(&self) -> usize {
        self.frame / 8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sequence {
    Long,
    /// From long to short ones.
    Start,
    Short,
    /// From short to long ones.
    Stop,
}

/// How a frame is cut (`ics_info`).
#[derive(Clone)]
pub struct Windows {
    pub sequence: Sequence,
    /// The Kaiser-Bessel window for the end of this frame, not the sine.
    pub kbd: bool,
    /// Bands with something in them.
    pub bands: usize,
    /// Short windows share gains by groups.
    pub groups: usize,
    pub lengths: [u8; 8],
    /// Where each band starts within a window, and the end of the last.
    pub edges: &'static [u16],
    /// Main profile: which bands are predicted.
    pub prediction: Option<Prediction>,
    pub ltp: Option<Ltp>,
    /// There is a predictor of either kind; for a pair, another `ltp` follows.
    pub predicted: bool,
}

impl Windows {
    pub fn new(setup: &Setup) -> Windows {
        Windows {
            sequence: Sequence::Long,
            kbd: false,
            bands: 0,
            groups: 1,
            lengths: [1, 0, 0, 0, 0, 0, 0, 0],
            edges: if setup.frame == 1024 { bands::BANDS_1024[setup.index] } else { bands::BANDS_960[setup.index] },
            prediction: None,
            ltp: None,
            predicted: false,
        }
    }

    pub fn read(bits: &mut Bits, setup: &Setup) -> Result<Windows, Error> {
        let mut windows = Windows::new(setup);
        bits.skip(1);
        windows.sequence = match bits.get(2) {
            0 => Sequence::Long,
            1 => Sequence::Start,
            2 => Sequence::Short,
            _ => Sequence::Stop,
        };
        windows.kbd = bits.bit();
        if windows.short() {
            windows.edges =
                if setup.frame == 1024 { bands::BANDS_128[setup.index] } else { bands::BANDS_120[setup.index] };
            windows.bands = bits.get(4) as usize;
            for _ in 0..7 {
                if !bits.bit() {
                    windows.groups += 1;
                }
                windows.lengths[windows.groups - 1] += 1;
            }
        } else {
            windows.bands = bits.get(6) as usize;
            windows.predicted = bits.bit();
            if windows.predicted {
                match setup.profile {
                    Profile::Main => windows.prediction = Some(Prediction::read(bits, setup, windows.bands)?),
                    Profile::Ltp => windows.ltp = Ltp::read(bits, windows.bands),
                    Profile::Lc => return Err(Error::Invalid("prediction in AAC LC")),
                }
            }
        }
        if windows.bands >= windows.edges.len() {
            return Err(Error::Invalid("more bands than there are"));
        }
        Ok(windows)
    }

    pub fn short(&self) -> bool {
        self.sequence == Sequence::Short
    }

    /// Every band of every group as (its number in the lists, the windows it
    /// is in, its coefficients within each).
    pub fn each(&self) -> impl Iterator<Item = (usize, std::ops::Range<usize>, std::ops::Range<usize>)> {
        let (edges, bands) = (self.edges, self.bands);
        let mut window = 0;
        self.lengths[..self.groups].iter().enumerate().flat_map(move |(g, &len)| {
            let windows = window..window + usize::from(len);
            window = windows.end;
            (0..bands).map(move |b| (g * bands + b, windows.clone(), usize::from(edges[b])..usize::from(edges[b + 1])))
        })
    }
}

/// Up to four values made larger after coding, to spare their band a longer
/// codebook.
#[derive(Default)]
struct Pulses {
    count: usize,
    at: [usize; 4],
    amount: [i16; 4],
}

pub struct Channel {
    pub windows: Windows,
    /// The codebook of each band, 0 if it is empty.
    pub books: [u8; BANDS],
    /// The gain of each band; for intensity stereo, that of the other
    /// channel's band; for noise, its loudness.
    pub gains: [f64; BANDS],
    pub tns: Tns,
    /// One window after another, each with its own coefficients.
    pub spectrum: Vec<f64>,
    /// The values as they are coded.
    coded: Vec<i16>,
}

impl Channel {
    pub fn new(setup: &Setup) -> Channel {
        Channel {
            windows: Windows::new(setup),
            books: [0; BANDS],
            gains: [0.0; BANDS],
            tns: Tns::default(),
            spectrum: vec![0.0; setup.frame],
            coded: vec![0; setup.frame],
        }
    }

    /// Nothing in this frame: what is left is the end of the one before.
    pub fn silence(&mut self, setup: &Setup) {
        self.windows = Windows { kbd: self.windows.kbd, ..Windows::new(setup) };
        self.tns = Tns::default();
        self.spectrum.fill(0.0);
    }

    /// Reads it; in a pair with the same windows, those are already known.
    pub fn read(&mut self, bits: &mut Bits, setup: &Setup, windows: Option<Windows>) -> Result<(), Error> {
        let gain = bits.get(8) as i32;
        self.windows = match windows {
            Some(windows) => windows,
            None => Windows::read(bits, setup)?,
        };
        self.read_books(bits)?;
        self.read_gains(bits, gain)?;
        let mut pulses = Pulses::default();
        if bits.bit() {
            pulses = self.read_pulses(bits)?;
        }
        self.tns = if bits.bit() { Tns::read(bits, &self.windows)? } else { Tns::default() };
        if bits.bit() {
            self.skip_gain_control(bits);
        }
        self.read_spectrum(bits, setup)?;
        if bits.over() {
            return Err(Error::Invalid("a packet cut short"));
        }
        self.add(&pulses);
        self.scale(setup);
        Ok(())
    }

    /// `section_data`: runs of bands with the same codebook.
    fn read_books(&mut self, bits: &mut Bits) -> Result<(), Error> {
        let count = if self.windows.short() { 3 } else { 5 };
        let bands = self.windows.bands;
        for group in self.books[..self.windows.groups * bands].chunks_mut(bands.max(1)) {
            let mut at = 0;
            while at < bands {
                let book = bits.get(4) as u8;
                if book == 12 {
                    return Err(Error::Invalid("a codebook that does not exist"));
                }
                let mut end = at;
                loop {
                    let more = bits.get(count) as usize;
                    end += more;
                    if end > bands || bits.over() {
                        return Err(Error::Invalid("a run of bands past the last one"));
                    }
                    if more != (1 << count) - 1 {
                        break;
                    }
                }
                group[at..end].fill(book);
                at = end;
            }
        }
        Ok(())
    }

    /// `scale_factor_data`: each gain as its difference to the last one of
    /// its kind.
    fn read_gains(&mut self, bits: &mut Bits, global: i32) -> Result<(), Error> {
        let tables = &*TABLES;
        let next = |bits: &mut Bits| tables.scale.read(bits) as i32 - 60;
        let gain = |i: i32| tables.gains[(i + UNITY).clamp(0, 2 * UNITY) as usize];
        let (mut plain, mut noise, mut position) = (global, global - 90, 0);
        let mut first_noise = true;
        for i in 0..self.windows.groups * self.windows.bands {
            self.gains[i] = match self.books[i] {
                0 => 0.0,
                NOISE => {
                    noise += if first_noise { bits.get(9) as i32 - 256 } else { next(bits) };
                    first_noise = false;
                    gain(noise)
                }
                INTENSITY | INTENSITY_INVERTED => {
                    position += next(bits);
                    gain(-position)
                }
                _ => {
                    plain += next(bits);
                    if !(0..256).contains(&plain) {
                        return Err(Error::Invalid("a gain out of range"));
                    }
                    gain(plain - 100)
                }
            };
        }
        Ok(())
    }

    fn read_pulses(&self, bits: &mut Bits) -> Result<Pulses, Error> {
        let edges = self.windows.edges;
        if self.windows.short() {
            return Err(Error::Invalid("pulses in short windows"));
        }
        let mut pulses = Pulses { count: bits.get(2) as usize + 1, ..Default::default() };
        let band = bits.get(6) as usize;
        let mut at = usize::from(*edges.get(band).ok_or(Error::Invalid("a pulse past the last band"))?);
        for i in 0..pulses.count {
            at += bits.get(5) as usize;
            if at >= self.coded.len() {
                return Err(Error::Invalid("a pulse past the last band"));
            }
            (pulses.at[i], pulses.amount[i]) = (at, bits.get(4) as i16);
        }
        Ok(pulses)
    }

    /// Gain control is of the SSR profile; here it is only stepped over.
    fn skip_gain_control(&self, bits: &mut Bits) {
        let (windows, first, rest) = match self.windows.sequence {
            Sequence::Long => (1, 5, 5),
            Sequence::Start => (2, 4, 2),
            Sequence::Short => (8, 2, 2),
            Sequence::Stop => (2, 4, 5),
        };
        for _ in 0..bits.get(2) {
            for w in 0..windows {
                for _ in 0..bits.get(3) {
                    bits.skip(4 + if w == 0 { first } else { rest });
                }
            }
        }
    }

    fn read_spectrum(&mut self, bits: &mut Bits, setup: &Setup) -> Result<(), Error> {
        let tables = &*TABLES;
        self.coded.fill(0);
        for (i, windows, band) in self.windows.each() {
            let kind = self.books[i];
            if kind == 0 || kind >= NOISE {
                continue;
            }
            let book = &tables.spectrum[usize::from(kind) - 1];
            for w in windows {
                let coded = &mut self.coded[w * setup.short()..][band.clone()];
                match kind {
                    1 | 2 => {
                        for four in coded.as_chunks_mut::<4>().0 {
                            *four = tables.signed_fours[book.read(bits)];
                        }
                    }
                    3 | 4 => {
                        for four in coded.as_chunks_mut::<4>().0 {
                            *four = tables.fours[book.read(bits)];
                            signs(bits, four);
                        }
                    }
                    5 | 6 => {
                        for two in coded.as_chunks_mut::<2>().0 {
                            *two = tables.signed_twos[book.read(bits)];
                        }
                    }
                    7..=10 => {
                        let side = if kind < 9 { 8 } else { 13 };
                        for two in coded.as_chunks_mut::<2>().0 {
                            let code = book.read(bits);
                            *two = [(code / side) as i16, (code % side) as i16];
                            signs(bits, two);
                        }
                    }
                    _ => {
                        for two in coded.as_chunks_mut::<2>().0 {
                            let code = book.read(bits);
                            *two = [(code / 17) as i16, (code % 17) as i16];
                            signs(bits, two);
                            for value in two.iter_mut().filter(|v| v.unsigned_abs() == 16) {
                                *value = escaped(bits)? * value.signum();
                            }
                        }
                    }
                }
            }
            if bits.over() {
                return Err(Error::Invalid("a packet cut short"));
            }
        }
        Ok(())
    }

    fn add(&mut self, pulses: &Pulses) {
        for (&at, &amount) in pulses.at.iter().zip(&pulses.amount).take(pulses.count) {
            let value = &mut self.coded[at];
            *value += if *value > 0 { amount } else { -amount };
        }
    }

    /// From coded values to coefficients: q^(4/3) times the band's gain.
    fn scale(&mut self, setup: &Setup) {
        let powers = &TABLES.powers[..];
        self.spectrum.fill(0.0);
        for (i, windows, band) in self.windows.each() {
            if self.books[i] == 0 || self.books[i] >= NOISE {
                continue;
            }
            let gain = self.gains[i];
            for w in windows {
                let from = w * setup.short();
                let coded = &self.coded[from..][band.clone()];
                for (x, &q) in self.spectrum[from..][band.clone()].iter_mut().zip(coded) {
                    let size = powers[usize::from(q.unsigned_abs())] * gain;
                    *x = if q < 0 { -size } else { size };
                }
            }
        }
    }
}

/// The signs of the values that are not zero, which follow their code.
#[inline(always)]
fn signs(bits: &mut Bits, values: &mut [i16]) {
    let next = bits.peek();
    let mut taken = 0;
    for value in values {
        if *value != 0 {
            if next << taken >> 31 != 0 {
                *value = -*value;
            }
            taken += 1;
        }
    }
    bits.skip(taken);
}

/// A value of 16 or more: as many ones as bits it has over 4, a zero and
/// those bits, below a one.
#[inline]
fn escaped(bits: &mut Bits) -> Result<i16, Error> {
    let more = (!bits.peek()).leading_zeros();
    if more > 8 {
        return Err(Error::Invalid("a value too large"));
    }
    bits.skip(more + 1);
    let value = (1 << (more + 4)) + bits.get(more + 4);
    debug_assert!(value as usize <= LARGEST);
    Ok(value as i16)
}
