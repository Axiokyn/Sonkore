//! The coefficients of each band, at an energy of one (sections 4.3.4 and
//! 4.3.5). A band with many bits is halved until each part fits in one shape;
//! one without bits repeats what a lower band has.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, SQRT_2};

use super::allocation::Allocation;
use super::energy::Energies;
use super::pulses::{Spread, WIDEST, noise, normalise, shape};
use super::tables::{COST_INDEX, COSTS, EDGES, EXP2_EIGHTHS, HADAMARD_ORDER, JOIN_BITS, LOG_WIDTH, SPLIT_BITS};
use super::{BANDS, Span, TOP};
use crate::range::{Range, bits_of};

/// What decoding the bands leaves for the next steps.
pub struct Bands {
    /// Coefficients of both channels.
    pub x: [Vec<f64>; 2],
    /// Which short blocks of each band have something, per channel.
    pub filled: [[u32; BANDS]; 2],
    /// The bands so far at an energy of one per coefficient, to repeat them.
    past: [Vec<f64>; 2],
}

/// How the whole frame is coded.
pub struct Shapes<'a> {
    pub allocation: &'a Allocation,
    pub spread: Spread,
    /// Short blocks; one if the frame is a single long one.
    pub blocks: usize,
    /// Change of time and frequency resolution of each band.
    pub resolution: [i32; BANDS],
    /// Eighths of a bit that shapes may reach.
    pub total: i32,
    /// Ignores a side channel in reverse: what a mono output wants.
    pub never_invert: bool,
}

struct Coder<'r, 'p> {
    range: &'r mut Range<'p>,
    seed: &'r mut u32,
    /// Eighths of a bit left for this band.
    left: i32,
    band: usize,
    resolution: i32,
    spread: Spread,
    intensity: usize,
    never_invert: bool,
}

/// How energy is divided between two halves of a band, or two channels.
struct Angle {
    /// From 0, all in the first, to 16384.
    theta: i32,
    first: f64,
    second: f64,
    /// Bits that go to the first rather than to the second.
    tilt: i32,
    inverted: bool,
    spent: i32,
}

/// Rounded product, in 1/32768.
fn part(a: i32, b: i32) -> i32 {
    (16384 + a * b) >> 15
}

/// The cosine the bit allocation is made with: the same integer everywhere.
fn exact_cos(x: i32) -> i32 {
    let square = (4096 + x * x) >> 13;
    1 + (32767 - square) + part(square, -7651 + part(square, 8277 + part(-626, square)))
}

/// log2 of a tangent in 1/2048, also for the allocation alone.
fn exact_log2_tan(sin: i32, cos: i32) -> i32 {
    let (cos_bits, sin_bits) = (bits_of(cos as u32) as i32, bits_of(sin as u32) as i32);
    let cos = cos << (15 - cos_bits);
    let sin = sin << (15 - sin_bits);
    let curve = |x| part(x, part(x, -2597) + 7932);
    (sin_bits - cos_bits) * 2048 + curve(sin) - curve(cos)
}

/// The costs of one more pulse each in a band of this size.
fn costs(band: usize, log: i32) -> &'static [u8] {
    let start = &COSTS[COST_INDEX[(log + 1) as usize][band].max(0) as usize..];
    &start[..=start[0] as usize]
}

/// The most pulses that cost about `bits`, as an index in `costs`.
fn affordable(costs: &[u8], bits: i32) -> usize {
    let bits = bits - 1;
    let cost = |i: usize| if i == 0 { -1 } else { costs[i] as i32 };
    let (mut low, mut high) = (0, costs.len() - 1);
    for _ in 0..6 {
        let middle = (low + high + 1) >> 1;
        if costs[middle] as i32 >= bits {
            high = middle;
        } else {
            low = middle;
        }
    }
    if bits - cost(low) <= costs[high] as i32 - bits { low } else { high }
}

fn cost_of(costs: &[u8], index: usize) -> i32 {
    if index == 0 { 0 } else { costs[index] as i32 + 1 }
}

