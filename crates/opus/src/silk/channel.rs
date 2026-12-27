//! A channel of the speech model: from the indices of each frame to its sound
//! (sections 4.2.7.4 to 4.2.7.9).
//!
//! The encoder carries this same decoder inside, in integers, and corrects what
//! its roundings do to the sound. So the memory of the filters is kept here bit
//! by bit as there; but the sound is read from it before it is rounded and
//! limited to 16 bits, as only the memory needs that.

use std::ops::Range as Span;

use super::filter::{Book, Filter, Lsf, NARROW, ORDER, WIDE, expand, from_lsf};
use super::fixed::{inverse, mul16, mul32, power, ratio, round};
use super::indices::{After, Before, Form, Indices, LONGEST, Voice, read_pulses};
use super::lost::{Last, Room, Sounding, noise};
use super::tables::{
    CONTOURS, CONTOURS_10MS, CONTOURS_NARROW, CONTOURS_NARROW_10MS, LTP_SCALES, LTP_TAPS_0, LTP_TAPS_1, LTP_TAPS_2,
    OFFSETS,
};
use crate::range::Range;

/// Taps of the filter that repeats the pitch.
pub const LTP: usize = 5;
/// Samples of the past that it reaches: 20 ms at 16 kHz.
pub const HISTORY: usize = 320;

#[derive(Clone)]
pub struct Channel {
    form: Form,
    pub book: &'static Book,
    before: Before,
    gain: i32,
    lsf: Lsf,
    /// Nothing decoded yet at this sampling rate.
    pub fresh: bool,
    /// Voice and pitch lag of the last frame.
    pub voice: Voice,
    pub lag: usize,
    /// The last pulses, in 1/16384 of their gain.
    pub excitation: [i32; LONGEST],
    /// The last sound in 16 bits, and space for the frame.
    pub past: [i16; HISTORY + LONGEST],
    /// The end of the last sound in 1/16384 of its gain, and that gain, in
    /// 1/65536.
    pub tail: [i32; ORDER],
    pub level: i32,
    pub last: Last,
    pub room: Room,
}

/// Undoes the short-term filter over a stretch of the past.
pub fn whiten(past: &[i16], filter: &[i16], span: Span<usize>) -> impl Iterator<Item = i32> {
    span.map(|at| {
        let before = past[at - filter.len()..at].iter().rev();
        let predicted = filter.iter().zip(before).fold(0i32, |sum, (&a, &x)| sum.wrapping_add(a as i32 * x as i32));
        limit(round(((past[at] as i32) << 12).wrapping_sub(predicted), 12)) as i32
    })
}

