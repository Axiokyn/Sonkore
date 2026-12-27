//! The high band of a channel (4.6.18.6 and 4.6.18.7): copies of the low
//! one, made as tonal, as loud and as noisy as the packet says. The order of
//! the operations is that of FFmpeg's `aacsbr.c` and `aacsbr_template.c`
//! (LGPL-2.1+).

use super::bands::{Bands, Header};
use super::data::{ENVELOPES, NOISES, Voice};
use super::qmf::Slots;
use super::tables::NOISE;

/// Slots before the frame that its first ones are predicted from, and slots
/// by which the output is behind the low band.
pub const BEFORE: usize = 8;
pub const AHEAD: usize = 2;
/// Slots that an envelope can go past the end of its frame.
pub const PAST: usize = 6;

type Row = [f64; 64];

/// What a channel remembers of its high band.
pub struct Memory {
    /// How much of the prediction is taken away, by band of noise.
    chirp: [f64; NOISES],
    /// Subbands that had a tone when the last frame ended.
    tones: [bool; 64],
    /// Gains of the last four slots, for the smoothing.
    gains: [Row; 4],
    noises: [Row; 4],
    /// The smoothing has no past to look at.
    fresh: bool,
    /// The low band starts in this frame, out of nothing: a gain fit for its
    /// start is far too much for the rest.
    pub cold: bool,
    /// Place in the table of noise when the frame starts; none if it is the
    /// first one's start at which the first envelope does.
    noise_at: Option<usize>,
    /// Quarters of a turn that the tones have done when the frame starts:
    /// none, but in frames of 30 slots.
    turn: usize,
}

impl Memory {
    pub fn new() -> Memory {
        Memory {
            chirp: [0.0; NOISES],
            tones: [false; 64],
            gains: [[0.0; 64]; 4],
            noises: [[0.0; 64]; 4],
            fresh: true,
            cold: true,
            noise_at: Some(0),
            turn: 0,
        }
    }

    /// The bands have changed.
    pub fn restart(&mut self) {
        self.fresh = true;
        self.noise_at = None;
    }

    /// Goes past a frame's slots. The noise and the tones go by the time and
    /// not by what was made of them. In 16 frames of 1024 both are where they
    /// were, and a decoder that starts there does the same.
    pub fn pass(&mut self, slots: usize, width: usize) {
        self.noise_at = self.noise_at.map(|at| (at + slots * width) % 512);
        self.turn = (self.turn + slots) % 4;
    }

    /// The frame had no high band.
    pub fn quiet(&mut self) {
        self.fresh = true;
        self.chirp = [0.0; NOISES];
        self.tones = [false; 64];
    }
}

/// What the packet says of the channel and its pair.
pub struct Told<'a> {
    pub header: &'a Header,
    pub bands: &'a Bands,
    pub voice: &'a Voice,
    /// The other one, if both levels are in one: which holds the levels,
    /// which the balance, and whether this is the first.
    pub pair: Option<(&'a Voice, &'a Voice, bool)>,
}

/// Working space, the same for all channels.
pub struct Maker {
    /// The low band's subbands, each where it is copied to.
    up: Slots,
    high: Slots,
    levels: [Levels; ENVELOPES],
    /// The table of noise, with its start repeated at the end.
    random: [Vec<f64>; 2],
}

/// What each subband is given in an envelope.
#[derive(Clone)]
struct Levels {
    /// The signal is multiplied by this,
    gain: Row,
    /// and this is added in noise,
    noise: Row,
    /// or this in a tone.
    tone: Row,
    /// Not in an envelope with a sudden sound: neither noise nor smoothing.
    calm: bool,
}

/// By how much the limiter lets the gains go over the mean.
const LIMITS: [f64; 4] = [0.70795, 1.0, 1.41254, 1e10];
const HIGHEST_GAIN: f64 = 1e5;
const HIGHEST_BOOST: f64 = 1.584893192;
const TINY: f64 = 1e-12;

const SMOOTH: [f64; 5] = [0.33333333333333, 0.30150283239582, 0.21816949906249, 0.11516383427084, 0.03183050093751];

impl Maker {
    pub fn new(slots: usize) -> Maker {
        let levels = Levels { gain: [0.0; 64], noise: [0.0; 64], tone: [0.0; 64], calm: true };
        let random = |part: fn(&(f64, f64)) -> f64| NOISE.iter().chain(&NOISE[..64]).map(part).collect();
        Maker {
            up: Slots::new(slots + BEFORE),
            high: Slots::new(slots + PAST),
            levels: std::array::from_fn(|_| levels.clone()),
            random: [random(|n| n.0), random(|n| n.1)],
        }
    }

