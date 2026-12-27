//! The subbands: their samples, coarse ones, and three grids that say how
//! loud they are along time and frequency.

use super::read::Reader;
use super::{DAMAGED, MOST, SAMPLES, SUBBANDS, Setup};
use crate::Error;
use crate::tables::LBR_BOOKS;
use crate::tables::lbr::{
    AMPLITUDE, GRID_1_TO_SCF, GRID_1_WEIGHTS, GRID_2_TO_SCF, LEVEL_2A, LEVEL_2B, LEVEL_3, LEVEL_5, LEVEL_8, LEVEL_16,
    PACK_5, SCF_TO_GRID_1, SCF_TO_GRID_2, STEREO, SUBBAND_ORDER,
};

/// Samples before the frame that are kept with it, and room after it.
pub const PAST: usize = 8;

/// The samples of a channel, by subband.
pub type Bands = [[f64; PAST + SAMPLES + 8]; SUBBANDS];

/// Coefficients of a prediction from the last 8 samples.
type Filter = [f64; 8];

/// In the table of stereo gains, what leaves the channel as it is.
const EVEN: u8 = 16;

pub struct Residual {
    /// By pairs of channels: the quantiser of each subband, and the flags of
    /// each eighth of the frame, that one channel is the other inverted (or
    /// that they are sum and difference) and that they are swapped.
    levels: [[u8; SUBBANDS]; MOST / 2],
    inverted: [[u8; SUBBANDS]; MOST / 2],
    swapped: [[u8; SUBBANDS]; MOST / 2],
    /// The order the subbands came in.
    order: [u8; SUBBANDS],
    /// The subbands whose samples came, by channel.
    present: [u32; MOST],
    grid_1: [[[u8; 8]; 12]; MOST],
    grid_2: [[[u8; SAMPLES / 2]; 3]; MOST],
    average: [[i8; SUBBANDS - 4]; MOST],
    grid_3: [[[i8; 8]; SUBBANDS - 4]; MOST],
    grid_3_read: [u32; MOST],
    /// Where two channels are only one, how much of it goes to each: at the
    /// end of the frame before and of each quarter of this one.
    stereo: [[[u8; 5]; SUBBANDS / 4]; MOST],
    stereo_read: [bool; MOST / 2],
    /// Of the last two frames, for the first three subbands and by halves.
    filters: [[[[Filter; 2]; 3]; MOST]; 2],
    /// How loud the noise of each subband is, over 2^31.
    noise: [f64; SUBBANDS],
    random: i32,
    samples: Vec<Bands>,
}

impl Residual {
    pub fn new(setup: &Setup) -> Residual {
        let mut residual = Residual {
            levels: [[0; SUBBANDS]; MOST / 2],
            inverted: [[0; SUBBANDS]; MOST / 2],
            swapped: [[0; SUBBANDS]; MOST / 2],
            order: [0; SUBBANDS],
            present: [0; MOST],
            grid_1: [[[0; 8]; 12]; MOST],
            grid_2: [[[0; SAMPLES / 2]; 3]; MOST],
            average: [[0; SUBBANDS - 4]; MOST],
            grid_3: [[[0; 8]; SUBBANDS - 4]; MOST],
            grid_3_read: [0; MOST],
            stereo: [[[EVEN; 5]; SUBBANDS / 4]; MOST],
            stereo_read: [false; MOST / 2],
            filters: [[[[[0.0; 8]; 2]; 3]; MOST]; 2],
            noise: [0.0; SUBBANDS],
            random: 1,
            samples: vec![[[0.0; PAST + SAMPLES + 8]; SUBBANDS]; setup.channels],
        };
        // Less at low bit rates.
        let scale = match setup.bit_rate {
            32000.. => 1.0,
            rate => f64::from(rate.saturating_sub(14000)) / 120000.0 + 0.85,
        };
        for (band, noise) in residual.noise.iter_mut().enumerate().skip(2) {
            let slope = if band < 5 { (band - 1) as f64 * 0.25 } else { 1.0 };
            *noise = slope * 0.785 * scale / f64::from(i32::MAX);
        }
        residual
    }

    pub fn reset(&mut self) {
        self.stereo = [[[EVEN; 5]; SUBBANDS / 4]; MOST];
        self.filters = [[[[[0.0; 8]; 2]; 3]; MOST]; 2];
        self.samples.iter_mut().flatten().for_each(|band| band.fill(0.0));
        self.random = 1;
    }