/// Sums and differences of neighbours: trades time for frequency resolution.
fn haar(x: &mut [f64], stride: usize) {
    for pair in x.chunks_exact_mut(2 * stride) {
        let (a, b) = pair.split_at_mut(stride);
        for (a, b) in a.iter_mut().zip(b) {
            let (p, q) = (*a * FRAC_1_SQRT_2, *b * FRAC_1_SQRT_2);
            *a = p + q;
            *b = p - q;
        }
    }
}

/// Where each interleaved block goes when they are put one after another.
fn block_order(blocks: usize, hadamard: bool, i: usize) -> usize {
    if hadamard { HADAMARD_ORDER[blocks - 2 + i] as usize } else { i }
}

fn split_blocks(x: &mut [f64], blocks: usize, hadamard: bool) {
    let mut whole = [0.0; WIDEST];
    let whole = &mut whole[..x.len()];
    whole.copy_from_slice(x);
    let size = x.len() / blocks;
    for i in 0..blocks {
        let at = block_order(blocks, hadamard, i) * size;
        for (x, &from) in x[at..at + size].iter_mut().zip(whole[i..].iter().step_by(blocks)) {
            *x = from;
        }
    }
}

fn join_blocks(x: &mut [f64], blocks: usize, hadamard: bool) {
    let mut apart = [0.0; WIDEST];
    let apart = &mut apart[..x.len()];
    apart.copy_from_slice(x);
    let size = x.len() / blocks;
    for i in 0..blocks {
        let at = block_order(blocks, hadamard, i) * size;
        for (x, &from) in x[i..].iter_mut().step_by(blocks).zip(&apart[at..at + size]) {
            *x = from;
        }
    }
}

/// Left and right from the shape of the middle and that of the side, which has
/// its gain in it.
fn merge(x: &mut [f64], y: &mut [f64], middle: f64) {
    let (mut cross, mut side) = (0.0, 0.0);
    for (x, y) in x.iter().zip(y.iter()) {
        cross += x * y;
        side += y * y;
    }
    let both = middle * middle + side;
    let (left, right) = (both - 2.0 * middle * cross, both + 2.0 * middle * cross);
    if left < 6e-4 || right < 6e-4 {
        y.copy_from_slice(x);
        return;
    }
    let (left, right) = (1.0 / left.sqrt(), 1.0 / right.sqrt());
    for (x, y) in x.iter_mut().zip(y) {
        let (m, s) = (middle * *x, *y);
        *x = left * (m - s);
        *y = right * (m + s);
    }
}

fn all(blocks: usize) -> u32 {
    (1 << blocks) - 1
}

impl Coder<'_, '_> {
    /// `n` coefficients in each half; `before` blocks in the whole band.
    fn angle(&mut self, n: usize, bits: i32, before: usize, log: i32, stereo: bool) -> Angle {
        let most = LOG_WIDTH[self.band] as i32 + log * 8;
        let steps = if stereo && self.band >= self.intensity {
            1
        } else {
            let offset = (most >> 1) - if stereo && n == 2 { 16 } else { 4 };
            let sizes = 2 * n as i32 - if stereo && n == 2 { 2 } else { 1 };
            let bits = (bits - most - 32).min((bits + sizes * offset) / sizes).min(64);
            if bits < 4 { 1 } else { (((EXP2_EIGHTHS[(bits & 7) as usize] >> (14 - (bits >> 3))) + 1) >> 1) << 1 }
        };
        let start = self.range.tell_eighths();
        let mut theta = 0;
        let mut inverted = false;
        if steps != 1 {
            let half = steps as u32 / 2;
            theta = if stereo && n > 2 {
                // Three times as likely below the middle.
                let total = 3 * (half + 1) + half;
                let edge = 3 * (half + 1);
                let at = self.range.place(total);
                let x = if at < edge { at / 3 } else { half + 1 + at - edge };
                let low = if x <= half { 3 * x } else { x - 1 - half + edge };
                self.range.take(low, low + if x <= half { 3 } else { 1 }, total);
                x
            } else if before > 1 || stereo {
                self.range.uniform(steps as u32 + 1)
            } else {
                // More likely the nearer to the middle.
                let steps = steps as u32;
                let total = (half + 1) * (half + 1);
                let at = self.range.place(total);
                let (x, low, size) = if at < half * (half + 1) / 2 {
                    let x = ((8 * at + 1).isqrt() - 1) / 2;
                    (x, x * (x + 1) / 2, x + 1)
                } else {
                    let x = (2 * (steps + 1) - (8 * (total - at - 1) + 1).isqrt()) / 2;
                    (x, total - (steps + 1 - x) * (steps + 2 - x) / 2, steps + 1 - x)
                };
                self.range.take(low, low + size, total);
                x
            } as i32
                * 16384
                / steps;
        } else if stereo && bits > 16 && self.left > 16 {
            inverted = self.range.bit(2) && !self.never_invert;
        }
        let spent = self.range.tell_eighths() - start;
        let (second, first) = match theta {
            0 => (0.0, 1.0),
            16384 => (1.0, 0.0),
            _ => (FRAC_PI_2 * theta as f64 / 16384.0).sin_cos(),
        };
        let tilt = match theta {
            0 => -16384,
            16384 => 16384,
            _ => part((n as i32 - 1) << 7, exact_log2_tan(exact_cos(16384 - theta), exact_cos(theta))),
        };
        Angle { theta, first, second, tilt, inverted, spent }
    }

