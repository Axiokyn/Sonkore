//! Time stretching with a phase vocoder that keeps the phases of
//! neighbouring frequencies together (phase-gradient integration, from
//! Průša and Holighaus, "Phase Vocoder Done Right", EUSIPCO 2017).
//!
//! Each output frame is a windowed spectrum of the source around the time
//! the output stands for, turned by one angle per frequency. The angles are
//! what this is about:
//!
//! - **Along time.** A frequency's angle follows from the frame before: the
//!   source's own phase advance over one output hop, read from a second
//!   spectrum exactly one hop earlier. Nothing is estimated or unwrapped, so
//!   a steady tone goes on exactly, and with no stretch at all the angles
//!   never move (the output is the input).
//! - **Along frequency.** From a neighbour in the same frame: the phase step
//!   between the two, scaled so that a click inside the frame moves to where
//!   it belongs in the stretched time.
//!
//! Every frequency takes one of the two ways, from the loudest to the
//! faintest: a note's partials carry on from the last frame and lead
//! their surroundings, while an attack, louder than anything before it, is
//! drawn as a whole from its strongest frequency.
//!
//! No window is good for everything, so there are three, each half as long
//! as the one before ([`Band`]): low notes are close together and need a long
//! one to be told apart, high ones need to be in time. The angles go from
//! one to the next as between any two neighbours.
//!
//! **Attacks are not stretched.** Where something begins to sound
//! ([`Onsets`]) the source goes by at its own pace, from before the attack
//! enters the window until it has left it, and what is new takes the angle
//! it has in the source: it comes out as it was, at the time it should. What
//! is left between attacks makes up for it.
//!
//! All channels turn by the same angle, so what is between the speakers
//! stays where it is.

use std::collections::VecDeque;
use std::ops::Range;

use sonkore_fft::{Complex as C, RealFft};

use crate::onsets::{Onset, Onsets};
use crate::phase;

/// A window length and the frequencies it is for.
struct Band {
    /// The window, in source frames, and one of how many of them are taken:
    /// low frequencies do not need them all.
    len: usize,
    step: usize,
    /// What leaves only the frequencies that a thinned out source can hold
    /// (nothing where it is whole), and its reach to each side.
    taps: Vec<f64>,
    reach: usize,
    window: Vec<f64>,
    /// What the output is weighed with, with the scale of the sum.
    out_window: Vec<f64>,
    fourier: RealFft,
    time: Vec<f64>,
    /// The source or the output around a frame, and thinned out.
    near: Vec<f64>,
    thin: Vec<f64>,
    /// What makes a tone as loud here as in the other bands.
    level: f64,
    /// The frequencies with some share in the output, and the share.
    used: Range<usize>,
    share: Vec<f64>,
    turn: Vec<C>,
    now: Vec<Vec<C>>,
    before: Vec<Vec<C>>,
}

/// How far below the sound the filters leave what does not belong (dB).
const CLEAN: f64 = 120.0;

/// The taps, one of every `step` frames, that keep all up to `top` (over the
/// sample rate) and nothing that would come back into it. A whole number of
/// eights.
fn taps_for(top: f64, step: usize) -> usize {
    let between = std::f64::consts::TAU * (1.0 / step as f64 - 2.0 * top);
    if between <= 0.0 { usize::MAX } else { (((CLEAN - 8.0) / (2.285 * between)) as usize + 2).next_multiple_of(8) }
}