    /// A new frame, with nothing read yet.
    pub fn start(&mut self, frame: u32) {
        self.levels = [[0; SUBBANDS]; MOST / 2];
        self.inverted = [[0; SUBBANDS]; MOST / 2];
        self.swapped = [[0; SUBBANDS]; MOST / 2];
        self.order = [0xff; SUBBANDS];
        self.present = [0; MOST];
        self.grid_1 = [[[0; 8]; 12]; MOST];
        self.grid_2 = [[[0; SAMPLES / 2]; 3]; MOST];
        self.average = [[0; SUBBANDS - 4]; MOST];
        self.grid_3 = [[[0; 8]; SUBBANDS - 4]; MOST];
        self.grid_3_read = [0; MOST];
        self.stereo_read = [false; MOST / 2];
        for stereo in self.stereo.iter_mut().flatten() {
            stereo[0] = stereo[4];
            stereo[4] = EVEN;
        }
        self.filters[frame as usize % 2] = [[[[0.0; 8]; 2]; 3]; MOST];
    }

    pub fn samples(&self, ch: usize) -> &Bands {
        &self.samples[ch]
    }

    /// Leaves the end of the frame before the next one.
    pub fn keep(&mut self, ch: usize) {
        for band in &mut self.samples[ch] {
            band.copy_within(SAMPLES..SAMPLES + PAST, 0);
        }
    }

    /// The four chunks of a pair of channels, or of a last one alone.
    pub fn read(&mut self, setup: &Setup, frame: u32, pair: usize, chunks: [&[u8]; 4]) -> Result<(), Error> {
        let first = pair * 2;
        let pair = &Pair { index: pair, first, second: (first + 1).min(setup.channels - 1), frame: frame as usize % 2 };
        let [grid_1, fine, samples_1, samples_2] = chunks;
        if !grid_1.is_empty() {
            self.read_grid_1(&mut Reader::new(grid_1), setup, pair)?;
        }
        if !fine.is_empty() {
            self.read_fine(&mut Reader::new(fine), setup, pair)?;
        }
        // The samples are of no use without the grids.
        if grid_1.is_empty() || fine.is_empty() || samples_1.is_empty() {
            return Ok(());
        }
        let bits = &mut Reader::new(samples_1);
        self.read_filters(bits, pair, 2..3)?;
        self.read_bands(bits, setup, pair, 2..4, false)?;
        self.read_grid_2(bits, setup, pair, 0..1, false);
        self.read_bands(bits, setup, pair, 4..6, false)?;
        if samples_2.is_empty() {
            return Ok(());
        }
        let bits = &mut Reader::new(samples_2);
        self.read_grid_2(bits, setup, pair, 1..3, false);
        self.read_bands(bits, setup, pair, 6..setup.mono.end, false)?;
        if pair.is_two() {
            // The second channel, in the subbands where it may not come.
            self.read_second(bits, setup, pair)?;
            self.read_grid_2(bits, setup, pair, 0..3, true);
        }
        self.read_bands(bits, setup, pair, setup.mono.start..setup.subbands, true)
    }

    fn read_grid_1(&mut self, bits: &mut Reader, setup: &Setup, pair: &Pair) -> Result<(), Error> {
        let books = &*LBR_BOOKS;
        for band in 2..rows(&SCF_TO_GRID_1, setup) {
            read_scales(bits, &mut self.grid_1[pair.first][band])?;
            if pair.is_two() && usize::from(GRID_1_TO_SCF[band]) < setup.mono.start {
                read_scales(bits, &mut self.grid_1[pair.second][band])?;
            }
        }
        if bits.left() < 1 {
            return Ok(());
        }
        for band in 0..setup.subbands - 4 {
            let average = (bits.code(&books.average) as i32 - 16) as i8;
            self.average[pair.first][band] = average;
            if pair.is_two() {
                let own = band + 4 < setup.mono.start;
                self.average[pair.second][band] =
                    if own { (bits.code(&books.average) as i32 - 16) as i8 } else { average };
            }
        }
        if bits.left() < 0 {
            return Err(DAMAGED);
        }
        if pair.is_two() && bits.enough(8)? {
            let least = [bits.get(4), bits.get(4)];
            for band in 0..(setup.subbands - setup.mono.start).div_ceil(4) {
                for (ch, least) in (pair.first..=pair.second).zip(least) {
                    for gain in &mut self.stereo[ch][band][1..] {
                        let v = bits.code(&books.stereo) + least;
                        let v = if v & 1 != 0 { 16 + (v >> 1) } else { 16u32.wrapping_sub(v >> 1) };
                        *gain = if (v as usize) < STEREO.len() { v as u8 } else { EVEN };
                    }
                }
            }
            self.stereo_read[pair.index] = bits.left() >= 0;
            if !self.stereo_read[pair.index] {
                // Cut: the next frame starts from nothing too.
                (pair.first..=pair.second).for_each(|ch| self.stereo[ch].iter_mut().for_each(|gains| gains[4] = EVEN));
            }
        }
        Ok(())
    }

