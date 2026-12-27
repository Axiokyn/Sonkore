//! Apple Lossless, one packet at a time (MP4 and CAF carry them), written
//! after Apple's own decoder.

use crate::bits::HighBits;
use crate::{Result, invalid, unsupported};

/// Its "magic cookie".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Frames of sound in a packet (the last one may have fewer).
    pub block: usize,
    pub bits: u32,
    /// The three numbers that tune the entropy coder.
    pb: u32,
    mb: u32,
    kb: u32,
    pub channels: usize,
    pub rate: u32,
}

/// Longest packet taken: the encoder's own is 4096.
const LONGEST: usize = 1 << 16;

impl Config {
    /// As it is in the file, alone or inside the 'frma' and 'alac' atoms
    /// that older programs left around it.
    pub fn parse(mut cookie: &[u8]) -> Result<Config> {
        for atom in [b"frma", b"alac"] {
            if cookie.get(4..8) == Some(atom) {
                cookie = cookie.get(12..).unwrap_or_default();
            }
        }
        let Some(c) = cookie.first_chunk::<24>() else { return invalid("ALAC with no description") };
        let u32_at = |at: usize| u32::from_be_bytes([c[at], c[at + 1], c[at + 2], c[at + 3]]);
        let config = Config {
            block: u32_at(0) as usize,
            bits: u32::from(c[5]),
            pb: u32::from(c[6]),
            mb: u32::from(c[7]),
            kb: u32::from(c[8]),
            channels: usize::from(c[9]),
            rate: u32_at(20),
        };
        if c[4] > 0 || !matches!(config.bits, 16 | 20 | 24 | 32) {
            return unsupported(format!("ALAC of version {}, {} bits", c[4], config.bits));
        }
        if !(1..=LONGEST).contains(&config.block)
            || !(1..=8).contains(&config.channels)
            || !(1..=16).contains(&config.kb)
        {
            return invalid("ALAC with a description that makes no sense");
        }
        Ok(config)
    }
}

/// Where each channel goes: they come centre first and the low one last.
const ORDER: [&[usize]; 8] = [
    &[0],
    &[0, 1],
    &[2, 0, 1],
    &[2, 0, 1, 3],
    &[2, 0, 1, 3, 4],
    &[2, 0, 1, 4, 5, 3],
    &[2, 0, 1, 4, 5, 6, 3],
    &[2, 6, 7, 0, 1, 4, 5, 3],
];

pub struct Decoder {
    config: Config,
    residual: Vec<i32>,
    channels: [Vec<i32>; 2],
}

