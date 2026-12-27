use super::Shape;
use std::sync::LazyLock;

/// How many frequencies each scale factor covers, by sampling rate: 44100,
/// 48000 and 32000 Hz, then their halves and their quarters. (ISO/IEC
/// 11172-3, table B.8, and 13818-3, table B.2; those of MPEG 2.5 aren't in the
/// standard. Taken from FFmpeg's `mpegaudiodec_common.c`, LGPL-2.1-or-later.)
#[rustfmt::skip]
const LONG: [[u16; 22]; 9] = [
    [4, 4, 4, 4, 4, 4, 6, 6, 8, 8, 10, 12, 16, 20, 24, 28, 34, 42, 50, 54, 76, 158],
    [4, 4, 4, 4, 4, 4, 6, 6, 6, 8, 10, 12, 16, 18, 22, 28, 34, 40, 46, 54, 54, 192],
    [4, 4, 4, 4, 4, 4, 6, 6, 8, 10, 12, 16, 20, 24, 30, 38, 46, 56, 68, 84, 102, 26],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 18, 22, 26, 32, 38, 46, 54, 62, 70, 76, 36],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54],
    [12, 12, 12, 12, 12, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 76, 90, 2, 2, 2, 2, 2],
];

/// The same for each of the three windows of a short block.
#[rustfmt::skip]
const SHORT: [[u16; 13]; 9] = [
    [4, 4, 4, 4, 6, 8, 10, 12, 14, 18, 22, 30, 56],
    [4, 4, 4, 4, 6, 6, 10, 12, 14, 16, 20, 26, 66],
    [4, 4, 4, 4, 6, 8, 12, 16, 20, 26, 34, 42, 12],
    [4, 4, 4, 6, 6, 8, 10, 14, 18, 26, 32, 42, 18],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 32, 44, 12],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18],
    [4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18],
    [8, 8, 8, 12, 16, 20, 24, 28, 36, 2, 2, 2, 26],
];

/// The parts of a granule that have a scale factor each, in the order of the
/// file: first the long ones, then each short band three times, one for each
/// window.
pub struct Parts {
    starts: [u16; 40],
    pub count: usize,
    /// How many are long.
    pub long: usize,
}

impl Parts {
    fn new(rate: usize, shape: Shape) -> Parts {
        let long = match shape {
            Shape::Long => 22,
            Shape::Short => 0,
            // At 8000 Hz they reach frequency 72, not 36: there is no
            // document that says what happens there.
            Shape::Mixed => {
                if rate < 3 {
                    8
                } else {
                    6
                }
            }
        };
        let first = match shape {
            Shape::Long => 13,
            Shape::Short => 0,
            Shape::Mixed => 3,
        };
        let short = SHORT[rate][first..].iter().flat_map(|&width| [width; 3]);
        let mut parts = Parts { starts: [576; 40], count: 0, long };
        let mut at = 0;
        for width in LONG[rate][..long].iter().copied().chain(short) {
            parts.starts[parts.count] = at;
            parts.count += 1;
            at += width;
        }
        assert_eq!(at, 576);
        parts
    }

    #[inline(always)]
    pub fn range(&self, part: usize) -> std::ops::Range<usize> {
        self.starts[part].into()..self.starts[part + 1].into()
    }

    /// The first frequency of the short windows.
    pub fn short_from(&self) -> usize {
        self.starts[self.long].into()
    }
}

static PARTS: LazyLock<[[Parts; 3]; 9]> = LazyLock::new(|| {
    std::array::from_fn(|rate| [Shape::Long, Shape::Short, Shape::Mixed].map(|shape| Parts::new(rate, shape)))
});

pub fn parts(rate: usize, shape: Shape) -> &'static Parts {
    &PARTS[rate][shape as usize]
}
