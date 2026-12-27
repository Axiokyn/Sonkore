//! SILK, the speech model (section 4.2): one or two channels at 8, 12 or
//! 16 kHz, in frames of 10 or 20 ms, and their way to 48 kHz.

mod channel;
mod filter;
mod fixed;
mod indices;
mod lost;
mod stereo;
mod tables;

use crate::Planes;
use crate::range::Range;
use crate::resample::Resampler;
use channel::Channel;
use indices::{After, Form, LONGEST};
use stereo::Stereo;
use tables::{REPEATS_2, REPEATS_3};

pub struct Silk {
    /// Channels of the output.
    channels: usize,
    /// Channels in the last packet: the first one is the middle if there are two.
    coded: usize,
    sides: [Channel; 2],
    stereo: Stereo,
    /// The last frame had no side channel.
    middle_only: bool,
    resamplers: [Resampler; 2],
    /// A frame of each channel, after two samples of the one before.
    lines: [Vec<f64>; 2],
}

/// What a packet says of its frames before them.
#[derive(Clone, Copy, Default)]
struct Flags {
    active: [bool; 3],
    /// Frames that repeat the ones of the packet before, in case it was lost.
    repeats: [bool; 3],
}

impl Flags {
    fn read_active(&mut self, range: &mut Range, count: usize) {
        self.active[..count].fill_with(|| range.bit(1));
        self.repeats[0] = range.bit(1);
    }

    fn read_repeats(&mut self, range: &mut Range, count: usize) {
        if self.repeats[0] && count > 1 {
            let bits = 1 + if count == 2 { range.pick(&REPEATS_2) } else { range.pick(&REPEATS_3) };
            self.repeats = std::array::from_fn(|i| bits >> i & 1 != 0);
        }
    }
}

impl Silk {
    pub fn new(channels: usize) -> Silk {
        Silk {
            channels,
            coded: 0,
            sides: [Channel::new(16), Channel::new(16)],
            stereo: Stereo::default(),
            middle_only: false,
            resamplers: [Resampler::new(16), Resampler::new(16)],
            lines: [vec![0.0; LONGEST + 2], vec![0.0; LONGEST + 2]],
        }
    }

    /// Starts again, as after a frame of the transform.
    pub fn reset(&mut self) {
        self.sides.iter_mut().for_each(|side| *side = Channel::new(side.rate()));
        self.resamplers.iter_mut().for_each(Resampler::reset);
        self.stereo = Stereo::default();
        self.middle_only = false;
    }

    /// Writes `frames` at the start of `out`, or 10 ms if they are less. The
    /// `rate` is in kHz.
    pub fn decode(&mut self, range: &mut Range, rate: usize, coded: usize, frames: usize, out: &mut Planes) {
        let was = self.coded;
        let mono_now = coded == 1 && was == 2 && self.sides[0].rate() == rate;
        if coded > was {
            self.sides[1] = Channel::new(rate);
            self.resamplers[1] = Resampler::new(rate);
        }
        for c in 0..coded {
            if self.sides[c].rate() != rate {
                self.sides[c] = Channel::new(rate);
                self.resamplers[c] = Resampler::new(rate);
            }
        }
        if coded == 2 && was == 1 {
            self.stereo.forget_side();
            self.resamplers[1] = self.resamplers[0].clone();
        }
        self.coded = coded;
        self.run(Some(range), frames, mono_now, out);
    }

    /// The same for frames that are not there.
    pub fn conceal(&mut self, frames: usize, out: &mut Planes) {
        self.run(None, frames, false, out);
        self.sides[..self.coded].iter_mut().for_each(Channel::free_gain);
    }

    fn run(&mut self, mut range: Option<&mut Range>, frames: usize, mono_now: bool, out: &mut Planes) {
        let rate = self.sides[0].rate();
        let form = Form { rate, parts: if frames < 960 { 2 } else { 4 } };
        let count = (frames / 960).max(1);
        let mut flags = [Flags::default(); 2];
        if let Some(range) = &mut range {
            self.skip_repeats(range, form, count, &mut flags);
        }
        for i in 0..count {
            let at = i * form.parts * 240;
            self.frame(range.as_deref_mut(), form, i, &flags, mono_now && i == 0, out, at);
        }
    }

    /// Reads the start of the packet up to its own frames.
    fn skip_repeats(&mut self, range: &mut Range, form: Form, count: usize, flags: &mut [Flags; 2]) {
        let flags = &mut flags[..self.coded];
        for flags in flags.iter_mut() {
            flags.read_active(range, count);
        }
        for flags in flags.iter_mut() {
            flags.read_repeats(range, count);
        }
        for i in 0..count {
            for c in 0..self.coded {
                if !flags[c].repeats[i] {
                    continue;
                }
                if self.coded == 2 && c == 0 {
                    stereo::read_weights(range);
                    if !flags[1].repeats[i] {
                        stereo::read_middle_only(range);
                    }
                }
                let after = if i > 0 && flags[c].repeats[i - 1] { After::Frame } else { After::Nothing };
                self.sides[c].read(range, form, true, after);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        mut range: Option<&mut Range>,
        form: Form,
        i: usize,
        flags: &[Flags; 2],
        mono_now: bool,
        out: &mut Planes,
        at: usize,
    ) {
        let mut weights = self.stereo.weights;
        let mut middle_only = false;
        if self.coded == 2
            && let Some(range) = range.as_deref_mut()
        {
            weights = stereo::read_weights(range);
            middle_only = !flags[1].active[i] && stereo::read_middle_only(range);
            if !middle_only && self.middle_only {
                self.sides[1].forget();
            }
        }
        let lost = range.is_none();
        let has_side = if lost { !self.middle_only } else { !middle_only };
        for c in 0..self.coded {
            let line = &mut self.lines[c][2..];
            if c == 1 && !has_side {
                line[..form.len()].fill(0.0);
                continue;
            }
            let after = match i {
                0 => After::Nothing,
                _ if c == 1 && self.middle_only => After::Sound,
                _ => After::Frame,
            };
            self.sides[c].decode(range.as_deref_mut(), form, flags[c].active[i], after, line);
        }
        if !lost {
            self.middle_only = middle_only;
        }

        let len = form.len();
        let [first, second] = &mut self.lines;
        if self.channels == 2 && self.coded == 2 {
            self.stereo.unmix(first, second, weights, form);
        } else {
            self.stereo.pass(first, len);
        }
        let [left, right] = out;
        let to = at..at + form.parts * 240;
        self.resamplers[0].run(&first[1..=len], &mut left[to.clone()]);
        if self.channels == 2 {
            if self.coded == 2 {
                self.resamplers[1].run(&second[1..=len], &mut right[to]);
            } else if mono_now {
                self.resamplers[1].run(&first[1..=len], &mut right[to]);
            } else {
                right[to.clone()].copy_from_slice(&left[to]);
            }
        }
    }
}
