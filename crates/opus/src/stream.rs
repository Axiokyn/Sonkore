//! One stream of an Opus packet: which of the two models plays each frame, and
//! how one gives way to the other (RFC 6716, section 4.5).

use crate::celt::{Celt, FADE, Span, WINDOW};
use crate::packet::{Kind, Mode, Packet};
use crate::range::Range;
use crate::silk::Silk;
use crate::{Error, Planes, Result, after};

/// Frames of a redundant block or of a transition: 5 ms.
const JOINT: usize = 240;
/// The highest peak a frame can have: 18 dB over full scale, far from any music.
/// Damaged bytes can say up to a hundred thousand.
const LOUDEST: f64 = 8.0;
/// The first band of the transform when the speech model has those below.
const HYBRID_START: usize = 17;

pub struct Stream {
    channels: usize,
    silk: Silk,
    celt: Celt,
    /// The last frame that was there.
    last: Option<Last>,
    /// Sound of a redundant block, or made up for a transition.
    joint: Planes,
    /// Sound of the speech model in a frame.
    speech: Planes,
    /// Sound of the frame.
    frame: Planes,
    /// State of the range decoder after the last packet, which the encoder can
    /// have written down to compare.
    pub range: u32,
}

#[derive(Clone, Copy)]
struct Last {
    kind: Kind,
    /// It had a redundant block of the transform at its end.
    redundant: bool,
}

/// Goes from `from` to what there is in `x`, in 2.5 ms.
fn fade_in(x: &mut [f64], from: &[f64]) {
    for ((x, from), w) in x.iter_mut().zip(from).zip(WINDOW.iter()) {
        *x = from + w * w * (*x - from);
    }
}

/// Goes from what there is in `x` to `to`.
fn fade_out(x: &mut [f64], to: &[f64]) {
    for ((x, to), w) in x.iter_mut().zip(to).zip(WINDOW.iter()) {
        *x += w * w * (to - *x);
    }
}

fn span(start: usize, end: usize, stereo: bool, frames: usize) -> Span {
    let log = (frames / FADE).trailing_zeros() as usize;
    Span { start, end, channels: 1 + stereo as usize, log }
}

impl Stream {
    pub fn new(channels: usize) -> Stream {
        let planes = |len: usize| [vec![0.0; len], vec![0.0; len]];
        Stream {
            channels,
            silk: Silk::new(channels),
            celt: Celt::new(channels),
            last: None,
            joint: planes(JOINT),
            speech: planes(2880),
            frame: planes(2880),
            range: 0,
        }
    }

    pub fn reset(&mut self) {
        self.silk.reset();
        self.celt.reset();
        self.last = None;
    }

    /// Writes the frames of a packet at the start of `out`. If one is too loud to
    /// be true the packet is damaged, and all before it is forgotten.
    pub fn decode(&mut self, packet: &Packet, out: &mut Planes) -> Result<()> {
        let frames = packet.kind.frames;
        for (i, part) in packet.parts().enumerate() {
            if part.len() <= 1 {
                // Nothing to say: the encoder wants this to go on as it was.
                self.make_up(frames);
                self.range = 0;
            } else {
                self.play(packet.kind, part)?;
            }
            if self.is_too_loud(frames) {
                return Err(Error::Invalid("a damaged Opus packet"));
            }
            self.hand_out(i * frames, frames, out);
        }
        Ok(())
    }

    /// The same for frames that are lost, up to the length of `out`.
    pub fn conceal(&mut self, frames: usize, out: &mut Planes) {
        let mut at = 0;
        while at < frames {
            // In pieces of a length that there is.
            let left = frames - at;
            let piece = [2880, 1920, 960, 480, 240].into_iter().find(|&piece| piece <= left).unwrap_or(FADE);
            self.make_up(piece);
            if self.is_too_loud(piece) {
                self.make_up(piece);
            }
            self.hand_out(at, piece.min(left), out);
            at += piece;
        }
    }

    /// Whether the frame cannot be true. Then all is forgotten, as what it left
    /// would go on sounding in the next ones.
    fn is_too_loud(&mut self, frames: usize) -> bool {
        let mut sound = self.frame[..self.channels].iter().flat_map(|frame| &frame[..frames]);
        let too_loud = !sound.all(|x| x.abs() <= LOUDEST);
        if too_loud {
            self.reset();
            self.celt.miss();
        }
        too_loud
    }

    fn hand_out(&self, at: usize, frames: usize, out: &mut Planes) {
        for (out, frame) in out.iter_mut().zip(&self.frame).take(self.channels) {
            out[at..at + frames].copy_from_slice(&frame[..frames]);
        }
    }

    /// Goes on from the last frame without a packet.
    fn make_up(&mut self, frames: usize) {
        let Some(last) = &mut self.last else {
            self.frame.iter_mut().for_each(|frame| frame[..frames].fill(0.0));
            return;
        };
        last.redundant = false;
        let kind = last.kind;
        if kind.mode == Mode::Silk {
            self.silk.conceal(frames, &mut self.frame);
            return;
        }
        let start = if kind.mode == Mode::Hybrid { HYBRID_START } else { 0 };
        for at in (0..frames).step_by(960) {
            let piece = (frames - at).min(960);
            self.celt.conceal(&span(start, kind.end_band, kind.stereo, piece), &mut after(&mut self.frame, at));
            if kind.mode == Mode::Hybrid {
                self.silk.conceal(piece, &mut self.speech);
                self.add_speech(at, piece);
            }
        }
    }

