//! Files from 3.80 to 3.92: each frame has all of a channel, then all of the
//! other, predicted by fixed steps after filters that depend on the level.

use super::entropy::{HighBits, Range, State};
use super::{Kind, Output};

/// Decodes a frame of one or two channels; the second is silent when both
/// are the `same`.
pub fn decode(kind: &Kind, bits: &mut HighBits, blocks: usize, same: bool, out: &mut Output) -> Option<()> {
    let mut channel = |silent: bool| {
        let mut samples = vec![0; blocks];
        if !silent {
            read(kind.version, bits, &mut samples)?;
            predict(kind, &mut samples);
        }
        Some(samples)
    };
    out.samples = channel(false)?;
    if kind.channels == 2 {
        let second = channel(same)?;
        out.samples = out.samples.iter().zip(&second).flat_map(|(&x, &y)| [x, y]).collect();
    }
    out.finish(0);
    Some(())
}

fn read(version: u16, bits: &mut HighBits, out: &mut [i32]) -> Option<()> {
    match version {
        ..3860 => bits.oldest(out),
        ..3900 => bits.rices(version, out),
        _ => {
            let mut range = Range::new(bits.data(), bits.byte());
            range.start();
            let mut state = State::new();
            for out in out {
                *out = range.value(version, &mut state)? as i32;
            }
            bits.go_to_byte(range.end());
            Some(())
        }
    }
}

/// 1 for what is negative, -1 for the rest.
#[inline(always)]
fn against(value: i32) -> i32 {
    (value >> 30 & 2) - 1
}

#[inline(always)]
fn times(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

fn predict(kind: &Kind, samples: &mut [i32]) {
    let new = kind.version >= 3830;
    match kind.level {
        1000 => fast(samples),
        2000 if samples.len() >= 8 => steps(samples, 4, 10, |_, _| {}),
        3000 if samples.len() >= 20 => {
            let mut weights = [0; 16];
            steps(samples, 16, 10, |samples, at| short(&mut weights, samples, at));
        }
        4000 if samples.len() >= if new { 262 } else { 134 } => {
            let order = if new { 256 } else { 128 };
            let mut before = Eight { values: [0; 8], weights: [0; 8] };
            let mut long = Long::new(order, samples);
            steps(samples, order, if new { 11 } else { 10 }, |samples, at| {
                if new {
                    before.filter(&mut samples[at]);
                }
                long.filter(&mut samples[at]);
            });
        }
        _ => {} // (frames this short are not predicted)
    }
}

fn fast(samples: &mut [i32]) {
    let [first, second, rest @ ..] = samples else { return };
    let mut weight = 375;
    let (mut a, mut b, mut last) = (*second, *first, *second);
    for sample in rest {
        let line = a.wrapping_mul(2).wrapping_sub(b);
        b = a;
        a = sample.wrapping_add(times(line, weight) >> 9);
        weight += if *sample ^ line > 0 { 1 } else { -1 };
        last = last.wrapping_add(a);
        *sample = last;
    }
}

/// The steps that every level but the fast one ends with. `filter` undoes
/// the level's own on the sample at the index it gets, with the ones before
/// it as it left them.
fn steps(samples: &mut [i32], first: usize, shift: u32, mut filter: impl FnMut(&mut [i32], usize)) {
    let [a, b, c] = [samples[first - 1], samples[first - 2], samples[first - 3]];
    let mut weights = [64, 115, 64];
    let mut parts = [a.wrapping_add(c.wrapping_sub(b).wrapping_mul(8)), a.wrapping_sub(b).wrapping_mul(2), a];
    let mut before = b;
    let (mut line_weight, mut last_weight) = (740, 0);
    let (mut line, mut last) = (a.wrapping_mul(2).wrapping_sub(b), a);
    // (`filter` needs the samples as they were before these steps.)
    let mut out = samples.to_vec();
    for i in 1..first {
        out[i] = out[i].wrapping_add(out[i - 1]);
    }
    for i in first..samples.len() {
        filter(samples, i);
        let value = samples[i];

        let sum = (0..3).fold(0i32, |sum, i| sum.wrapping_add(times(parts[i], weights[i])));
        let current = value.wrapping_add(sum >> 11);
        let direction = value.signum();
        weights[0] -= against(parts[0]) * direction;
        weights[1] -= against(parts[1]) * 4 * direction;
        weights[2] -= against(parts[2]) * 4 * direction;
        let previous = parts[2];
        parts[0] = current.wrapping_add(before.wrapping_sub(previous).wrapping_mul(8));
        parts[1] = current.wrapping_sub(previous).wrapping_mul(2);
        parts[2] = current;
        before = previous;

        let sum = times(line, line_weight).wrapping_sub(times(last, last_weight));
        let straight = current.wrapping_add(sum >> shift);
        let direction = current.signum();
        line_weight -= against(line) * 2 * direction;
        last_weight += against(last) * direction;
        line = straight.wrapping_mul(2).wrapping_sub(last);
        last = straight;

        out[i] = straight.wrapping_add(times(out[i - 1], 31) >> 5);
    }
    samples.copy_from_slice(&out);
}

/// The high level's filter: 16 taps.
fn short(weights: &mut [i32; 16], samples: &mut [i32], at: usize) {
    let (history, rest) = samples.split_at_mut(at);
    let sample = &mut rest[0];
    let direction = sample.signum();
    let mut sum = 0i32;
    for (weight, &past) in weights.iter_mut().zip(&history[at - 16..]) {
        sum = sum.wrapping_add(times(past, *weight));
        *weight += against(past) * direction;
    }
    *sample = sample.wrapping_sub(sum >> 9);
}

/// The extra high level's first filter, since 3.83: 8 taps.
struct Eight {
    /// The last inputs, the newest first.
    values: [i32; 8],
    weights: [i32; 8],
}

impl Eight {
    fn filter(&mut self, sample: &mut i32) {
        let direction = sample.signum();
        let mut sum = 0i32;
        for (weight, &past) in self.weights.iter_mut().zip(&self.values) {
            sum = sum.wrapping_add(times(past, *weight));
            *weight += against(past) * direction;
        }
        self.values.copy_within(..7, 1);
        self.values[0] = *sample;
        *sample = sample.wrapping_sub(sum >> 9);
    }
}

/// The extra high level's long filter: 128 taps, 256 since 3.83.
struct Long {
    order: usize,
    weights: Vec<i16>,
    /// 16 bits of every sample so far, and which way each teaches.
    history: Vec<i16>,
    signs: Vec<i16>,
}

impl Long {
    fn new(order: usize, samples: &[i32]) -> Long {
        let mut long = Long { order, weights: vec![0; order], history: Vec::new(), signs: Vec::new() };
        long.history.reserve(samples.len());
        long.signs.reserve(samples.len());
        samples[..order].iter().for_each(|&s| long.keep(s));
        long
    }

    fn keep(&mut self, sample: i32) {
        self.history.push(sample as i16);
        self.signs.push(against(sample) as i16);
    }

    fn filter(&mut self, sample: &mut i32) {
        let from = self.history.len() - self.order;
        let taps = self.history[from..].iter().zip(&self.signs[from..]);
        let direction = sample.signum() as i16;
        let mut sum = 0i32;
        for (weight, (&past, &sign)) in self.weights.iter_mut().zip(taps) {
            sum = sum.wrapping_add(i32::from(past) * i32::from(*weight));
            *weight = weight.wrapping_add(sign * direction);
        }
        *sample = sample.wrapping_sub(sum >> if self.order == 256 { 12 } else { 11 });
        self.keep(*sample);
    }
}