    /// The quantisers, and the first two subbands.
    fn read_fine(&mut self, bits: &mut Reader, setup: &Setup, pair: &Pair) -> Result<(), Error> {
        let profile = bits.get(8);
        let (steep, level, loudest) = (profile >> 6, profile >> 3 & 7, profile as usize & 7);
        let levels: [u8; SUBBANDS] = std::array::from_fn(|band| {
            let hertz = band as u32 * setup.coded_rate / setup.subbands as u32;
            match 18000 / (12 * hertz / 1000 + 100 + 40 * steep) + 20 * level {
                ..=95 => 1,
                ..=140 => 2,
                ..=180 => 3,
                ..=230 => 4,
                _ => 5,
            }
        });
        let own = &mut self.levels[pair.index];
        own[..setup.subbands].copy_from_slice(&levels[..setup.subbands]);
        for (own, &from) in own.iter_mut().zip(&SUBBAND_ORDER[loudest]) {
            *own = levels[usize::from(from)];
        }
        self.read_filters(bits, pair, 0..2)?;
        self.read_bands(bits, setup, pair, 0..2, false)?;
        for band in 0..2 {
            for ch in pair.first..=pair.second {
                read_scales(bits, &mut self.grid_1[ch][band])?;
            }
        }
        Ok(())
    }

    /// The scales of the second channel that did not come with the first's.
    fn read_second(&mut self, bits: &mut Reader, setup: &Setup, pair: &Pair) -> Result<(), Error> {
        for band in 2..rows(&SCF_TO_GRID_1, setup) {
            if usize::from(GRID_1_TO_SCF[band]) >= setup.mono.start {
                read_scales(bits, &mut self.grid_1[pair.second][band])?;
            }
        }
        for band in setup.mono.start.max(4)..setup.subbands {
            if !bits.enough(20)? {
                break;
            }
            self.average[pair.second][band - 4] = (bits.code(&LBR_BOOKS.average) as i32 - 16) as i8;
        }
        Ok(())
    }

    /// `second`: this is the part of the chunk with what the second channel
    /// lacked.
    fn read_grid_2(
        &mut self,
        bits: &mut Reader,
        setup: &Setup,
        pair: &Pair,
        bands: std::ops::Range<usize>,
        second: bool,
    ) {
        for band in bands.start..bands.end.min(rows(&SCF_TO_GRID_2, setup)) {
            for ch in pair.first..=pair.second {
                let apart = ch != pair.first && usize::from(GRID_2_TO_SCF[band]) >= setup.mono.start;
                if apart != second {
                    if !second {
                        self.grid_2[ch][band] = self.grid_2[pair.first][band];
                    }
                    continue;
                }
                let scales = &mut self.grid_2[ch][band];
                for at in (0..scales.len()).step_by(8) {
                    if bits.left() < 1 {
                        scales[at..].fill(0);
                        break;
                    }
                    let some = bits.bit();
                    let scales = &mut scales[at..at + 8];
                    if !some {
                        scales.fill(0);
                        continue;
                    }
                    for scale in scales {
                        if !bits.enough(20).unwrap_or(false) {
                            break;
                        }
                        *scale = bits.code(&LBR_BOOKS.grid_2) as u8;
                    }
                }
            }
        }
    }

    fn read_grid_3(&mut self, bits: &mut Reader, setup: &Setup, pair: &Pair, band: usize, second: bool) {
        for ch in pair.first..=pair.second {
            let apart = ch != pair.first && band + 4 >= setup.mono.start;
            if apart != second || self.grid_3_read[ch] >> band & 1 != 0 {
                continue;
            }
            for scale in &mut self.grid_3[ch][band] {
                if !bits.enough(20).unwrap_or(false) {
                    return;
                }
                *scale = (bits.code(&LBR_BOOKS.grid_3) as i32 - 16) as i8;
            }
            self.grid_3_read[ch] |= 1 << band;
        }
    }