    /// Part of a band, already ordered in time, at an energy of `gain` squared.
    /// `low` is what to repeat if there are no bits, and `fill` which of its
    /// blocks have something. Gives which blocks of this have.
    fn piece(
        &mut self,
        x: &mut [f64],
        mut bits: i32,
        blocks: usize,
        low: Option<&[f64]>,
        log: i32,
        gain: f64,
        mut fill: u32,
    ) -> u32 {
        let costs = costs(self.band, log);
        if log < 0 || x.len() <= 2 || bits <= costs[costs.len() - 1] as i32 + 12 {
            return self.leaf(x, bits, blocks, low, costs, gain, fill);
        }
        let n = x.len() / 2;
        let log = log - 1;
        if blocks == 1 {
            fill = fill & 1 | fill << 1;
        }
        let half = blocks.div_ceil(2);
        let angle = self.angle(n, bits, blocks, log, false);
        bits -= angle.spent;
        fill = mask_fill(fill, angle.theta, half);
        let mut tilt = angle.tilt;
        if blocks > 1 && angle.theta & 0x3fff != 0 {
            // A loud part hides what is next to it in time.
            if angle.theta > 8192 {
                tilt -= tilt >> (4 - log);
            } else {
                tilt = (tilt + ((n as i32) << 3 >> (5 - log))).min(0);
            }
        }
        self.left -= angle.spent;
        let (x, y) = x.split_at_mut(n);
        let (low_x, low_y) = low.map(|low| low.split_at(n)).unzip();
        let (gain_x, gain_y) = (gain * angle.first, gain * angle.second);
        let shift = blocks >> 1;
        self.shared(
            bits,
            &angle,
            tilt,
            |coder, bits| coder.piece(x, bits, half, low_x, log, gain_x, fill),
            |coder, bits| coder.piece(y, bits, half, low_y, log, gain_y, fill >> half) << shift,
        )
    }

    /// Decodes two halves, first the one with more bits, and lets the other
    /// have most of what that one did not use.
    fn shared(
        &mut self,
        bits: i32,
        angle: &Angle,
        tilt: i32,
        mut first: impl FnMut(&mut Self, i32) -> u32,
        mut second: impl FnMut(&mut Self, i32) -> u32,
    ) -> u32 {
        let mut first_bits = ((bits - tilt) / 2).min(bits).max(0);
        let mut second_bits = bits - first_bits;
        let before = self.left;
        if first_bits >= second_bits {
            let filled = first(self, first_bits);
            let unused = first_bits - (before - self.left);
            if unused > 24 && angle.theta != 0 {
                second_bits += unused - 24;
            }
            filled | second(self, second_bits)
        } else {
            let filled = second(self, second_bits);
            let unused = second_bits - (before - self.left);
            if unused > 24 && angle.theta != 16384 {
                first_bits += unused - 24;
            }
            filled | first(self, first_bits)
        }
    }

