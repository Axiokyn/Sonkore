//! The engine's pitch, tempo and rate stage: a [`Shifter`] that follows a
//! [`StretchControl`], built while there is something to do and freed when
//! there is not, so that a bit-perfect session holds no buffers.

use std::sync::Arc;

use crate::{Shifter, StretchControl};

/// The worker's side of a [`StretchControl`].
pub struct Stage {
    control: Arc<StretchControl>,
    rate: u32,
    channels: usize,
    shifter: Option<Box<Shifter>>,
}

impl Stage {
    pub fn new(control: Arc<StretchControl>, rate: u32, channels: usize) -> Stage {
        Stage { control, rate, channels, shifter: None }
    }

    pub fn control(&self) -> &Arc<StretchControl> {
        &self.control
    }

    /// Whether it holds anything.
    pub fn is_built(&self) -> bool {
        self.shifter.is_some()
    }

    /// Takes the control's values, building what they need. Nothing happens
    /// while they are neutral.
    pub fn sync(&mut self) {
        let c = &self.control;
        if c.is_neutral() || self.channels == 0 {
            return;
        }
        let shifter = self.shifter.get_or_insert_with(|| Box::new(Shifter::new(self.rate, self.channels)));
        shifter.set((c.pitch_semitones() / 12.0).exp2(), c.tempo(), c.rate());
    }

    /// Takes interleaved frames and appends to `out` everything ready.
    pub fn process(&mut self, frames: &[f64], out: &mut Vec<f64>) {
        if let Some(s) = &mut self.shifter {
            s.put(frames);
        }
        self.receive(out);
    }

    fn receive(&mut self, out: &mut Vec<f64>) {
        if let Some(s) = &mut self.shifter {
            let from = out.len();
            out.resize(from + s.available() * self.channels, 0.0);
            s.receive(&mut out[from..]);
        }
    }

    /// The end of the stream: all it holds goes to `out`.
    pub fn finish(&mut self, out: &mut Vec<f64>) {
        if let Some(s) = &mut self.shifter {
            s.finish();
        }
        self.receive(out);
    }

    /// Back to neutral: all it holds goes to `out`, joining the source that
    /// goes on after it, and it is freed.
    pub fn settle(&mut self, out: &mut Vec<f64>) {
        if let Some(s) = &mut self.shifter {
            s.finish_plain();
        }
        self.receive(out);
        self.release();
    }

    /// Drops everything it holds (a seek).
    pub fn clear(&mut self) {
        if let Some(s) = &mut self.shifter {
            s.clear();
        }
    }

    /// Frees it; the next [`sync`](Stage::sync) builds it again.
    pub fn release(&mut self) {
        self.shifter = None;
    }

    /// Source frames taken that have not come out yet.
    pub fn held(&self) -> f64 {
        self.shifter.as_ref().map_or(0.0, |s| s.held())
    }
}