    fn read_filters(&mut self, bits: &mut Reader, pair: &Pair, bands: std::ops::Range<usize>) -> Result<(), Error> {
        for band in bands {
            let count = if band < 2 { 2 } else { 1 };
            for ch in pair.first..=pair.second {
                if !bits.enough(32 * count)? {
                    return Ok(());
                }
                for filter in &mut self.filters[pair.frame][ch][band][..count] {
                    *filter = read_filter(bits);
                }
            }
        }
        Ok(())
    }

    /// The samples of some subbands, by their place in the chunks.
    fn read_bands(
        &mut self,
        bits: &mut Reader,
        setup: &Setup,
        pair: &Pair,
        places: std::ops::Range<usize>,
        second: bool,
    ) -> Result<(), Error> {
        for place in places {
            let band = if place < 6 {
                place
            } else if second && place < setup.mono.end {
                usize::from(self.order[place])
            } else {
                if !bits.enough(28)? {
                    break;
                }
                let band = bits.get(setup.coded_range + 3).max(6);
                self.order[place] = band as u8;
                band as usize
            };
            if band >= setup.subbands {
                return Err(DAMAGED);
            }
            if place == 12 {
                for band in 0..setup.coarse_from.saturating_sub(4) {
                    self.read_grid_3(bits, setup, pair, band, second);
                }
            } else if place < 12 && band >= 4 {
                self.read_grid_3(bits, setup, pair, band - 4, second);
            }
            if pair.is_two() {
                if !bits.enough(20)? {
                    break;
                }
                if !second || band >= setup.mono.end {
                    self.inverted[pair.index][band] = bits.get(8) as u8;
                }
                if second && band >= setup.mono.start {
                    self.swapped[pair.index][band] = bits.get(8) as u8;
                }
            }
            let level = self.levels[pair.index][place];
            if level == 0 {
                return Err(DAMAGED);
            }
            if place < setup.mono.end && band >= setup.mono.start {
                if !second {
                    self.read_samples(bits, pair.first, band, level, false);
                } else if pair.is_two() {
                    self.read_samples(bits, pair.second, band, level, true);
                }
            } else {
                self.read_samples(bits, pair.first, band, level, false);
                if pair.is_two() {
                    self.read_samples(bits, pair.second, band, level, false);
                }
            }
        }
        Ok(())
    }

    /// The samples of a subband. The ones that were cut are noise.
    fn read_samples(&mut self, bits: &mut Reader, ch: usize, band: usize, level: u8, second: bool) {
        if !bits.enough(20).unwrap_or(false) {
            return;
        }
        let out = &mut self.samples[ch][band][PAST..];
        let other = bits.bit();
        let left = bits.left().max(0) as usize;
        let done = match level {
            1 => {
                let count = (left / 8).min(SAMPLES / 8);
                for out in out.chunks_exact_mut(8).take(count) {
                    let code = bits.get(8);
                    out.iter_mut().enumerate().for_each(|(i, x)| *x = LEVEL_2A[(code >> i & 1) as usize]);
                }
                count * 8
            }
            2 if other => {
                let mut at = 0;
                while at < SAMPLES && bits.left() >= 2 {
                    out[at] = if bits.bit() { LEVEL_2B[usize::from(bits.bit())] } else { 0.0 };
                    at += 1;
                }
                at
            }
            2 => {
                let count = (left / 8).min(SAMPLES.div_ceil(5));
                for out in out.chunks_exact_mut(5).take(count) {
                    let code = PACK_5[bits.get(8) as usize];
                    // Two bits have four values and there are three levels.
                    let level = |i: usize| LEVEL_3.get(usize::from(code >> (2 * i) & 3)).copied().unwrap_or(0.0);
                    out.iter_mut().enumerate().for_each(|(i, x)| *x = level(i));
                }
                count * 5
            }
            3 => {
                let count = (left / 7).min(SAMPLES.div_ceil(3));
                for out in out.chunks_exact_mut(3).take(count) {
                    // Three digits of base five, the first one highest. The
                    // last three codes are not used, and mean silence.
                    let mut code = Some(bits.get(7) as usize).filter(|&c| c < 125).unwrap_or(62);
                    for x in out.iter_mut().rev() {
                        *x = LEVEL_5[code % 5];
                        code /= 5;
                    }
                }
                count * 3
            }
            4 => {
                let mut at = 0;
                while at < SAMPLES && bits.left() >= 6 {
                    out[at] = LEVEL_8[bits.plain_code(&LBR_BOOKS.residual)];
                    at += 1;
                }
                at
            }
            _ => {
                let count = (left / 4).min(SAMPLES);
                out[..count].iter_mut().for_each(|x| *x = LEVEL_16[bits.get(4) as usize]);
                count
            }
        };
        if second && bits.left() < 20 {
            return;
        }
        for x in out.iter_mut().take(SAMPLES).skip(done) {
            *x = noise(&mut self.random, self.noise[band]);
        }
        self.present[ch] |= 1 << band;
    }