/// A low-pass at half of what `step` can hold, by Kaiser's window; its
/// centre is the tap `count / 2`.
fn low_pass(count: usize, step: usize) -> Vec<f64> {
    let bessel = |x: f64| {
        let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
        while term > sum * 1e-17 {
            term *= (x / 2.0 / k).powi(2);
            sum += term;
            k += 1.0;
        }
        sum
    };
    let beta = 0.1102 * (CLEAN - 8.7);
    let mut taps: Vec<f64> = (0..count)
        .map(|i| {
            let t = i as f64 - (count / 2) as f64;
            let x = std::f64::consts::PI * t / step as f64;
            let sinc = if t == 0.0 { 1.0 } else { x.sin() / x };
            let across = (1.0 - (t / (count / 2) as f64).powi(2)).max(0.0);
            sinc * bessel(beta * across.sqrt())
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps
}

impl Band {
    /// `top`: the highest frequency it is for, over the sample rate.
    fn new(channels: usize, len: usize, hop: usize, top: Option<f64>) -> Band {
        let mut step = 1;
        let mut count = 0;
        if let Some(top) = top {
            // Where the least is added up; a hop is a whole number of steps.
            let steps = (1..).map(|s| 1 << s).take_while(|s| hop % s == 0 && len / s >= 64);
            let best = steps.map(|s| (taps_for(top, s).saturating_mul(len / s), s)).min();
            if let Some((_, s)) = best.filter(|(work, _)| *work < 32 * len) {
                (step, count) = (s, taps_for(top, s));
            }
        }
        let size = len / step;
        let fft = 2 * size;
        // The source is seen through Hann's window with a quarter of what
        // makes it Blackman's. Hann's side lobes let far notes into each
        // other, and Blackman's lobe is so wide that notes side by side
        // meet: at an octave up, 35 dB below them instead of 52.
        let of = |i: usize, terms: [f64; 3]| {
            let t = std::f64::consts::TAU * i as f64 / size as f64;
            terms[0] - terms[1] * t.cos() + terms[2] * (2.0 * t).cos()
        };
        let window: Vec<f64> = (0..size).map(|i| of(i, [0.48, 0.5, 0.02])).collect();
        let back: Vec<f64> = (0..size).map(|i| of(i, [0.5, 0.5, 0.0])).collect();
        let bins = fft / 2 + 1;
        let both: f64 = window.iter().zip(&back).map(|(w, b)| w * b).sum();
        let scale = (hop / step) as f64 / both / fft as f64;
        // Between the samples that were kept, the filter fills in the rest.
        let scale = scale * step as f64;
        let spectra = || vec![vec![C::default(); bins]; channels];
        Band {
            len,
            step,
            taps: low_pass(count, step),
            reach: count / 2,
            level: 1.0 / window.iter().sum::<f64>(),
            out_window: back.iter().map(|w| w * scale).collect(),
            window,
            fourier: RealFft::new(fft),
            time: vec![0.0; fft],
            near: vec![0.0; if count > 0 { len + count } else { 0 }],
            thin: vec![0.0; if count > 0 { size } else { 0 }],
            used: 0..bins,
            share: vec![1.0; bins],
            turn: vec![C::new(1.0, 0.0); bins],
            now: spectra(),
            before: spectra(),
        }
    }

    /// The spectrum around `centre` (time 0 of the transform), into `now` or
    /// `before`. Outside the source, which starts at `base`, there is silence.
    fn spectrum(&mut self, channel: usize, input: &[f64], base: i64, centre: i64, before: bool) {
        let half = self.window.len() / 2;
        let fft = self.time.len();
        // The part of `count` frames from `first` on that the source has.
        let part = |first: i64, count: usize| {
            let from = (-first).clamp(0, count as i64);
            let to = (input.len() as i64 - first).clamp(from, count as i64);
            let source = if from < to { &input[(first + from) as usize..(first + to) as usize] } else { &[] };
            (from as usize, source)
        };
        let first = centre - self.len as i64 / 2 - base;
        self.time.fill(0.0);
        if self.step == 1 {
            let (from, source) = part(first, self.len);
            for (i, (x, w)) in (from..).zip(source.iter().zip(&self.window[from..])) {
                self.time[if i < half { fft - half + i } else { i - half }] = x * w;
            }
        } else {
            let (from, source) = part(first - self.reach as i64, self.near.len());
            self.near.fill(0.0);
            self.near[from..from + source.len()].copy_from_slice(source);
            phase::thin_out(&mut self.thin, &self.near, &self.taps, self.step, &self.window);
            self.time[fft - half..].copy_from_slice(&self.thin[..half]);
            self.time[..half].copy_from_slice(&self.thin[half..]);
        }
        let into = if before { &mut self.before[channel] } else { &mut self.now[channel] };
        self.fourier.forward(&self.time, into);
    }

    /// Adds the turned spectrum to the output, whose frames in the works are
    /// `sum`.
    fn sum_up(&mut self, channel: usize, sum: &mut [f64]) {
        // `before` is free from here on.
        let z = &mut self.before[channel];
        for (((z, x), t), share) in z.iter_mut().zip(&self.now[channel]).zip(&self.turn).zip(&self.share) {
            *z = *x * *t * *share;
        }
        let (half, fft) = (self.window.len() / 2, self.time.len());
        z[0].im = 0.0;
        z[fft / 2].im = 0.0;
        self.fourier.inverse(z, &mut self.time);
        let from = (sum.len() - self.len) / 2;
        let sum = &mut sum[from..from + self.len];
        let time = self.time[fft - half..].iter().chain(&self.time[..half]);
        if self.step == 1 {
            for ((s, t), w) in sum.iter_mut().zip(time).zip(&self.out_window) {
                *s += t * w;
            }
        } else {
            for ((o, t), w) in self.thin.iter_mut().zip(time).zip(&self.out_window) {
                *o = t * w;
            }
            self.near.fill(0.0);
            phase::fill_in(&mut self.near, &self.thin, &self.taps, self.step);
            for (s, x) in sum.iter_mut().zip(&self.near[self.reach..]) {
                *s += x;
            }
        }
    }
}

/// A peak of a spectrum and all that is around it, up to the lowest points
/// between it and the next ones.
struct Tone {
    first: usize,
    peak: usize,
    last: usize,
}

fn tones(loud: &[f64]) -> impl Iterator<Item = Tone> {
    let mut next = 0;
    std::iter::from_fn(move || {
        if next >= loud.len() {
            return None;
        }
        let first = next;
        let mut peak = first;
        while peak + 1 < loud.len() && loud[peak + 1] >= loud[peak] {
            peak += 1;
        }
        let mut last = peak;
        while last + 1 < loud.len() && loud[last + 1] < loud[last] {
            last += 1;
        }
        next = last + 1;
        Some(Tone { first, peak, last })
    })
}

/// Turns a whole tone by the angle of `apart` (by nothing when it has none).
fn together(tone: &mut [C], apart: C) {
    let size = apart.norm();
    if size > 1e-140 {
        let by = apart * (1.0 / size);
        tone.iter_mut().for_each(|t| *t = *t * by);
    }
}

pub struct Vocoder {
    channels: usize,
    /// The longest window and the output hop, in frames.
    len: usize,
    hop: usize,
    /// How far to each side a frame reads.
    reach: i64,
    /// From the lowest frequencies up, each with half the window of the one
    /// before.
    bands: Vec<Band>,
    /// Where each band gives way to the next one: the first frequency both
    /// have, the one half way and the last one, counted as the next one does.
    meets: Vec<(usize, usize, usize)>,

    /// The source, per channel; `base` is the time of its first frame.
    input: Vec<Vec<f64>>,
    base: i64,
    /// Frames given so far: the time of the next one.
    total: i64,
    /// Output frames per source frame.
    stretch: f64,
    /// The next frame's centre, in the source and in the output.
    centre: f64,
    out_centre: i64,

    /// Where in the source something begins, and what finds it.
    pub onsets: Option<Onsets>,
    begins: VecDeque<Onset>,
    /// How far from a beginning the source goes as it is.
    around: i64,
    /// The beginning the last frame was around: its time in the source and
    /// in the output.
    held: Option<(Onset, i64)>,
    /// The ear's band of each frequency.
    ear: Vec<u8>,

    // What follows goes over the frequencies the bands use, one band after
    // another.
    /// The last frame's spectrum per channel, its centre and its angles.
    last: Vec<Vec<C>>,
    last_centre: i64,
    turn: Vec<C>,
    now: Vec<Vec<C>>,
    before: Vec<Vec<C>>,
    /// Between a frequency and the next one: the turn's change.
    across: Vec<C>,
    last_loud: Vec<f64>,
    loud: Vec<f64>,
    /// How loud the way to each frequency is, from below and from above.
    up: Vec<f64>,
    down: Vec<f64>,

    /// The frames being summed; its first one is the output's `out_from`.
    sum: Vec<Vec<f64>>,
}

impl Vocoder {
    pub fn new(rate: u32, channels: usize) -> Vocoder {
        // About 139 ms for the lowest notes, that are the closest together;
        // 70 from 450 Hz on and 35 from 2 kHz on.
        let octave = (rate as f64 / 46_000.0).log2().round().clamp(-3.0, 3.0).exp2();
        let limits = [(300.0, 600.0), (1500.0, 2500.0)].map(|(a, b)| (a / rate as f64, b / rate as f64));
        Self::with_bands(channels, (6144.0 * octave) as usize, (256.0 * octave) as usize, &limits)
    }

    /// `len` for the lowest frequencies, half as much from the first of
    /// `limits` on and so on: from where to where one gives way to the next,
    /// over the sample rate.
    pub fn with_bands(channels: usize, len: usize, hop: usize, limits: &[(f64, f64)]) -> Vocoder {
        let mut bands: Vec<Band> =
            (0..=limits.len()).map(|b| Band::new(channels, len >> b, hop, limits.get(b).map(|l| l.1))).collect();
        let reach = bands.iter().map(|b| b.reach + b.len / 2).max().unwrap_or(0) as i64;
        let mut meets = Vec::new();
        for (b, &(from, to)) in limits.iter().enumerate() {
            let above = |f: f64| {
                let t = ((f - from) / (to - from)).clamp(0.0, 1.0);
                0.5 - 0.5 * (std::f64::consts::PI * t).cos()
            };
            for (band, low) in [(b, true), (b + 1, false)] {
                let band = &mut bands[band];
                let fft = band.time.len() * band.step;
                for (k, share) in band.share.iter_mut().enumerate() {
                    let above = above(k as f64 / fft as f64);
                    *share *= if low { 1.0 - above } else { above };
                }
            }
            // The same frequencies in both (every other one of the low band),
            // and the one half way.
            let at = |f: f64| (f * (len >> b) as f64).round() as usize;
            let (from, to) = (at(from), at(to));
            bands[b].used.end = 2 * to + 1;
            bands[b + 1].used.start = from;
            meets.push((from, at((limits[b].0 + limits[b].1) * 0.5), to));
        }
        let bins = bands.iter().map(|b| b.used.len()).sum();
        let spectra = || vec![vec![C::default(); bins]; channels];
        let mut this = Vocoder {
            channels,
            len,
            hop,
            reach,
            bands,
            meets,
            input: vec![Vec::new(); channels],
            base: 0,
            total: 0,
            stretch: 1.0,
            centre: 0.0,
            out_centre: 0,
            onsets: None,
            begins: VecDeque::new(),
            around: len as i64 * 3 / 8,
            held: None,
            ear: Vec::new(),
            last: spectra(),
            last_centre: 0,
            turn: vec![C::new(1.0, 0.0); bins],
            now: spectra(),
            before: spectra(),
            across: vec![C::default(); bins],
            last_loud: vec![0.0; bins],
            loud: vec![0.0; bins],
            up: vec![0.0; bins],
            down: vec![0.0; bins],
            sum: vec![vec![0.0; len]; channels],
        };
        let onsets = Onsets::new(len / 6);
        for band in &this.bands {
            let fft = (band.time.len() * band.step) as f64;
            this.ear.extend(band.used.clone().map(|k| onsets.band(k as f64 / fft) as u8));
        }
        this.onsets = Some(onsets);
        this.clear();
        this
    }

    pub fn clear(&mut self) {
        for c in &mut self.input {
            c.clear();
        }
        self.base = 0;
        self.total = 0;
        self.out_centre = self.hop as i64 - self.len as i64 / 2;
        self.centre = self.out_centre as f64;
        self.last_centre = self.out_centre - self.hop as i64;
        self.turn.fill(C::new(1.0, 0.0));
        self.bands.iter_mut().for_each(|b| b.turn.fill(C::new(1.0, 0.0)));
        self.last_loud.fill(0.0);
        self.begins.clear();
        self.held = None;
        if let Some(o) = &mut self.onsets {
            o.clear();
        }
        for (l, s) in self.last.iter_mut().zip(&mut self.sum) {
            l.fill(C::default());
            s.fill(0.0);
        }
    }
    /// Output frames per source frame, from the next frame on.
    pub fn set_stretch(&mut self, stretch: f64) {
        self.stretch = stretch;
    }

    pub fn put(&mut self, channel: usize, frames: impl Iterator<Item = f64>) {
        self.input[channel].extend(frames);
        if channel + 1 == self.channels {
            self.total = self.base + self.input[channel].len() as i64;
        }
    }

    /// The source time of the output's frame `out` (a frame not yet given
    /// out, so it is near the last ones made).
    pub fn source_time(&self, out: f64) -> f64 {
        self.centre - (self.out_centre as f64 - out) / self.stretch
    }

    /// The output's first frame still in the works.
    pub fn out_from(&self) -> i64 {
        (self.out_centre - self.len as i64 / 2).max(0)
    }

    /// Makes every frame the source allows; `out` gets each channel's new
    /// output.
    pub fn run(&mut self, out: &mut dyn FnMut(usize, &[f64])) {
        if let Some(o) = &mut self.onsets {
            o.run(&self.input, self.base, &mut self.begins);
        }
        while self.centre.round() as i64 + self.reach <= self.total && self.place().0 + self.reach <= self.total {
            self.frame(i64::MAX, false, out);
        }
    }

    /// The next frame's centre in the source, and the beginning it is around
    /// of (in the source and in the output). There, the source goes as fast
    /// as the output: an attack is not stretched, only moved to its time.
    fn place(&self) -> (i64, Option<(Onset, i64)>) {
        let straight = self.centre.round() as i64;
        // The first half window is as it comes.
        if self.stretch == 1.0 || self.out_centre <= self.len as i64 / 2 {
            return (straight, None);
        }
        let nearest = self
            .begins
            .iter()
            .map(|&on| match self.held {
                Some(held) if held.0 == on => held,
                _ => (on, self.out_centre + ((on.at as f64 - self.centre) * self.stretch).round() as i64),
            })
            .min_by_key(|(_, out)| (out - self.out_centre).abs())
            .filter(|(_, out)| (out - self.out_centre).abs() <= self.around)
            .map(|(on, out)| (on.at + self.out_centre - out, Some((on, out))))
            .filter(|(centre, _)| (centre - straight).abs() <= self.around);
        nearest.unwrap_or((straight, None))
    }

    /// The end of the source: silence follows, and the output goes up to
    /// where the source's end lands. `plain` returns to the source as it is
    /// on the way (what follows is not stretched).
    pub fn finish(&mut self, plain: bool, out: &mut dyn FnMut(usize, &[f64])) {
        if plain {
            self.stretch = 1.0;
            self.centre = self.centre.round();
        }
        let end = self.out_centre as f64 + (self.total as f64 - self.centre) * self.stretch;
        let end = end.round() as i64;
        while self.out_centre - (self.len as i64 / 2) < end {
            self.frame(end, plain, out);
        }
        self.clear();
    }

    /// One frame; its first hop of finished output goes to `out`, no
    /// further than the output's frame `end`. `plain`: the source as it is.
    fn frame(&mut self, end: i64, plain: bool, out: &mut dyn FnMut(usize, &[f64])) {
        let (centre, held) = if plain { (self.centre.round() as i64, None) } else { self.place() };
        let stretch = if held.is_some() { 1.0 } else { self.stretch };
        self.spectra(centre, false);
        self.loud.fill(0.0);
        for s in &self.now {
            phase::add_power(&mut self.loud, s);
        }
        let back = centre - self.hop as i64;
        if plain {
            self.turn.fill(C::new(1.0, 0.0));
            self.bands.iter_mut().for_each(|b| b.turn.fill(C::new(1.0, 0.0)));
        } else if back != self.last_centre || held.is_some() {
            if back != self.last_centre {
                self.spectra(back, true);
            } else {
                self.before.iter_mut().zip(&self.last).for_each(|(b, l)| b.copy_from_slice(l));
            }
            self.turn_all(stretch);
            if let Some((on, _)) = held {
                for (turn, band) in self.turn.iter_mut().zip(&self.ear) {
                    if on.bands >> band & 1 == 1 {
                        *turn = C::new(1.0, 0.0);
                    }
                }
            }
            self.agree();
            self.hand_out();
        }
        self.held = held;
        for band in &mut self.bands {
            for (c, sum) in self.sum.iter_mut().enumerate() {
                band.sum_up(c, sum);
            }
        }

        // The first hop of the sum is finished.
        let from = self.out_centre - self.len as i64 / 2;
        let (skip, take) = ((-from).clamp(0, self.hop as i64), end.saturating_sub(from).clamp(0, self.hop as i64));
        for (c, s) in self.sum.iter_mut().enumerate() {
            if skip < take {
                out(c, &s[skip as usize..take as usize]);
            }
            s.copy_within(self.hop.., 0);
            s[self.len - self.hop..].fill(0.0);
        }

        std::mem::swap(&mut self.last, &mut self.now);
        std::mem::swap(&mut self.last_loud, &mut self.loud);
        self.last_centre = centre;
        self.out_centre += self.hop as i64;
        // The first half window is as it comes, so that the output starts
        // exactly as the source.
        let slow = if self.out_centre <= self.len as i64 / 2 { 1.0 } else { self.stretch };
        self.centre += self.hop as f64 / slow;
        self.forget();
    }

    /// Every band's spectrum around `centre`, into `now` or `before`.
    fn spectra(&mut self, centre: i64, before: bool) {
        for (c, input) in self.input.iter().enumerate() {
            let into = if before { &mut self.before[c] } else { &mut self.now[c] };
            let mut at = 0;
            for band in &mut self.bands {
                band.spectrum(c, input, self.base, centre, before);
                let from = if before { &band.before[c] } else { &band.now[c] };
                for (to, from) in into[at..].iter_mut().zip(&from[band.used.clone()]) {
                    *to = *from * band.level;
                }
                at += band.used.len();
            }
        }
    }

    /// Where two bands share a tone, both have to turn it alike, or what they
    /// add up to would not be the sound. Only its peak tells: to the sides, a
    /// tone that glides turns otherwise in a long window than in a short one,
    /// each as its own shape asks for. So the whole tone is turned in one
    /// band until it goes with the other, that is the one with the larger
    /// share.
    fn agree(&mut self) {
        let mut low_at = 0;
        for (b, &(from, half, to)) in self.meets.iter().enumerate() {
            let (low, high) = (&self.bands[b].used, &self.bands[b + 1].used);
            let high_at = low_at + low.len();
            // Where the frequency `k` of the high band is in each one.
            let (in_low, in_high) = (|k: usize| low_at + 2 * k - low.start, |k: usize| high_at + k - high.start);
            let (split, turn, loud) = (high_at, &mut self.turn, &self.loud);
            let (lows, highs) = turn.split_at_mut(split);
            let (loud_low, loud_high) = loud.split_at(split);
            let weight = |k: usize| (loud_low[in_low(k)] * loud_high[in_high(k) - split]).sqrt();
            // The high band's tones below the half.
            for tone in tones(&loud_high[in_high(from) - split..=in_high(to) - split]) {
                if from + tone.peak >= half {
                    break;
                }
                let mut apart = C::default();
                for k in from + tone.first..=from + tone.last {
                    apart = apart + lows[in_low(k)] * highs[in_high(k) - split].conj() * weight(k);
                }
                let first = in_high(from) - split;
                together(&mut highs[first + tone.first..=first + tone.last], apart);
            }
            // The low band's ones above it.
            for tone in tones(&loud_low[in_low(from)..=in_low(to)]) {
                if 2 * from + tone.peak < 2 * half {
                    continue;
                }
                let mut apart = C::default();
                for k in (from + tone.first.div_ceil(2))..=(from + tone.last / 2) {
                    apart = apart + highs[in_high(k) - split] * lows[in_low(k)].conj() * weight(k);
                }
                let first = in_low(from);
                together(&mut lows[first + tone.first..=first + tone.last], apart);
            }
            low_at = high_at;
        }
    }

    /// Hands the turns to the bands.
    fn hand_out(&mut self) {
        let mut at = 0;
        for band in &mut self.bands {
            let n = band.used.len();
            band.turn[band.used.clone()].copy_from_slice(&self.turn[at..at + n]);
            at += n;
        }
    }

    /// The angle of every frequency of the new frame.
    ///
    /// Each one is reached by the loudest way there is, a way being as loud
    /// as its faintest step: straight from the last frame (as loud as the
    /// frequency was there), or from a neighbour already reached. That is
    /// what a heap of all the frequencies would give, in two sweeps.
    fn turn_all(&mut self, stretch: f64) {
        let bins = self.turn.len();
        // Along time, for every frequency.
        self.across.fill(C::default());
        for (l, b) in self.last.iter().zip(&self.before) {
            phase::add_product(&mut self.across, l, b);
        }
        phase::turn_by(&mut self.turn, &self.across);
        // Along frequency, between every two.
        self.across.fill(C::default());
        for s in &self.now {
            phase::add_product(&mut self.across[..bins - 1], &s[1..], &s[..bins - 1]);
        }
        phase::scale_angles(&mut self.across, stretch - 1.0);

        let mut at = 0;
        for band in &self.bands {
            let bins = at..at + band.used.len();
            at = bins.end;
            let (last, loud, across) =
                (&mut self.last_loud[bins.clone()], &self.loud[bins.clone()], &self.across[bins.clone()]);
            let (up, down, turn) =
                (&mut self.up[bins.clone()], &mut self.down[bins.clone()], &mut self.turn[bins.clone()]);
            let bins = bins.len();
            // After pure silence there is no last frame to follow: the
            // loudest frequency leads all the others.
            if last.iter().all(|l| *l == 0.0)
                && let Some(lead) = (0..bins).max_by(|a, b| loud[*a].total_cmp(&loud[*b]))
            {
                last[lead] = f64::MIN_POSITIVE;
            }
            up[0] = last[0];
            for k in 1..bins {
                up[k] = last[k].max(up[k - 1].min(loud[k - 1]));
            }
            down[bins - 1] = last[bins - 1];
            for k in (0..bins - 1).rev() {
                down[k] = last[k].max(down[k + 1].min(loud[k + 1]));
            }
            for k in 1..bins {
                if up[k] > last[k] && up[k] >= down[k] {
                    turn[k] = turn[k - 1] * across[k - 1];
                }
            }
            for k in (0..bins - 1).rev() {
                if down[k] > last[k] && down[k] > up[k] {
                    turn[k] = turn[k + 1] * across[k].conj();
                }
            }
        }
    }

    /// Drops the source no frame will read again, now and then.
    fn forget(&mut self) {
        // A frame around a beginning may be further back than its turn says.
        let back = self.around + self.hop as i64 + self.reach;
        while self.begins.front().is_some_and(|on| on.at < self.centre as i64 - 2 * back) {
            self.begins.pop_front();
        }
        let need = self.centre.round() as i64 - back;
        let gone = (need - self.base).clamp(0, self.input[0].len() as i64) as usize;
        if gone >= 2 * self.len {
            for c in &mut self.input {
                c.drain(..gone);
            }
            self.base += gone as i64;
        }
    }
}
