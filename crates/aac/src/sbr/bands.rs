//! How SBR divides the frequencies (4.6.18.3): from a few numbers of its
//! header, the bands of the envelope, of the noise and of the limiter, and
//! which low bands are copied to which high ones. The way is that of FFmpeg's
//! `aacsbr_template.c` (LGPL-2.1+).

use super::tables;
use crate::bits::Bits;

/// What is not said again in each packet.
#[derive(Clone, PartialEq)]
pub struct Header {
    /// The levels go in steps of 3 dB and not of 1.5.
    pub coarse: bool,
    pub spectrum: Spectrum,
    pub limiter_bands: usize,
    pub limiter_gain: usize,
    /// The level is measured in each subband and not in each band.
    pub each: bool,
    pub smooth: bool,
}

/// What the bands come from.
#[derive(Clone, PartialEq)]
pub struct Spectrum {
    start: usize,
    stop: usize,
    crossover: usize,
    scale: usize,
    alter: bool,
    noise: usize,
}

impl Header {
    pub fn read(bits: &mut Bits) -> Header {
        let coarse = bits.bit();
        let mut spectrum = Spectrum {
            start: bits.get(4) as usize,
            stop: bits.get(4) as usize,
            crossover: bits.get(3) as usize,
            scale: 2,
            alter: true,
            noise: 2,
        };
        bits.skip(2);
        let (more, limits) = (bits.bit(), bits.bit());
        if more {
            spectrum.scale = bits.get(2) as usize;
            spectrum.alter = bits.bit();
            spectrum.noise = bits.get(2) as usize;
        }
        let mut header = Header { coarse, spectrum, limiter_bands: 2, limiter_gain: 2, each: true, smooth: false };
        if limits {
            header.limiter_bands = bits.get(2) as usize;
            header.limiter_gain = bits.get(2) as usize;
            header.each = bits.bit();
            header.smooth = !bits.bit();
        }
        header
    }
}

/// Low subbands copied to high ones.
#[derive(Clone, Copy)]
pub struct Patch {
    pub from: usize,
    pub count: usize,
}

/// Bands as their edges, in subbands: one more than bands there are.
#[derive(Clone)]
pub struct Bands {
    /// Where the master table starts: below it the low band is predicted.
    pub first: usize,
    /// The envelope's bands, wide and narrow. They start where SBR does.
    pub envelope: [Vec<usize>; 2],
    pub noise: Vec<usize>,
    pub limiter: Vec<usize>,
    pub patches: Vec<Patch>,
}

impl Bands {
    /// None if the numbers are not possible ones. `rate` is that of the
    /// output of SBR.
    pub fn new(header: &Header, rate: u32) -> Option<Bands> {
        let spectrum = &header.spectrum;
        let (master, last) = master(spectrum, rate)?;
        let first = master[0];
        let narrow = master.get(spectrum.crossover..).filter(|b| b.len() > 1)?.to_vec();
        let (start, stop) = (narrow[0], narrow[narrow.len() - 1]);
        if stop > 64 || start > 32 {
            return None;
        }
        // Every other edge, counted from the top.
        let odd = (narrow.len() - 1) % 2;
        let mut wide = vec![start];
        wide.extend(narrow.iter().skip(2 - odd).step_by(2));
        let count = (spectrum.noise as f64 * (last as f64 / start as f64).log2()).round().max(1.0) as usize;
        if count > 5 {
            return None;
        }
        let mut noise = vec![start];
        let mut at = 0;
        for band in 0..count {
            at += (wide.len() - 1 - at) / (count - band);
            noise.push(wide[at]);
        }
        let patches = patches(&master, start, stop, rate)?;
        let mut bands = Bands { first, envelope: [wide, narrow], noise, limiter: Vec::new(), patches };
        bands.limit(header.limiter_bands);
        Some(bands)
    }

    pub fn start(&self) -> usize {
        self.envelope[1][0]
    }

    /// Subbands that SBR makes.
    pub fn width(&self) -> usize {
        self.envelope[1][self.envelope[1].len() - 1] - self.start()
    }

    /// The limiter's bands: about so many per octave, and never across two
    /// patches.
    pub fn limit(&mut self, choice: usize) {
        let wide = &self.envelope[0];
        if choice == 0 {
            self.limiter = vec![wide[0], wide[wide.len() - 1]];
            return;
        }
        let ratio = 2f64.powf(0.49 / [1.2, 2.0, 3.0][choice - 1]);
        let mut borders = vec![wide[0]];
        for patch in &self.patches {
            borders.push(borders[borders.len() - 1] + patch.count);
        }
        // The end is one, even if the last patch was left out for being
        // small: else no band would reach it.
        let end = borders.len() - 1;
        borders[end] = wide[wide.len() - 1];
        let mut edges = wide.clone();
        edges.extend(&borders[1..borders.len() - 1]);
        edges.sort_unstable();
        let mut kept = vec![edges[0]];
        for &edge in &edges[1..] {
            let last = kept[kept.len() - 1];
            if edge as f64 >= last as f64 * ratio {
                kept.push(edge);
            } else if edge == last || !borders.contains(&edge) {
                continue;
            } else if !borders.contains(&last) {
                let at = kept.len() - 1;
                kept[at] = edge;
            } else {
                kept.push(edge);
            }
        }
        self.limiter = kept;
    }
}