    fn add_speech(&mut self, at: usize, frames: usize) {
        for (frame, speech) in self.frame.iter_mut().zip(&self.speech).take(self.channels) {
            frame[at..at + frames].iter_mut().zip(speech).for_each(|(x, speech)| *x += speech);
        }
    }

    /// Makes up the 5 ms that a transition starts from.
    fn make_up_joint(&mut self, frames: usize) {
        let frames = frames.min(JOINT);
        self.make_up(frames);
        for (joint, frame) in self.joint.iter_mut().zip(&self.frame) {
            joint[..frames].copy_from_slice(&frame[..frames]);
        }
    }

    /// Decodes 5 ms of the transform, coded apart, and gives its final range.
    fn decode_joint(&mut self, kind: Kind, bytes: &[u8]) -> Result<u32> {
        let mut range = Range::new(bytes);
        let span = span(0, kind.end_band, kind.stereo, JOINT);
        self.celt.decode(&mut range, &span, &mut after(&mut self.joint, 0))?;
        Ok(range.size())
    }

    /// Decodes a frame of `bytes` into `self.frame`.
    fn play(&mut self, kind: Kind, bytes: &[u8]) -> Result<()> {
        let Kind { mode, frames, stereo, .. } = kind;
        let mut range = Range::new(bytes);
        let before = self.last.map(|last| last.kind.mode);
        let was_redundant = self.last.is_some_and(|last| last.redundant);

        // From one model to the other without a redundant block, what was
        // playing goes on for 5 ms under the new one.
        let mut transition = match (before, mode) {
            (Some(Mode::Silk | Mode::Hybrid), Mode::Celt) => !was_redundant,
            (Some(Mode::Celt), Mode::Silk | Mode::Hybrid) => true,
            _ => false,
        };
        if transition && mode == Mode::Celt {
            self.make_up_joint(frames);
        }

        // Whether the redundant block goes at the beginning, and its bytes.
        let mut redundant = None;
        if mode != Mode::Celt {
            if before == Some(Mode::Celt) {
                self.silk.reset();
            }
            self.silk.decode(&mut range, kind.silk_rate / 1000, 1 + stereo as usize, frames, &mut self.speech);
            redundant = find_redundant(&mut range, mode, bytes)?;
            transition &= redundant.is_none();
            if transition {
                self.make_up_joint(frames);
            }
        }
        let mut other_range = 0;
        if let Some((true, block)) = redundant {
            other_range = self.decode_joint(kind, block)?;
        }

        if mode == Mode::Silk {
            self.frame.iter_mut().for_each(|frame| frame[..frames].fill(0.0));
            // The last block of the transform fades out over a silent one.
            let covered = was_redundant && matches!(redundant, Some((true, _)));
            if before == Some(Mode::Hybrid) && !covered {
                let span = span(0, kind.end_band, stereo, FADE);
                self.celt.decode(&mut Range::new(&[255, 255]), &span, &mut after(&mut self.frame, 0))?;
            }
        } else {
            if before.is_some_and(|before| before != mode) && !was_redundant {
                self.celt.reset();
            }
            let start = if mode == Mode::Hybrid { HYBRID_START } else { 0 };
            let span = span(start, kind.end_band, stereo, frames);
            self.celt.decode(&mut range, &span, &mut after(&mut self.frame, 0))?;
        }
        if mode != Mode::Celt {
            self.add_speech(0, frames);
        }

        if let Some((false, block)) = redundant {
            self.celt.reset();
            other_range = self.decode_joint(kind, block)?;
            for (frame, joint) in self.frame.iter_mut().zip(&self.joint) {
                fade_out(&mut frame[frames - FADE..frames], &joint[FADE..]);
            }
        }
        if transition || matches!(redundant, Some((true, _))) {
            for (frame, joint) in self.frame.iter_mut().zip(&self.joint) {
                if frames >= JOINT {
                    frame[..FADE].copy_from_slice(&joint[..FADE]);
                    fade_in(&mut frame[FADE..JOINT], &joint[FADE..]);
                } else {
                    fade_in(&mut frame[..FADE], joint);
                }
            }
        }
        self.range = range.size() ^ other_range;
        self.last = Some(Last { kind, redundant: matches!(redundant, Some((false, _))) });
        Ok(())
    }
}

/// A frame of the speech model may have 5 ms of the transform behind, for its
/// beginning or its end, so that a change of model is not heard.
fn find_redundant<'a>(range: &mut Range, mode: Mode, bytes: &'a [u8]) -> Result<Option<(bool, &'a [u8])>> {
    let hybrid = mode == Mode::Hybrid;
    let need = if hybrid { 37 } else { 17 };
    if range.tell() + need > bytes.len() as i32 * 8 || hybrid && !range.bit(12) {
        return Ok(None);
    }
    let at_start = range.bit(1);
    let read = |range: &Range| (range.tell() as usize).div_ceil(8);
    let size = if hybrid { range.uniform(256) as usize + 2 } else { bytes.len().saturating_sub(read(range)) };
    let Some(rest) = bytes.len().checked_sub(size).filter(|&rest| rest >= read(range)) else {
        return Err(Error::Invalid("a damaged Opus frame"));
    };
    range.shorten(size);
    Ok(Some((at_start, &bytes[rest..])))
}