    /// Makes the subbands from [`Bands::start`] on of `out`, from the first
    /// envelope's start to the last one's end. `low` starts [`BEFORE`] slots
    /// before the frame.
    pub fn run(&mut self, told: &Told, memory: &mut Memory, low: &Slots, out: &mut Slots) {
        self.copy(told, memory, low);
        self.level(told, memory);
        self.mix(told, memory, out);
    }

    /// Copies the low subbands up, each less its own prediction when the
    /// packet wants the copy less tonal.
    fn copy(&mut self, told: &Told, memory: &mut Memory, low: &Slots) {
        let (bands, voice) = (told.bands, told.voice);
        for (i, chirp) in memory.chirp[..bands.noise.len() - 1].iter_mut().enumerate() {
            let next = match (voice.flatten[1][i], voice.flatten[0][i]) {
                (0, 1) | (1, 0) => 0.6,
                (_, now) => [0.0, 0.75, 0.9, 0.98][now],
            };
            let next = if next < *chirp { 0.75 * next + 0.25 * *chirp } else { 0.90625 * next + 0.09375 * *chirp };
            *chirp = if next < 0.015625 { 0.0 } else { next };
        }
        let predictions = predictions(low, bands.first);
        // For each high subband, how much of the two slots before is added.
        let mut one = ([0.0; 64], [0.0; 64]);
        let mut two = ([0.0; 64], [0.0; 64]);
        let mut to = bands.start();
        for patch in &bands.patches {
            for k in 0..patch.count {
                let band = bands.noise.iter().rposition(|&edge| edge <= to + k).unwrap_or(0);
                let chirp = memory.chirp[band.min(NOISES - 1)];
                let [a, b] = predictions[patch.from + k];
                (one.0[to + k], one.1[to + k]) = (a.0 * chirp, a.1 * chirp);
                (two.0[to + k], two.1[to + k]) = (b.0 * chirp * chirp, b.1 * chirp * chirp);
            }
            to += patch.count;
        }
        for (up, low) in [(&mut self.up.re, &low.re), (&mut self.up.im, &low.im)] {
            for (up, low) in up.iter_mut().zip(low) {
                let mut to = bands.start();
                for patch in &bands.patches {
                    up[to..to + patch.count].copy_from_slice(&low[patch.from..patch.from + patch.count]);
                    to += patch.count;
                }
                up[to..].fill(0.0);
            }
        }
        for i in 2 * voice.grid.edges[0]..2 * voice.grid.end() {
            let (re, im) = (&mut self.high.re[i], &mut self.high.im[i]);
            let [(a2, b2), (a1, b1), (a0, b0)] = [i, i + 1, i + 2].map(|i| (&self.up.re[i], &self.up.im[i]));
            for k in 0..64 {
                re[k] = a0[k] + a1[k] * one.0[k] - b1[k] * one.1[k] + a2[k] * two.0[k] - b2[k] * two.1[k];
                im[k] = b0[k] + b1[k] * one.0[k] + a1[k] * one.1[k] + b2[k] * two.0[k] + a2[k] * two.1[k];
            }
        }
    }

