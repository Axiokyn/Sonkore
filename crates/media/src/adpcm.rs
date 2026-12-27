//! ADPCM: 4 bits per sample, each a step from the one before. Microsoft's,
//! and IMA's as WAV files and as QuickTime (AIFF-C, CAF) block it. Integer
//! arithmetic that the formats state, to 16 bits.

use crate::track::{Codec, Samples};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Microsoft,
    Ima,
    /// Blocks of 34 bytes, 64 samples of one channel.
    QuickTime,
}

pub struct Adpcm {
    kind: Kind,
    channels: usize,
    /// Frames in a whole block.
    block: usize,
    /// Microsoft's pairs of predictor weights.
    weights: Vec<[i32; 2]>,
    /// One block, a channel after another.
    planes: Vec<Vec<i32>>,
    /// QuickTime's: how each channel ended the block before.
    states: Vec<Option<Step>>,
}

impl Adpcm {
    /// `size`: the bytes of a block. None if they cannot hold one.
    pub fn new(kind: Kind, channels: usize, size: usize, weights: Vec<[i32; 2]>) -> Option<Adpcm> {
        let block = match kind {
            Kind::Microsoft => size.checked_sub(7 * channels)? * 2 / channels + 2,
            Kind::Ima => size.checked_sub(4 * channels)? / (4 * channels) * 8 + 1,
            Kind::QuickTime => (size == 34 * channels).then_some(64)?,
        };
        let weights = if weights.is_empty() { MICROSOFT.to_vec() } else { weights };
        Some(Adpcm {
            kind,
            channels,
            block,
            weights,
            planes: vec![Vec::with_capacity(block); channels],
            states: vec![None; channels],
        })
    }

    pub fn block(&self) -> usize {
        self.block
    }

    fn microsoft(&mut self, packet: &[u8]) -> Option<()> {
        let n = self.channels;
        let (head, codes) = packet.split_at_checked(7 * n)?;
        let word = |at: usize| i32::from(i16::from_le_bytes([head[at], head[at + 1]]));
        let mut states: Vec<_> = (0..n)
            .map(|c| {
                let weights = self.weights.get(usize::from(head[c])).copied().unwrap_or([256, 0]);
                (weights, word(n + 2 * c), word(3 * n + 2 * c), word(5 * n + 2 * c))
            })
            .collect();
        for (plane, &(_, _, newer, older)) in self.planes.iter_mut().zip(&states) {
            plane.extend([older, newer]);
        }
        for (i, code) in codes.iter().flat_map(|b| [b >> 4, b & 15]).enumerate() {
            let (weights, step, newer, older) = &mut states[i % n];
            let signed = i32::from(code) - if code >= 8 { 16 } else { 0 };
            let guess = (*newer * weights[0] + *older * weights[1]) >> 8;
            let sample = (guess + signed * *step).clamp(-32768, 32767);
            (*older, *newer) = (*newer, sample);
            *step = ((ADAPT[usize::from(code)] * *step) >> 8).clamp(16, i32::MAX / 768);
            self.planes[i % n].push(sample);
        }
        Some(())
    }

    fn ima(&mut self, packet: &[u8]) -> Option<()> {
        let n = self.channels;
        let (head, codes) = packet.split_at_checked(4 * n)?;
        let mut states: Vec<_> = head
            .as_chunks::<4>()
            .0
            .iter()
            .map(|h| Step { sample: i32::from(i16::from_le_bytes([h[0], h[1]])), index: usize::from(h[2]).min(88) })
            .collect();
        for (plane, state) in self.planes.iter_mut().zip(&states) {
            plane.push(state.sample);
        }
        // Eight samples of each channel in turn, the low half of a byte first.
        for group in codes.chunks_exact(4 * n) {
            for (c, bytes) in group.chunks_exact(4).enumerate() {
                self.planes[c].extend(bytes.iter().flat_map(|b| [b & 15, b >> 4]).map(|code| states[c].next(code)));
            }
        }
        Some(())
    }

    fn quicktime(&mut self, packet: &[u8]) -> Option<()> {
        if packet.len() < 34 * self.channels {
            return None;
        }
        for ((plane, last), block) in self.planes.iter_mut().zip(&mut self.states).zip(packet.chunks_exact(34)) {
            let head = i16::from_be_bytes([block[0], block[1]]);
            let mut state = Step { sample: i32::from(head & !127), index: usize::from(head as u16 & 127).min(88) };
            // The head has no room for the sample's low bits: where it only
            // repeats how the last block ended, that is better.
            if let Some(last) = last.filter(|l| l.index == state.index && (l.sample - state.sample).abs() < 128) {
                state = last;
            }
            plane.extend(block[2..].iter().flat_map(|b| [b & 15, b >> 4]).map(|code| state.next(code)));
            *last = Some(state);
        }
        Some(())
    }
}

impl Codec for Adpcm {
    fn decode(&mut self, packet: &[u8], out: &mut Samples) -> usize {
        self.planes.iter_mut().for_each(Vec::clear);
        let whole = match self.kind {
            Kind::Microsoft => self.microsoft(packet),
            Kind::Ima => self.ima(packet),
            Kind::QuickTime => self.quicktime(packet),
        };
        if whole.is_none() {
            return 0;
        }
        let frames = self.planes.iter().map(Vec::len).min().unwrap_or(0);
        out.integers((0..frames).flat_map(|f| self.planes.iter().map(move |plane| plane[f] << 16)));
        frames
    }

    fn frames(&mut self, packet: &[u8]) -> usize {
        let left = |head: usize| packet.len().saturating_sub(head * self.channels);
        match self.kind {
            Kind::Microsoft if left(7) > 0 => left(7) * 2 / self.channels + 2,
            Kind::Ima if left(4) > 0 => left(4) / (4 * self.channels) * 8 + 1,
            Kind::QuickTime if packet.len() >= 34 * self.channels => 64,
            _ => 0,
        }
    }

    fn preroll(&self) -> u64 {
        // (From the start: the low bits come all the way from there. It takes
        // a moment, for a format that hardly exists.)
        if self.kind == Kind::QuickTime { 1 << 48 } else { 0 }
    }

    fn reset(&mut self) {
        self.states.fill(None);
    }
}

#[derive(Clone, Copy)]
struct Step {
    sample: i32,
    index: usize,
}

impl Step {
    fn next(&mut self, code: u8) -> i32 {
        let step = i32::from(STEPS[self.index]);
        let mut change = step >> 3;
        for bit in 0..3 {
            if code & 4 >> bit != 0 {
                change += step >> bit;
            }
        }
        let change = if code & 8 != 0 { -change } else { change };
        self.sample = (self.sample + change).clamp(-32768, 32767);
        let turn = [-1, -1, -1, -1, 2, 4, 6, 8][usize::from(code & 7)];
        self.index = self.index.saturating_add_signed(turn).min(88);
        self.sample
    }
}

const ADAPT: [i32; 16] = [230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409, 307, 230, 230, 230];

const MICROSOFT: [[i32; 2]; 7] = [[256, 0], [512, -256], [0, 0], [192, 64], [240, 0], [460, -208], [392, -232]];

const STEPS: [u16; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];