fn limit(x: i32) -> i16 {
    x.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// The gain of an index, from 2 to 88 dB in 64 steps, in 1/65536.
fn gain_of(index: i32) -> i32 {
    power((mul16(1907825, index) + 2090).min(3967))
}

impl Channel {
    pub fn new(rate: usize) -> Channel {
        let book = if rate == 16 { &WIDE } else { &NARROW };
        Channel {
            form: Form { rate, parts: 2 },
            book,
            before: Before { voiced: false, lag: 0 },
            gain: 10,
            lsf: [0; ORDER],
            fresh: true,
            voice: Voice::Quiet,
            lag: 100,
            excitation: [0; LONGEST],
            past: [0; HISTORY + LONGEST],
            tail: [0; ORDER],
            level: 1 << 16,
            last: Last::new(rate),
            room: Room::new(book.order),
        }
    }

    pub fn rate(&self) -> usize {
        self.form.rate
    }

    /// Forgets the sound: what a side channel does when it comes back.
    pub fn forget(&mut self) {
        self.past.fill(0);
        self.tail = [0; ORDER];
        self.lag = 100;
        self.gain = 10;
        self.voice = Voice::Quiet;
        self.fresh = true;
    }

    /// After a loss the gain may go down as much as it wants.
    pub fn free_gain(&mut self) {
        self.gain = 10;
    }

    pub fn read(&mut self, range: &mut Range, form: Form, active: bool, after: After) -> (Indices, [i32; LONGEST]) {
        let indices = Indices::read(range, form, self.book, active, after, &mut self.before);
        let mut pulses = [0; LONGEST];
        read_pulses(range, &indices, form.len(), &mut pulses);
        (indices, pulses)
    }

    /// Decodes a frame, or makes it up if there is no packet.
    pub fn decode(&mut self, range: Option<&mut Range>, form: Form, active: bool, after: After, out: &mut [f64]) {
        self.form = form;
        let out = &mut out[..form.len()];
        match range {
            Some(range) => {
                let (indices, pulses) = self.read(range, form, active, after);
                self.play(&indices, &pulses, after, out);
            }
            None => self.conceal(form, out),
        }
        self.past.copy_within(form.len()..HISTORY + form.len(), 0);
        self.glue(out);
    }

    fn gains(&mut self, indices: &Indices, parts: usize, after: After) -> [i32; 4] {
        let mut gains = [0; 4];
        for (i, gain) in gains[..parts].iter_mut().enumerate() {
            let index = indices.gains[i];
            if i == 0 && after != After::Frame {
                self.gain = index.max(self.gain - 16);
            } else {
                let step = index - 4;
                let double = 8 + self.gain;
                self.gain += if step > double { 2 * step - double } else { step };
            }
            self.gain = self.gain.clamp(0, 63);
            *gain = gain_of(self.gain);
        }
        gains
    }

    /// The filters of both halves of the frame, and whether they are different.
    fn filters(&mut self, indices: &Indices) -> ([Filter; 2], bool) {
        let order = self.book.order;
        let lsf = self.book.decode(indices.lsf, &indices.lsf_steps);
        let filter = from_lsf(&lsf[..order]);
        let mut filters = [filter; 2];
        let two = indices.interpolation < 4 && !self.fresh;
        if two {
            let mut between = self.lsf;
            for (x, &new) in between.iter_mut().zip(&lsf) {
                *x += ((indices.interpolation * (new as i32 - *x as i32)) >> 2) as i16;
            }
            filters[0] = from_lsf(&between[..order]);
        }
        self.lsf = lsf;
        if self.last.count > 0 {
            filters.iter_mut().for_each(|filter| expand(filter, 63570));
        }
        (filters, two)
    }

    fn play(&mut self, indices: &Indices, pulses: &[i32; LONGEST], after: After, out: &mut [f64]) {
        let form = self.form;
        let order = self.book.order;
        let gains = self.gains(indices, form.parts, after);
        let (filters, two) = self.filters(indices);
        let voiced = indices.voice == Voice::Voiced;
        let (mut lags, mut taps, mut scale) = ([0; 4], [[0; LTP]; 4], 0);
        if voiced {
            scale = LTP_SCALES[indices.scale] as i32;
            for i in 0..form.parts {
                lags[i] = lag(form, indices, i);
                taps[i] = [&LTP_TAPS_0[..], &LTP_TAPS_1, &LTP_TAPS_2][indices.periodicity][indices.taps[i]]
                    .map(|tap| (tap as i32) << 7);
            }
        }

        // The pulses, with an offset that keeps silence from being digital and
        // signs that only the seed tells.
        let offset = (OFFSETS[voiced as usize][indices.offset] as i32) << 4;
        let mut seed = indices.seed;
        for (x, &pulse) in self.excitation.iter_mut().zip(&pulses[..form.len()]) {
            seed = noise(seed);
            let level = (pulse << 14) - pulse.signum() * (80 << 4) + offset;
            *x = if seed < 0 { -level } else { level };
            seed = seed.wrapping_add(pulse);
        }

        // What the pitch filter repeats, in 1/32768 of the gain; and the sound.
        let mut residual = [0i32; HISTORY + LONGEST];
        let mut line = [0i32; ORDER + LONGEST];
        line[..ORDER].copy_from_slice(&self.tail);
        let part = form.part();
        for i in 0..form.parts {
            let filter = &filters[i / 2][..order];
            let here = i * part..(i + 1) * part;
            let at = HISTORY + here.start;
            let gain = gains[i];
            let change = if gain == self.level { 1 << 16 } else { ratio(self.level, gain) };
            if change != 1 << 16 {
                for x in &mut line[here.start..here.start + ORDER] {
                    *x = mul32(change, *x);
                }
            }
            self.level = gain;

            // From a voice that was made up to a frame without it, not at once.
            let fading = self.last.count > 0 && self.voice == Voice::Voiced && !voiced && i < 2;
            if fading {
                taps[i] = [0, 0, 1 << 12, 0, 0];
                lags[i] = self.lag;
            }
            let mut excitation = [0; LONGEST / 4];
            let excitation = &mut excitation[..part];
            excitation.copy_from_slice(&self.excitation[here.clone()]);
            if voiced || fading {
                let lag = lags[i];
                let reach = at - lag - LTP / 2..at;
                if i == 0 || i == 2 && two {
                    let mut over = inverse(gain, 47);
                    if i == 0 {
                        // The first one leans less on a past that may be lost.
                        over = mul16(over, scale) << 2;
                    }
                    let white = whiten(&self.past, filter, reach.clone());
                    residual[reach].iter_mut().zip(white).for_each(|(to, x)| *to = mul16(over, x));
                } else if change != 1 << 16 {
                    residual[reach].iter_mut().for_each(|x| *x = mul32(change, *x));
                }
                for (at, x) in (at..).zip(excitation.iter_mut()) {
                    let past = residual[at - lag - 2..at - lag + 3].iter().rev();
                    let repeated =
                        taps[i].iter().zip(past).fold(2i32, |sum, (&tap, &x)| sum.wrapping_add(mul16(x, tap)));
                    *x = x.wrapping_add(repeated << 1);
                    residual[at] = *x << 1;
                }
            }

            let rough = gain >> 6;
            for (j, x) in here.zip(excitation) {
                let past = line[ORDER + j - order..ORDER + j].iter().rev();
                let start = order as i32 / 2;
                let predicted =
                    filter.iter().zip(past).fold(start, |sum, (&a, &x)| sum.wrapping_add(mul16(x, a as i32)));
                let sound = x.wrapping_add(predicted << 4);
                line[ORDER + j] = sound;
                out[j] = sound as f64 * rough as f64 / (1 << 24) as f64;
                self.past[HISTORY + j] = limit(round(mul32(sound, rough), 8));
            }
        }
        self.tail.copy_from_slice(&line[form.len()..][..ORDER]);

        self.voice = indices.voice;
        if self.voice == Voice::Quiet {
            self.room.learn(form, &self.lsf, &gains, &self.excitation);
        }
        let frame =
            Sounding { form, voice: self.voice, gains: &gains, filter: &filters[1], lags: &lags, taps: &taps, scale };
        self.last.learn(&frame);
        self.last.count = 0;
        self.lag = lags[form.parts - 1];
        self.fresh = false;
    }
}

/// Pitch lag of a subframe: from 2 to 18 ms.
fn lag(form: Form, indices: &Indices, i: usize) -> usize {
    let change = match (form.rate, form.parts) {
        (8, 4) => CONTOURS_NARROW[i][indices.contour],
        (8, _) => CONTOURS_NARROW_10MS[i][indices.contour],
        (_, 4) => CONTOURS[i][indices.contour],
        _ => CONTOURS_10MS[i][indices.contour],
    } as i32;
    let (least, most) = (2 * form.rate as i32, 18 * form.rate as i32);
    (least + indices.lag + change).clamp(least, most) as usize
}