    /// From what the copy measures and what it should, the gains.
    fn level(&mut self, told: &Told, memory: &mut Memory) {
        let (bands, voice, header) = (told.bands, told.voice, told.header);
        let grid = &voice.grid;
        let (start, stop) = (bands.start(), bands.start() + bands.width());
        let (levels, balance, first) = match told.pair {
            Some((levels, balance, first)) => (levels, Some(balance), first),
            None => (voice, None, true),
        };
        let mut told_tones = [false; 64];
        for (band, edge) in bands.envelope[1].windows(2).enumerate() {
            told_tones[(edge[0] + edge[1]) / 2] = voice.tones[band];
        }
        for (e, given) in self.levels[..grid.count].iter_mut().enumerate() {
            let edges = &bands.envelope[usize::from(grid.narrow[e])];
            let slots = 2 * grid.edges[e]..2 * grid.edges[e + 1];
            let measured = measure(&self.high, slots, header.each, edges);
            let mut wanted = [0.0; 64];
            for (band, edge) in edges.windows(2).enumerate() {
                wanted[edge[0]..edge[1]].fill(levels.energy(e, band, balance, first));
            }
            let floor = usize::from(grid.middle.is_some_and(|middle| grid.edges[e] >= middle));
            let mut noise = [0.0; 64];
            for (band, edge) in bands.noise.windows(2).enumerate() {
                noise[edge[0]..edge[1]].fill(levels.noise(floor, band, balance, first));
            }
            // Before the sudden sound, only those there already.
            let mut tones = told_tones;
            if grid.sudden.is_some_and(|sudden| e < sudden) {
                tones.iter_mut().zip(&memory.tones).for_each(|(tone, before)| *tone &= before);
            }
            let mut with_tone = [false; 64];
            for edge in edges.windows(2) {
                let any = tones[edge[0]..edge[1]].contains(&true);
                with_tone[edge[0]..edge[1]].fill(any);
            }
            given.calm = grid.sudden != Some(e) && !(e == 0 && voice.sudden_before);
            for k in start..stop {
                let part = wanted[k] / (1.0 + noise[k]);
                given.noise[k] = (part * noise[k]).sqrt();
                given.tone[k] = if tones[k] { part.sqrt() } else { 0.0 };
                let part = match (with_tone[k], given.calm) {
                    (true, _) => part * noise[k],
                    (false, true) => part,
                    (false, false) => wanted[k],
                };
                given.gain[k] = (part / (1.0 + measured[k])).sqrt();
            }
            for edge in bands.limiter.windows(2) {
                let all = edge[0]..edge[1];
                let sum = |of: &Row| of[all.clone()].iter().sum::<f64>();
                let goal = TINY + sum(&wanted);
                let most = LIMITS[header.limiter_gain] * (goal / (TINY + sum(&measured))).sqrt();
                let most = most.min(HIGHEST_GAIN);
                let mut got = TINY;
                for k in all.clone() {
                    if given.gain[k] > most {
                        given.noise[k] *= most / given.gain[k];
                        given.gain[k] = most;
                    }
                    got += measured[k] * given.gain[k] * given.gain[k] + given.tone[k] * given.tone[k];
                    if given.calm && given.tone[k] == 0.0 {
                        got += given.noise[k] * given.noise[k];
                    }
                }
                let boost = (goal / got).sqrt().min(HIGHEST_BOOST);
                for of in [&mut given.gain, &mut given.noise, &mut given.tone] {
                    of[all.clone()].iter_mut().for_each(|x| *x *= boost);
                }
            }
        }
        memory.tones = told_tones;
    }

    fn mix(&mut self, told: &Told, memory: &mut Memory, out: &mut Slots) {
        let (start, width) = (told.bands.start(), told.bands.width());
        let grid = &told.voice.grid;
        if memory.fresh {
            memory.gains = [self.levels[0].gain; 4];
            memory.noises = [self.levels[0].noise; 4];
            memory.fresh = false;
        }
        let slots = out.re.len() - PAST;
        // As many turns of the table as there may be slots before.
        let noise_at = *memory.noise_at.get_or_insert((512 * slots - 2 * grid.edges[0] * width) % 512);
        for (e, given) in self.levels[..grid.count].iter().enumerate() {
            // No noise where there is a tone.
            let mut clean = [0.0; 64];
            clean.iter_mut().zip(&given.tone).for_each(|(c, t)| *c = if *t == 0.0 { 1.0 } else { 0.0 });
            for i in 2 * grid.edges[e]..2 * grid.edges[e + 1] {
                let (mut gain, mut noise) = (given.gain, given.noise);
                if told.header.smooth && given.calm && !memory.cold {
                    let smooth = |now: &mut Row, past: &[Row; 4]| {
                        now.iter_mut().for_each(|x| *x *= SMOOTH[0]);
                        for (j, factor) in SMOOTH[1..].iter().enumerate() {
                            now.iter_mut().zip(&past[(i + 3 - j) % 4]).for_each(|(x, p)| *x += p * factor);
                        }
                    };
                    smooth(&mut gain, &memory.gains);
                    smooth(&mut noise, &memory.noises);
                }
                memory.gains[i % 4] = given.gain;
                memory.noises[i % 4] = given.noise;
                let (re, im) = (&mut out.re[i], &mut out.im[i]);
                for k in 0..64 {
                    re[k] = self.high.re[i][k] * gain[k];
                    im[k] = self.high.im[i][k] * gain[k];
                }
                if given.calm {
                    let random = self.random.each_ref().map(|r| &r[(noise_at + i * width) % 512 + 1..][..width]);
                    let level = noise[start..][..width].iter().zip(&clean[start..][..width]);
                    let parts = re[start..][..width].iter_mut().zip(&mut im[start..][..width]);
                    for (((re, im), (n, c)), (a, b)) in parts.zip(level).zip(random[0].iter().zip(random[1])) {
                        *re += n * c * a;
                        *im += n * c * b;
                    }
                }
                // The tones turn a quarter each slot, neighbours the other
                // way round.
                let quarter = (memory.turn + i) % 4;
                let turn = if quarter < 2 { 1.0 } else { -1.0 };
                if quarter % 2 == 0 {
                    re.iter_mut().zip(&given.tone).for_each(|(x, t)| *x += t * turn);
                } else {
                    for (x, t) in im.as_chunks_mut::<2>().0.iter_mut().zip(given.tone.as_chunks::<2>().0) {
                        x[0] += t[0] * turn;
                        x[1] -= t[1] * turn;
                    }
                }
                re[start + width..].fill(0.0);
                im[start + width..].fill(0.0);
            }
        }
        memory.pass(slots, width);
    }
}

