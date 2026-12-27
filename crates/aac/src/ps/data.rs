//! What a packet says of the stereo (8.6.4.5 and following): for some places
//! of the frame, how each band is shared by the two channels, how alike they
//! are and how their phases differ. Follows FFmpeg's `aacps_common.c`
//! (LGPL-2.1+).

use std::sync::LazyLock;

use super::maps;
use super::tables::*;
use crate::bits::Bits;
use crate::huffman::Book;
use crate::sbr::tables::Codes;

/// Envelopes in a frame at most, and one more to reach its end.
pub const ENVELOPES: usize = 5;
pub const BANDS: usize = 34;

/// Shares, likeness, and the phases: between the channels and of both.
pub const SHARE: usize = 0;
pub const LIKENESS: usize = 1;
pub const BETWEEN: usize = 2;
pub const OVERALL: usize = 3;

/// One value for each band, of each of the four.
pub type Set = [[i32; BANDS]; 4];

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Header {
    shares: bool,
    likenesses: bool,
    extended: bool,
    /// Steps of the shares: 31 values, and not 15.
    pub fine: bool,
    /// The other way of making two channels, by turning them.
    pub turned: bool,
    /// How many bands each of the four comes in.
    pub counts: [usize; 4],
}

impl Header {
    fn read(&mut self, bits: &mut Bits) -> Option<()> {
        let bands = [10, 20, 34];
        self.shares = bits.bit();
        if self.shares {
            let mode = bits.get(3) as usize;
            self.counts[SHARE] = *bands.get(mode % 3).filter(|_| mode < 6)?;
            self.counts[BETWEEN] = [5, 11, 17][mode % 3];
            self.counts[OVERALL] = self.counts[BETWEEN];
            self.fine = mode >= 3;
        }
        self.likenesses = bits.bit();
        if self.likenesses {
            let mode = bits.get(3) as usize;
            self.counts[LIKENESS] = *bands.get(mode % 3).filter(|_| mode < 6)?;
            self.turned = mode >= 3;
        }
        self.extended = bits.bit();
        Some(())
    }

    /// Whether it takes the 34 bands; none if it does not matter.
    pub fn many(&self) -> Option<bool> {
        let any = self.shares || self.likenesses;
        let many = (self.shares && self.counts[SHARE] == 34) || (self.likenesses && self.counts[LIKENESS] == 34);
        any.then_some(many)
    }
}

/// What a frame is told.
#[derive(Clone)]
pub struct Frame {
    pub header: Header,
    pub count: usize,
    /// Where each envelope starts and the last ends, in slots.
    pub edges: [usize; ENVELOPES + 1],
    pub sets: [Set; ENVELOPES],
}

impl Frame {
    /// The same all along.
    pub fn still(header: Header, set: Set, slots: usize) -> Frame {
        let mut frame = Frame { header, count: 1, edges: [0; ENVELOPES + 1], sets: [set; ENVELOPES] };
        frame.edges[1] = slots;
        frame
    }
}

/// What is known up to now.
#[derive(Clone)]
pub struct Known {
    pub header: Option<Header>,
    /// The values of the last envelope, and which of them were told since the
    /// last time that something was missing.
    pub last: Set,
    pub told: [bool; 4],
}

impl Known {
    pub const NONE: Known = Known { header: None, last: [[0; BANDS]; 4], told: [false; 4] };
}

struct Way {
    book: Book,
    moved: i32,
}

/// Along frequency and along time: the shares, coarse and fine, the likeness
/// and the two phases.
static BOOKS: LazyLock<[[Way; 2]; 5]> = LazyLock::new(|| {
    let way = |codes: Codes| Way { book: Book::in_order(codes.0), moved: i32::from(codes.1) };
    [
        [way(IID_FREQ), way(IID_TIME)],
        [way(IID_FREQ_FINE), way(IID_TIME_FINE)],
        [way(ICC_FREQ), way(ICC_TIME)],
        [way(IPD_FREQ), way(IPD_TIME)],
        [way(OPD_FREQ), way(OPD_TIME)],
    ]
});

/// Reads what a packet has. None if it is damaged; then `known` is of no use.
pub fn read(bits: &mut Bits, known: &mut Known, slots: usize) -> Option<Frame> {
    let mut header = known.header.unwrap_or_default();
    if bits.bit() {
        header.read(bits)?;
        for (kind, values) in known.last.iter_mut().enumerate() {
            let old = known.header.map_or(0, |h| h.counts[kind]);
            maps::recount(values, old, header.counts[kind]);
        }
        known.header = Some(header);
    } else if known.header.is_none() {
        return None;
    }
    let mut frame = Frame::still(header, known.last, slots);
    let free = bits.bit();
    let which = bits.get(2) as usize;
    if free {
        frame.count = which + 1;
        for e in 1..=frame.count {
            frame.edges[e] = bits.get(5) as usize + 1;
            if frame.edges[e] < frame.edges[e - 1] || frame.edges[e] > slots {
                return None;
            }
        }
    } else {
        frame.count = [0, 1, 2, 4][which];
        for e in 1..=frame.count {
            frame.edges[e] = e * slots / frame.count;
        }
    }
    let mut one = |bits: &mut Bits, frame: &mut Frame, e: usize, kind: usize| {
        let by_time = bits.bit();
        let way = &BOOKS[if kind == SHARE { usize::from(header.fine) } else { kind + 1 }][usize::from(by_time)];
        let next = |bits: &mut Bits| way.book.read(bits) as i32 + way.moved;
        // What it leans on is not known: as it was.
        let lost = by_time && !known.told[kind];
        known.told[kind] |= !by_time;
        let mut value = 0;
        for band in 0..header.counts[kind] {
            let last = known.last[kind][band];
            value = if by_time { last } else { value } + next(bits);
            match kind {
                SHARE if value.abs() > if header.fine { 15 } else { 7 } && !lost => return None,
                LIKENESS if !(0..8).contains(&value) && !lost => return None,
                BETWEEN | OVERALL => value &= 7,
                _ => {}
            }
            if !lost {
                known.last[kind][band] = value;
            }
        }
        frame.sets[e][kind] = known.last[kind];
        Some(())
    };
    for (kind, on) in [(SHARE, header.shares), (LIKENESS, header.likenesses)] {
        for e in 0..frame.count {
            if on {
                one(bits, &mut frame, e, kind)?;
            } else {
                frame.sets[e][kind] = [0; BANDS];
            }
        }
    }
    let mut phases = false;
    if header.extended {
        let mut count = bits.get(4) as usize;
        if count == 15 {
            count += bits.get(8) as usize;
        }
        let end = bits.pos() + 8 * count;
        while bits.pos() + 8 <= end {
            if bits.get(2) != 0 {
                continue;
            }
            phases = bits.bit();
            for e in 0..if phases { frame.count } else { 0 } {
                one(bits, &mut frame, e, BETWEEN)?;
                one(bits, &mut frame, e, OVERALL)?;
            }
            bits.skip(1);
        }
        if bits.pos() > end {
            return None;
        }
        bits.seek(end);
    }
    for kind in [(SHARE, header.shares), (LIKENESS, header.likenesses), (BETWEEN, phases), (OVERALL, phases)] {
        if !kind.1 {
            known.last[kind.0] = [0; BANDS];
            known.told[kind.0] = true;
            frame.sets.iter_mut().for_each(|set| set[kind.0] = [0; BANDS]);
        }
    }
    // The last one goes on to the end of the frame.
    if frame.edges[frame.count] < slots {
        frame.sets[frame.count] = known.last;
        frame.count += 1;
        frame.edges[frame.count] = slots;
    }
    Some(frame)
}