/// What is said of a channel before its residual.
struct Predictor {
    twice: bool,
    shift: u32,
    pb: u32,
    coefs: [i16; 32],
    order: usize,
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        let room = || vec![0; config.block];
        Decoder { config, residual: room(), channels: [room(), room()] }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Adds the packet's samples to `out` (interleaved, s32, left-justified,
    /// in WAV's order) and says how many frames. Nothing is added when it is
    /// damaged.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Result<usize> {
        let from = out.len();
        let decoded = self.elements(packet, out);
        if decoded.is_none() {
            out.truncate(from);
        }
        decoded.map_or_else(|| invalid("a damaged ALAC packet"), Ok)
    }

    fn elements(&mut self, packet: &[u8], out: &mut Vec<i32>) -> Option<usize> {
        let mut bits = HighBits::new(packet);
        let channels = self.config.channels;
        let from = out.len();
        let mut frames = None;
        let mut channel = 0;
        while channel < channels {
            match bits.get(3) {
                // One channel, two, or the low one.
                kind @ (0 | 1 | 3) => {
                    let pair = kind == 1;
                    if pair && channel + 2 > channels {
                        break;
                    }
                    let n = self.element(&mut bits, pair)?;
                    // (All of them last the same.)
                    if *frames.get_or_insert(n) != n {
                        return None;
                    }
                    out.resize(from + n * channels, 0);
                    let up = 32 - self.config.bits;
                    for part in &self.channels[..1 + usize::from(pair)] {
                        let to = ORDER[channels - 1][channel];
                        for (out, s) in out[from..].iter_mut().skip(to).step_by(channels).zip(part) {
                            *out = s << up;
                        }
                        channel += 1;
                    }
                }
                // Data that is not sound.
                4 => {
                    bits.get(4);
                    let aligned = bits.get(1) != 0;
                    let mut bytes = bits.get(8) as usize;
                    if bytes == 255 {
                        bytes += bits.get(8) as usize;
                    }
                    if aligned {
                        bits.align();
                    }
                    bits.skip(bytes * 8);
                }
                // Filling.
                6 => {
                    let mut bytes = bits.get(4) as usize;
                    if bytes == 15 {
                        bytes = (bytes + bits.get(8) as usize).saturating_sub(1);
                    }
                    bits.skip(bytes * 8);
                }
                7 => break,
                _ => return None,
            }
            if bits.past_end() {
                return None;
            }
        }
        frames
    }

    /// One channel or a pair, into `self.channels`; how many frames.
    fn element(&mut self, bits: &mut HighBits, pair: bool) -> Option<usize> {
        let Config { block, bits: depth, pb, mb, kb, .. } = self.config;
        let channels = 1 + usize::from(pair);
        bits.get(4);
        if bits.get(12) != 0 {
            return None;
        }
        let partial = bits.get(1) != 0;
        // The lowest bytes of each sample, stored apart as they are.
        let low = 8 * bits.get(2) as u32;
        let plain = bits.get(1) != 0;
        let frames = if partial { bits.get(32) as usize } else { block };
        if frames > block || low == 24 {
            return None;
        }
        if plain {
            for i in 0..frames {
                for channel in &mut self.channels[..channels] {
                    channel[i] = bits.signed(depth) as i32;
                }
            }
            return (!bits.past_end()).then_some(frames);
        }
        // (A pair is stored as a mix and a difference: one bit more.)
        let wide = (depth + u32::from(pair)).checked_sub(low).filter(|w| (1..=32).contains(w))?;
        let mix_shift = bits.get(8) as u32;
        let mix = bits.signed(8) as i32;
        let predictors: [Option<Predictor>; 2] = std::array::from_fn(|c| {
            (c < channels).then(|| {
                let twice = bits.get(4) != 0;
                let shift = bits.get(4) as u32;
                let pb = pb * bits.get(3) as u32 / 4;
                let order = bits.get(5) as usize;
                let mut coefs = [0; 32];
                for c in &mut coefs[..order] {
                    *c = bits.signed(16) as i16;
                }
                Predictor { twice, shift, pb, coefs, order }
            })
        });
        let mut lows = bits.clone();
        bits.skip(low as usize * channels * frames);
        if bits.past_end() {
            return None;
        }
        for (mut p, channel) in predictors.into_iter().flatten().zip(&mut self.channels) {
            let residual = &mut self.residual[..frames];
            entropy(bits, mb, p.pb, kb, wide, residual)?;
            if p.twice {
                differences(residual, wide);
            }
            p.undo(residual, &mut channel[..frames], wide);
        }
        if pair && mix != 0 {
            let [u, v] = &mut self.channels;
            for (u, v) in u[..frames].iter_mut().zip(&mut v[..frames]) {
                let left = u.wrapping_add(*v).wrapping_sub(mix.wrapping_mul(*v).wrapping_shr(mix_shift));
                let right = left.wrapping_sub(*v);
                (*u, *v) = (left, right);
            }
        }
        if low > 0 {
            for i in 0..frames {
                for channel in &mut self.channels[..channels] {
                    channel[i] = channel[i] << low | lows.get(low) as i32;
                }
            }
        }
        Some(frames)
    }
}

/// `n` bits of a number, its sign carried up.
#[inline(always)]
fn sign_extend(value: i32, n: u32) -> i32 {
    value << (32 - n) >> (32 - n)
}