    /// Makes of what was read the samples of the subbands of two channels.
    pub fn finish(&mut self, setup: &Setup, frame: u32, pair: usize) {
        let first = pair * 2;
        let pair = &Pair { index: pair, first, second: (first + 1).min(setup.channels - 1), frame: frame as usize % 2 };
        for ch in pair.first..=pair.second {
            self.fill_with_noise(ch, setup.subbands);
        }
        for band in 0..setup.subbands {
            for ch in pair.first..=pair.second {
                self.scale(ch, band);
            }
            if pair.is_two() {
                self.part(setup, pair, band);
            }
            if band < 3 {
                for ch in (pair.first..=pair.second).filter(|&ch| self.present[ch] >> band & 1 != 0) {
                    let [now, before] = [pair.frame, 1 - pair.frame].map(|f| &self.filters[f][ch][band]);
                    let samples = &mut self.samples[ch][band];
                    // Each one starts 16 samples late.
                    if band < 2 {
                        predict(samples, 0..16, &before[1]);
                        predict(samples, 16..80, &now[0]);
                        predict(samples, 80..128, &now[1]);
                    } else {
                        predict(samples, 0..16, &before[0]);
                        predict(samples, 16..128, &now[0]);
                    }
                }
            }
        }
        if pair.is_two() && self.stereo_read[pair.index] {
            self.spread(setup, pair);
        }
    }

    /// The subbands that did not come.
    fn fill_with_noise(&mut self, ch: usize, subbands: usize) {
        for band in (0..subbands).filter(|&band| self.present[ch] >> band & 1 == 0) {
            let (others, own) = self.samples[ch].split_at_mut(band);
            let own = &mut own[0][PAST..PAST + SAMPLES];
            if band < 2 {
                own.fill(0.0);
                continue;
            }
            for (i, x) in own.iter_mut().enumerate() {
                *x = noise(&mut self.random, self.noise[band]);
                if band >= 10 {
                    // The high ones go with some of the low ones.
                    let loud: f64 = others[2..6].iter().map(|other| other[PAST + i].abs()).sum();
                    *x *= loud * 0.25 + 0.5;
                }
            }
        }
    }

    /// Makes a subband as loud as the grids say.
    fn scale(&mut self, ch: usize, band: usize) {
        let row = usize::from(SCF_TO_GRID_1[band]);
        let (a, b) = (&self.grid_1[ch][row], &self.grid_1[ch][row + 1]);
        let (by_a, by_b) = (GRID_1_WEIGHTS[row][band], GRID_1_WEIGHTS[row + 1][band]);
        let scales: [u8; 8] = std::array::from_fn(|i| {
            let scale = u32::from(by_a) * u32::from(a[i]) + u32::from(by_b) * u32::from(b[i]) >> 7;
            match band.checked_sub(4) {
                Some(high) => {
                    (scale as i32 - i32::from(self.average[ch][high]) - i32::from(self.grid_3[ch][high][i])) as u8
                }
                None => scale as u8,
            }
        });
        let samples = &mut self.samples[ch][band][PAST..PAST + SAMPLES];
        let amplitude =
            |scale: i32| usize::try_from(scale).ok().and_then(|s| AMPLITUDE.get(s)).unwrap_or(&AMPLITUDE[56]);
        if band < 4 {
            for (samples, &scale) in samples.chunks_exact_mut(16).zip(&scales) {
                samples.iter_mut().for_each(|x| *x *= amplitude(scale.into()));
            }
        } else {
            let fine = &self.grid_2[ch][usize::from(SCF_TO_GRID_2[band])];
            for (i, (samples, &fine)) in samples.chunks_exact_mut(2).zip(fine).enumerate() {
                let gain = amplitude(i32::from(scales[i / 8]) - i32::from(fine));
                samples.iter_mut().for_each(|x| *x *= gain);
            }
        }
    }