    fn leaf(
        &mut self,
        x: &mut [f64],
        bits: i32,
        blocks: usize,
        low: Option<&[f64]>,
        costs: &[u8],
        gain: f64,
        fill: u32,
    ) -> u32 {
        let mut index = affordable(costs, bits);
        self.left -= cost_of(costs, index);
        while self.left < 0 && index > 0 {
            self.left += cost_of(costs, index);
            index -= 1;
            self.left -= cost_of(costs, index);
        }
        if index > 0 {
            let pulses = if index < 8 { index } else { (8 + (index & 7)) << ((index >> 3) - 1) };
            return shape(self.range, x, pulses, self.spread, blocks, gain);
        }
        let fill = fill & all(blocks);
        if fill == 0 {
            x.fill(0.0);
            return 0;
        }
        let filled = match low {
            Some(low) => {
                for (x, low) in x.iter_mut().zip(low) {
                    // A little noise, so that silence does not stay silent.
                    let sign = if noise(self.seed) & 0x8000 != 0 { 1.0 } else { -1.0 };
                    *x = low + sign / 256.0;
                }
                fill
            }
            None => {
                for x in x.iter_mut() {
                    *x = (noise(self.seed) as i32 >> 20) as f64;
                }
                all(blocks)
            }
        };
        normalise(x, gain);
        filled
    }

    /// A band of one coefficient is only a sign.
    fn sign(&mut self, x: &mut f64) {
        let mut negative = false;
        if self.left >= 8 {
            negative = self.range.bits(1) != 0;
            self.left -= 8;
        }
        *x = if negative { -1.0 } else { 1.0 };
    }

    /// A band of one channel.
    fn band(
        &mut self,
        x: &mut [f64],
        bits: i32,
        blocks: usize,
        mut low: Option<&mut [f64]>,
        log: i32,
        gain: f64,
        mut fill: u32,
    ) -> u32 {
        if x.len() == 1 {
            self.sign(&mut x[0]);
            return 1;
        }
        let long = blocks == 1;
        // More frequency resolution joins short blocks; more of time splits them.
        let joins = self.resolution.max(0) as usize;
        for k in 0..joins {
            if let Some(low) = &mut low {
                haar(low, 1 << k);
            }
            fill = (JOIN_BITS[(fill & 15) as usize] | JOIN_BITS[(fill >> 4 & 15) as usize] << 2) as u32;
        }
        let mut blocks = blocks >> joins;
        let mut splits = 0;
        while (x.len() / blocks) & 1 == 0 && splits < -self.resolution {
            if let Some(low) = &mut low {
                haar(low, blocks);
            }
            fill |= fill << blocks;
            blocks <<= 1;
            splits += 1;
        }
        let in_time = blocks > 1;
        if in_time && let Some(low) = &mut low {
            split_blocks(low, blocks << joins, long);
        }
        let mut filled = self.piece(x, bits, blocks, low.as_deref(), log, gain, fill);
        if in_time {
            join_blocks(x, blocks << joins, long);
        }
        for _ in 0..splits {
            blocks >>= 1;
            filled |= filled >> blocks;
            haar(x, blocks);
        }
        for k in 0..joins {
            filled = SPLIT_BITS[(filled & 15) as usize] as u32;
            haar(x, 1 << k);
        }
        filled & all(blocks << joins)
    }

