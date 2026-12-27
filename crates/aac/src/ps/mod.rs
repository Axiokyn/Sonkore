//! Parametric stereo (ISO/IEC 14496-3, 8.6.4): two channels out of one, and a
//! few numbers that say how each band is placed between them.

mod blur;
mod data;
mod maps;
mod mix;
mod split;
mod tables;

use crate::bits::Bits;
use crate::sbr::qmf::Slots;
use blur::Blur;
use data::{Frame, Known};
use mix::{Mix, Past, Way};
use split::{LOW, Low, REACH, Split};
use tables::{BANDS_20, BANDS_34};

/// Room for the bands of a slot: 71 or 91.
const ROW: usize = 96;

pub struct Ps {
    slots: usize,
    known: Known,
    /// The header to start with.
    first: Option<data::Header>,
    /// The stream has changed it.
    varied: bool,
    /// What this packet has.
    frame: Option<Frame>,
    /// 34 values and 91 bands, and not 20 and 71.
    many: bool,
    /// For each of the two.
    splits: [Split; 2],
    blurs: [Blur; 2],
    /// The lowest subbands, from [`REACH`] slots before the frame to as many
    /// after it.
    low: Vec<Low>,
    /// Where the last frame left them.
    mix: Mix,
    past: Past,
    way: Box<Way>,
}

impl Ps {
    /// `slots` of each frame, 32 or 30.
    pub fn new(slots: usize) -> Ps {
        Ps {
            slots,
            known: Known::NONE,
            first: None,
            varied: false,
            frame: None,
            many: false,
            splits: [false, true].map(Split::new),
            blurs: [false, true].map(Blur::new),
            low: vec![([0.0; LOW], [0.0; LOW]); slots + 2 * REACH],
            mix: Mix::MIDDLE,
            past: mix::STRAIGHT,
            way: Box::new(Way::NEW),
        }
    }

    /// Reads what the packet has, up to `end` at most. If it is damaged the
    /// stereo stays as it was.
    pub fn read(&mut self, bits: &mut Bits, end: usize) {
        let mut known = self.known.clone();
        match data::read(bits, &mut known, self.slots).filter(|_| bits.pos() <= end) {
            Some(frame) => {
                self.varied |= self.known.header.is_some_and(|h| Some(h) != known.header);
                self.known = known;
                self.frame = Some(frame);
            }
            None => {
                self.known.told = [false; 4];
                bits.seek(end);
            }
        }
    }

    /// Makes the two channels of what is in `left`, which has [`REACH`] slots
    /// more than the frame.
    pub fn run(&mut self, left: &mut Slots, right: &mut Slots) {
        for (low, (re, im)) in self.low[REACH..].iter_mut().zip(left.re.iter().zip(&left.im)) {
            *low = (*re.first_chunk().unwrap_or(&[0.0; LOW]), *im.first_chunk().unwrap_or(&[0.0; LOW]));
        }
        let Some(header) = self.known.header else {
            right.re.copy_from_slice(&left.re);
            right.im.copy_from_slice(&left.im);
            self.low.copy_within(self.slots.., 0);
            return;
        };
        let frame = self.frame.take().unwrap_or_else(|| Frame::still(header, self.known.last, self.slots));
        let many = frame.header.many().unwrap_or(self.many);
        if many != self.many {
            self.many = many;
            self.blurs[usize::from(many)].clear();
            self.mix.remap(many);
            self.past = mix::STRAIGHT;
        }
        let (split, blur) = (&self.splits[usize::from(many)], &mut self.blurs[usize::from(many)]);
        let (follows, mirrored): (&[u8], _) = if many { (&BANDS_34, 9..12) } else { (&BANDS_20, 0..2) };
        let mut sound = [[0.0; ROW]; 2];
        let mut unlike = [[0.0; ROW]; 2];
        let mut made = [[[0.0; ROW]; 2]; 2];
        for e in 0..frame.count {
            let next = mix::mix(&frame, e, many, &mut self.past);
            let slots = frame.edges[e]..frame.edges[e + 1];
            self.way.set(&self.mix, &next, slots.len().max(1), follows, mirrored.clone());
            self.mix = next;
            for n in slots {
                let [re, im] = &mut sound;
                if let Some(low) = self.low[n..].first_chunk() {
                    split.split(low, re, im);
                }
                split.rest(&left.re[n], re);
                split.rest(&left.im[n], im);
                blur.run(&sound, &mut unlike);
                self.way.run(&sound, &unlike, &mut made);
                for (slots, made) in [&mut *left, &mut *right].into_iter().zip(&made) {
                    split.join(&made[0], &mut slots.re[n]);
                    split.join(&made[1], &mut slots.im[n]);
                }
            }
        }
        blur.settle();
        self.low.copy_within(self.slots.., 0);
    }

    /// What comes does not follow what came.
    pub fn lost(&mut self) {
        self.known.told = [false; 4];
        self.frame = None;
        self.low.fill(([0.0; LOW], [0.0; LOW]));
        self.blurs.iter_mut().for_each(Blur::clear);
    }

    /// Leaves it as new, but for the first header, that serves until another
    /// comes: unless they are known to change.
    pub fn reset(&mut self) {
        self.lost();
        self.known = Known { header: self.first.filter(|_| !self.varied), ..Known::NONE };
        self.many = false;
        self.mix = Mix::MIDDLE;
        self.past = mix::STRAIGHT;
    }

    pub fn keep(&mut self) {
        self.frame = None;
        self.first = self.first.or(self.known.header);
    }

    /// Nothing that it needs is still to come.
    pub fn settled(&self) -> bool {
        self.known.header.is_some() && self.known.told == [true; 4]
    }
}