type Part = ([f64; 32], [f64; 32]);

/// Two slots' product, the first one conjugated, in each low subband.
#[inline(always)]
fn product(low: &Slots, i: usize, j: usize) -> Part {
    let row = |of: &[Row], i: usize| *of[i].first_chunk::<32>().unwrap_or(&[0.0; 32]);
    let (a, b) = (row(&low.re, i), row(&low.im, i));
    let (c, d) = (row(&low.re, j), row(&low.im, j));
    let mut y = ([0.0; 32], [0.0; 32]);
    for k in 0..32 {
        y.0[k] = a[k] * c[k] + b[k] * d[k];
        y.1[k] = a[k] * d[k] - b[k] * c[k];
    }
    y
}

#[inline(always)]
fn add(y: &mut Part, x: &Part) {
    for k in 0..32 {
        y.0[k] += x.0[k];
        y.1[k] += x.1[k];
    }
}

type Complex = (f64, f64);

/// The linear prediction of each low subband from its two slots before.
fn predictions(low: &Slots, count: usize) -> [[Complex; 2]; 32] {
    let last = low.re.len() - 2;
    let zero = ([0.0; 32], [0.0; 32]);
    let (mut power, mut near, mut far) = (zero, zero, product(low, 0, 2));
    for i in 1..last {
        add(&mut power, &product(low, i, i));
        add(&mut near, &product(low, i, i + 1));
        add(&mut far, &product(low, i, i + 2));
    }
    // Of the slots themselves, and of them one later.
    let (mut power_later, mut near_later) = (power, near);
    add(&mut power, &product(low, 0, 0));
    add(&mut near, &product(low, 0, 1));
    add(&mut power_later, &product(low, last, last));
    add(&mut near_later, &product(low, last, last + 1));
    std::array::from_fn(|k| {
        let none = [(0.0, 0.0); 2];
        if k >= count {
            return none;
        }
        let (power, later) = (power.0[k], power_later.0[k]);
        let (a, b) = ((near.0[k], near.1[k]), (near_later.0[k], near_later.1[k]));
        let far = (far.0[k], far.1[k]);
        let d = power * later - (a.0 * a.0 + a.1 * a.1) / 1.000001;
        let two = if d == 0.0 {
            (0.0, 0.0)
        } else {
            ((b.0 * a.0 - b.1 * a.1 - far.0 * later) / d, (b.0 * a.1 + b.1 * a.0 - far.1 * later) / d)
        };
        let one = if later == 0.0 {
            (0.0, 0.0)
        } else {
            (-(b.0 + two.0 * a.0 + two.1 * a.1) / later, -(b.1 + two.1 * a.0 - two.0 * a.1) / later)
        };
        // Past this it is not a prediction but an accident. Neither is what
        // is not a number.
        let small = |x: Complex| x.0 * x.0 + x.1 * x.1 < 16.0;
        if small(one) && small(two) { [one, two] } else { none }
    })
}

/// The energy of the high subbands in some slots, each one's or each band's.
fn measure(high: &Slots, slots: std::ops::Range<usize>, each: bool, edges: &[usize]) -> Row {
    let mut sum = [0.0; 64];
    let count = slots.len() as f64;
    for (re, im) in high.re[slots.clone()].iter().zip(&high.im[slots]) {
        for k in 0..64 {
            sum[k] += re[k] * re[k] + im[k] * im[k];
        }
    }
    sum.iter_mut().for_each(|s| *s /= count);
    if !each {
        for edge in edges.windows(2) {
            let band = &mut sum[edge[0]..edge[1]];
            let mean = band.iter().sum::<f64>() / band.len().max(1) as f64;
            band.fill(mean);
        }
    }
    sum
}