    /// A band of two channels as their middle and side.
    fn pair(
        &mut self,
        x: &mut [f64],
        y: &mut [f64],
        mut bits: i32,
        blocks: usize,
        low: Option<&mut [f64]>,
        log: i32,
        fill: u32,
        out: &mut [f64],
    ) -> u32 {
        let n = x.len();
        if n == 1 {
            self.sign(&mut x[0]);
            self.sign(&mut y[0]);
            keep(x, out);
            return 1;
        }
        let angle = self.angle(n, bits, blocks, log, true);
        bits -= angle.spent;
        self.left -= angle.spent;
        let filled;
        if n == 2 {
            // The side is at a right angle to the middle: only its sign is left.
            let signed = angle.theta != 0 && angle.theta != 16384;
            let mut sign = 1.0;
            if signed {
                self.left -= 8;
                bits -= 8;
                sign = 1.0 - 2.0 * self.range.bits(1) as f64;
            }
            {
                let (a, b) = if angle.theta > 8192 { (&mut *y, &mut *x) } else { (&mut *x, &mut *y) };
                filled = self.band(a, bits, blocks, low, log, 1.0, fill);
                keep(a, out);
                b[0] = -sign * a[1];
                b[1] = sign * a[0];
            }
            for (x, y) in x.iter_mut().zip(y.iter_mut()) {
                let (m, s) = (angle.first * *x, angle.second * *y);
                *x = m - s;
                *y = m + s;
            }
        } else {
            let fill = mask_fill(fill, angle.theta, blocks);
            let mut low = low;
            filled = self.shared(
                bits,
                &angle,
                angle.tilt,
                |coder, bits| coder.band(x, bits, blocks, low.as_deref_mut(), log, 1.0, fill),
                |coder, bits| coder.band(y, bits, blocks, None, log, angle.second, fill >> blocks),
            );
            keep(x, out);
            merge(x, y, angle.first);
        }
        if angle.inverted {
            y.iter_mut().for_each(|y| *y = -*y);
        }
        filled
    }
}

/// Only one half has something if the other has no energy.
fn mask_fill(fill: u32, theta: i32, blocks: usize) -> u32 {
    match theta {
        0 => fill & all(blocks),
        16384 => fill & all(blocks) << blocks,
        _ => fill,
    }
}

/// Saves a band at an energy of one per coefficient.
fn keep(x: &[f64], out: &mut [f64]) {
    let scale = (x.len() as f64).sqrt();
    for (out, x) in out.iter_mut().zip(x) {
        *out = scale * x;
    }
}

/// What to repeat, where it can be worked on.
fn copy<'a>(past: &[f64], from: Option<usize>, low: &'a mut [f64]) -> Option<&'a mut [f64]> {
    let from = from?;
    low.copy_from_slice(&past[from..from + low.len()]);
    Some(low)
}

impl Bands {
    pub fn new() -> Bands {
        let empty = || [vec![0.0; TOP * 8], vec![0.0; TOP * 8]];
        Bands { x: empty(), filled: [[0; BANDS]; 2], past: empty() }
    }