/// The widths of `count` bands between two subbands, each wider than the last
/// by the same ratio, in order of size.
fn widths(from: usize, to: usize, count: usize) -> Vec<usize> {
    let edge = |i: usize| (from as f64 * (to as f64 / from as f64).powf(i as f64 / count as f64)).round() as usize;
    let mut widths: Vec<usize> = (0..count).map(|i| edge(i + 1) - edge(i)).collect();
    widths.sort_unstable();
    widths
}

/// The bands that all the others are taken from, and where they were meant
/// to end.
fn master(spectrum: &Spectrum, rate: u32) -> Option<(Vec<usize>, usize)> {
    let offsets = match rate {
        16000 => &tables::START[0],
        22050 => &tables::START[1],
        24000 => &tables::START[2],
        32000 => &tables::START[3],
        44100 | 48000 | 64000 => &tables::START[4],
        88200 | 96000 | 128000 | 176400 | 192000 => &tables::START[5],
        _ => return None,
    };
    let lowest = match rate {
        ..32000 => 3000,
        32000..64000 => 4000,
        _ => 5000,
    };
    let subband = |frequency: u32, of: u32| ((frequency * of + rate / 2) / rate) as usize;
    let first = subband(lowest, 128).checked_add_signed(isize::from(offsets[spectrum.start]))?;
    let last = match spectrum.stop {
        14 => 2 * first,
        15 => 3 * first,
        stop => {
            let from = subband(lowest, 256);
            from + widths(from, 64, 13)[..stop].iter().sum::<usize>()
        }
    };
    let last = last.min(64);
    let most = match rate {
        ..=32000 => 48,
        44100 => 35,
        _ => 32,
    };
    if first == 0 || last <= first || last - first > most {
        return None;
    }
    let mut widths = if spectrum.scale == 0 {
        let step = 1 + usize::from(spectrum.alter);
        let count = if step == 1 { (last - first) / 2 * 2 } else { (last - first + 2) / 4 * 2 };
        if count == 0 {
            return None;
        }
        let mut each = vec![step; count];
        match (last - first) as isize - (count * step) as isize {
            0 => {}
            1.. => each[count - 1] += 1,
            less => {
                each[0] -= 1;
                each[1] -= usize::from(less < -1);
            }
        }
        each
    } else {
        let octave = (14 - 2 * spectrum.scale) as f64 / 2.0;
        let count =
            |from: usize, to: usize, warp: f64| 2 * (octave / warp * (to as f64 / from as f64).log2()).round() as usize;
        // Over about an octave, two halves, the upper one with wider bands.
        let middle = if 49 * last > 110 * first { 2 * first } else { last };
        let mut low = widths(first, middle, count(first, middle, 1.0));
        if middle < last {
            let mut high = widths(middle, last, count(middle, last, if spectrum.alter { 1.3 } else { 1.0 }));
            let (&widest, end) = (low.last()?, high.len().checked_sub(1)?);
            if high[0] < widest {
                let change = (widest - high[0]).min((high[end] - high[0]) / 2);
                high[0] += change;
                high[end] -= change;
                high.sort_unstable();
            }
            low.extend(high);
        }
        low
    };
    if widths.is_empty() || widths.contains(&0) {
        return None;
    }
    let mut at = first;
    widths.iter_mut().for_each(|w| {
        at += *w;
        *w = at;
    });
    widths.insert(0, first);
    Some((widths, last))
}

/// Fills from `start` to `stop` with copies of what is below.
fn patches(master: &[usize], start: usize, stop: usize, rate: u32) -> Option<Vec<Patch>> {
    let first = master[0];
    let goal = ((1000 * 2048 + rate / 2) / rate) as usize;
    let mut k = if goal < stop { master.iter().position(|&b| b >= goal)? } else { master.len() - 1 };
    let (mut from, mut top) = (start, first);
    let mut patches = Vec::new();
    let mut last = None;
    loop {
        if last == Some((k, top)) || patches.len() > 5 {
            return None;
        }
        last = Some((k, top));
        // The highest edge that what is below reaches to. Even and odd
        // subbands are mirrored, so they must stay so.
        let reached = |edge: &&usize| **edge + 1 + (**edge + first) % 2 <= first + top;
        let edge = *master[..=k].iter().rev().find(reached)?;
        let odd = (edge + first) % 2;
        let count = edge.saturating_sub(from);
        if count > 0 {
            patches.push(Patch { from: (first - odd).checked_sub(count)?, count });
            (from, top) = (edge, edge);
        } else {
            top = start;
        }
        if master[k] < edge + 3 {
            k = master.len() - 1;
        }
        if edge == stop {
            break;
        }
    }
    if patches.len() > 1 && patches[patches.len() - 1].count < 3 {
        patches.pop();
    }
    Some(patches)
}