    /// Undoes what was done to code two channels together.
    fn part(&mut self, setup: &Setup, pair: &Pair, band: usize) {
        let here = self.present[pair.second] >> band & 1 != 0;
        let (left, right) = self.samples.split_at_mut(pair.second);
        let left = left[pair.first][band][PAST..PAST + SAMPLES].chunks_exact_mut(16);
        let right = right[0][band][PAST..PAST + SAMPLES].chunks_exact_mut(16);
        for (i, (left, right)) in left.zip(right).enumerate() {
            let inverted = self.inverted[pair.index][band] >> i & 1 != 0;
            let swapped = self.swapped[pair.index][band] >> i & 1 != 0;
            let mut each = |by: fn(f64, f64) -> (f64, f64)| {
                left.iter_mut().zip(&mut *right).for_each(|(l, r)| (*l, *r) = by(*l, *r));
            };
            match (band >= setup.mono.start, here) {
                (true, true) if swapped && inverted => each(|l, r| (r, -l)),
                (true, true) if swapped => each(|l, r| (r, l)),
                (true, false) if inverted && self.stereo_read[pair.index] => each(|l, _| (l, -l)),
                (true, false) => each(|l, _| (l, l)),
                (false, true) if inverted => each(|l, r| ((l + r) * 0.5, (l - r) * 0.5)),
                _ => {}
            }
        }
    }

    /// Gives two channels that are only one their place between both.
    fn spread(&mut self, setup: &Setup, pair: &Pair) {
        let bands = setup.mono.start..setup.subbands;
        for band in bands.clone().filter(|&band| self.present[pair.second] >> band & 1 == 0) {
            for ch in pair.first..=pair.second {
                let gains = self.stereo[ch][(band - bands.start) / 4].map(|g| STEREO[usize::from(g)]);
                let samples = self.samples[ch][band][PAST..PAST + SAMPLES].chunks_exact_mut(32);
                for (samples, gains) in samples.zip(gains.windows(2)) {
                    for (i, x) in samples.iter_mut().enumerate() {
                        *x *= (32 - i) as f64 * gains[0] + i as f64 * gains[1];
                    }
                }
            }
        }
    }
}

/// Two channels coded together, or one alone, which is both.
struct Pair {
    index: usize,
    first: usize,
    second: usize,
    /// Which of the last two frames this one is.
    frame: usize,
}

impl Pair {
    fn is_two(&self) -> bool {
        self.first != self.second
    }
}

/// Rows of a grid that the subbands of this stream need.
fn rows(grid: &[u8; SUBBANDS], setup: &Setup) -> usize {
    usize::from(grid[setup.subbands - 1]) + 1
}

fn noise(random: &mut i32, scale: f64) -> f64 {
    *random = random.wrapping_mul(1103515245).wrapping_add(12345);
    f64::from(*random) * scale
}

/// Eight scales along the frame: some of them, and lines between them.
fn read_scales(bits: &mut Reader, out: &mut [u8; 8]) -> Result<(), Error> {
    let books = &*LBR_BOOKS;
    // Those that were cut are zeros.
    if !bits.enough(20)? {
        return Ok(());
    }
    let mut last = bits.code(&books.first_amp) as i32;
    let mut at = 0;
    while at < 7 {
        out[at] = last as u8;
        if !bits.enough(20)? {
            return Ok(());
        }
        let ahead = bits.code(&books.approx) as usize + 1;
        if ahead > 7 - at {
            return Err(DAMAGED);
        }
        if !bits.enough(20)? {
            return Ok(());
        }
        let change = bits.code(&books.amp) as i32;
        let change = if change & 1 != 0 { change + 1 >> 1 } else { -(change >> 1) };
        for i in 1..ahead {
            out[at + i] = (last + change * i as i32 / ahead as i32) as u8;
        }
        last += change;
        at += ahead;
    }
    out[7] = last as u8;
    Ok(())
}

/// The coefficients come as reflection ones, over their arcsine.
fn read_filter(bits: &mut Reader) -> Filter {
    let mut filter = [0.0; 8];
    for i in 0..8usize {
        let code = f64::from(bits.get(4)) - 8.0;
        let by = (code * std::f64::consts::PI / if code < 0.0 { 17.0 } else { 15.0 }).sin();
        for j in 0..i.div_ceil(2) {
            let (a, b) = (filter[j], filter[i - 1 - j]);
            filter[j] = a + by * b;
            filter[i - 1 - j] = b + by * a;
        }
        filter[i] = by;
    }
    filter
}

fn predict(samples: &mut [f64], range: std::ops::Range<usize>, by: &Filter) {
    for i in PAST + range.start..PAST + range.end {
        let sum: f64 = samples[i - 8..i].iter().rev().zip(by).map(|(x, c)| x * c).sum();
        samples[i] -= sum;
    }
}