    pub fn decode(&mut self, range: &mut Range, seed: &mut u32, span: &Span, shapes: &Shapes) {
        let allocation = shapes.allocation;
        let blocks = shapes.blocks;
        let edge = |band: usize| (EDGES[band] as usize) << span.log;
        let first = edge(span.start);
        let [past_x, past_y] = &mut self.past;
        let [x, y] = &mut self.x;
        let mut coder = Coder {
            range,
            seed,
            left: 0,
            band: 0,
            resolution: 0,
            spread: shapes.spread,
            intensity: allocation.intensity,
            never_invert: shapes.never_invert,
        };
        let mut balance = allocation.balance;
        let mut dual = allocation.dual;
        // The band up to which there is something worth repeating.
        let mut source = 0;
        let mut worth = true;
        for band in span.bands() {
            let here = edge(band)..edge(band + 1);
            let n = here.len();
            let tell = coder.range.tell_eighths();
            if band != span.start {
                balance -= tell;
            }
            coder.band = band;
            coder.resolution = shapes.resolution[band];
            coder.left = shapes.total - tell - 1;
            let mut bits = 0;
            if band < allocation.coded {
                let share = balance / (allocation.coded - band).min(3) as i32;
                bits = (allocation.shape[band] + share).min(coder.left + 1).clamp(0, 16383);
            }

            let second = band == span.start + 1;
            if (edge(band) >= first + n || second) && (worth || source == 0) {
                source = band;
            }
            if second {
                // The second band of a hybrid frame is wider than the first:
                // part of that one is repeated twice (RFC 8251, section 9).
                let (middle, end) = (edge(band), edge(band + 1));
                let more = (end - middle).saturating_sub(middle - first);
                for past in [&mut *past_x, &mut *past_y] {
                    past.copy_within(middle - more..middle, middle);
                }
            }
            let mut from = None;
            let mut fill = [all(blocks); 2];
            if source != 0 && (shapes.spread != Spread::Aggressive || blocks > 1 || coder.resolution < 0) {
                // Never the same twice within a band.
                let low = first.max(edge(source).saturating_sub(n));
                from = Some(low);
                let start = (0..source).rev().find(|&b| edge(b) <= low).unwrap_or(0);
                let end = (source..band).find(|&b| edge(b) >= low + n).unwrap_or(band).max(start + 1);
                fill = std::array::from_fn(|c| {
                    self.filled[c.min(span.channels - 1)][start..end].iter().fold(0, |all, filled| all | filled)
                });
            }
            if dual && band == allocation.intensity {
                dual = false;
                for (x, y) in past_x[first..here.start].iter_mut().zip(&past_y[first..here.start]) {
                    *x = 0.5 * (*x + y);
                }
            }

            let mut low = [0.0; WIDEST];
            let log = span.log as i32;
            let filled = if span.channels == 1 || dual {
                let share = if dual { bits / 2 } else { bits };
                let x = &mut x[here.clone()];
                let mut filled =
                    [coder.band(x, share, blocks, copy(past_x, from, &mut low[..n]), log, 1.0, fill[0]); 2];
                keep(x, &mut past_x[here.clone()]);
                if dual {
                    let y = &mut y[here.clone()];
                    filled[1] = coder.band(y, share, blocks, copy(past_y, from, &mut low[..n]), log, 1.0, fill[1]);
                    keep(y, &mut past_y[here.clone()]);
                }
                filled
            } else {
                let low = copy(past_x, from, &mut low[..n]);
                let (x, y) = (&mut x[here.clone()], &mut y[here.clone()]);
                [coder.pair(x, y, bits, blocks, low, log, fill[0] | fill[1], &mut past_x[here.clone()]); 2]
            };
            for (all, filled) in self.filled.iter_mut().zip(filled) {
                all[band] = filled & 255;
            }
            balance += allocation.shape[band] + tell;
            worth = bits > (n as i32) << 3;
        }
    }

    /// Fills with noise the short blocks that were left without anything while
    /// the band has energy, which would sound as holes (section 4.3.5).
    pub fn fill_holes(
        &mut self,
        span: &Span,
        allocation: &Allocation,
        energies: &Energies,
        before: [&Energies; 2],
        mut seed: u32,
    ) {
        for band in span.bands() {
            let width = (EDGES[band + 1] - EDGES[band]) as usize;
            let size = width << span.log;
            let at = (EDGES[band] as usize) << span.log;
            let depth = (1 + allocation.shape[band]) / size as i32;
            let most = 0.5 * (-0.125 * depth as f64).exp2();
            for c in 0..span.channels {
                let past = |energies: &Energies| match span.channels {
                    1 => energies[0][band].max(energies[1][band]),
                    _ => energies[c][band],
                };
                let fall = (energies[c][band] - past(before[0]).min(past(before[1]))).max(0.0);
                let short = if span.log == 3 { SQRT_2 } else { 1.0 };
                let level = (2.0 * (-fall).exp2() * short).min(most) / (size as f64).sqrt();
                let x = &mut self.x[c][at..at + size];
                let mut changed = false;
                for block in 0..1 << span.log {
                    if self.filled[c][band] & 1 << block == 0 {
                        for x in x[block..].iter_mut().step_by(1 << span.log) {
                            *x = if noise(&mut seed) & 0x8000 != 0 { level } else { -level };
                        }
                        changed = true;
                    }
                }
                if changed {
                    normalise(x, 1.0);
                }
            }
        }
    }
}