/// The residual: Golomb codes whose length follows how loud it has been,
/// and runs of zeros where it is silent.
fn entropy(bits: &mut HighBits, first: u32, pb: u32, kb: u32, wide: u32, out: &mut [i32]) -> Option<()> {
    let mut mean = first;
    let mut after_run = 0;
    let mut at = 0;
    while at < out.len() {
        let k = ((mean >> 9) + 3).ilog2().min(kb);
        let n = code(bits, k, (1 << k) - 1, wide);
        let folded = n.wrapping_add(after_run);
        out[at] = (folded.wrapping_add(1) >> 1) as i32 * if folded & 1 != 0 { -1 } else { 1 };
        at += 1;
        mean = pb.wrapping_mul(folded).wrapping_add(mean).wrapping_sub(pb.wrapping_mul(mean) >> 9);
        if n > 0xFFFF {
            mean = 0xFFFF;
        }
        after_run = 0;
        if mean << 2 < 512 && at < out.len() {
            let k = mean.leading_zeros() - 24 + ((mean + 16) >> 6);
            let run = code(bits, k, ((1 << k) - 1) & ((1 << kb) - 1), 16);
            let to = at + run as usize;
            out.get_mut(at..to)?.fill(0);
            at = to;
            after_run = u32::from(run < 0xFFFF);
            mean = 0;
        }
        if bits.past_end() {
            return None;
        }
    }
    Some(())
}

/// Ones, a zero and `k` bits; or nine ones and the number itself, in `whole`.
#[inline(always)]
fn code(bits: &mut HighBits, k: u32, step: u32, whole: u32) -> u32 {
    bits.load();
    let ones = bits.peek().leading_ones();
    if ones >= 9 {
        bits.drop(9);
        return bits.get(whole) as u32;
    }
    bits.drop(ones + 1);
    // (0 and 1 are the same: it takes a bit less.)
    let low = (bits.peek() >> 1 >> (63 - k)) as u32;
    if low < 2 {
        bits.drop(k - 1);
        ones * step
    } else {
        bits.drop(k);
        ones * step + low - 1
    }
}

/// Each number is what changed since the one before.
fn differences(numbers: &mut [i32], wide: u32) {
    let mut last = 0;
    for (i, n) in numbers.iter_mut().enumerate() {
        last = if i == 0 { *n } else { sign_extend(n.wrapping_add(last), wide) };
        *n = last;
    }
}

impl Predictor {
    /// From the residual to the samples. The coefficients follow the sound
    /// as it goes.
    fn undo(&mut self, residual: &[i32], out: &mut [i32], wide: u32) {
        match self.order {
            0 => out.copy_from_slice(residual),
            31 => {
                out.copy_from_slice(residual);
                differences(out, wide);
            }
            4 => self.adapt::<4>(residual, out, wide),
            5 => self.adapt::<5>(residual, out, wide),
            6 => self.adapt::<6>(residual, out, wide),
            8 => self.adapt::<8>(residual, out, wide),
            _ => self.adapt::<0>(residual, out, wide),
        }
    }

    /// (`N` is the order, or 0 when it is only known now.)
    fn adapt<const N: usize>(&mut self, residual: &[i32], out: &mut [i32], wide: u32) {
        let order = if N == 0 { self.order } else { N };
        let half = (1i32 << self.shift) >> 1;
        // The oldest first, as the samples are.
        let coefs = &mut self.coefs[..order];
        coefs.reverse();
        let first = residual.len().min(order + 1);
        out[..first].copy_from_slice(&residual[..first]);
        differences(&mut out[..first], wide);
        for n in first..residual.len() {
            let (before, now) = out.split_at_mut(n);
            let window = &before[n - order - 1..];
            let top = window[0];
            let last = &window[1..=order];
            let mut sum = half;
            for (c, s) in coefs.iter().zip(last) {
                sum = sum.wrapping_add(i32::from(*c).wrapping_mul(s.wrapping_sub(top)));
            }
            let mut left = residual[n];
            now[0] = sign_extend(left.wrapping_add(top).wrapping_add(sum >> self.shift), wide);
            // Each coefficient moves a step towards what would have foretold
            // it better, the oldest first, while there is error left.
            let up = left.signum();
            if up == 0 {
                continue;
            }
            for (i, (c, s)) in coefs.iter_mut().zip(last).enumerate() {
                let apart = top.wrapping_sub(*s);
                let sign = apart.signum() * up;
                *c = c.wrapping_sub(sign as i16);
                let taken = (sign.wrapping_mul(apart) >> self.shift).wrapping_mul(i as i32 + 1);
                left = left.wrapping_sub(taken);
                if left.signum() * up <= 0 {
                    break;
                }
            }
        }
        coefs.reverse();
    }
}
