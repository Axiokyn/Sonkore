//! Streams made by chance, for the parts of the formats that no encoder at
//! hand writes. The bits that say how something is coded are chosen; those of
//! the codes themselves come by chance, as long as the decoder takes them.
//! That it reads them well is for FFmpeg to say: `tests/data/make.sh` makes
//! files of them and compares.

#[path = "../tests/common/container.rs"]
mod container;
#[path = "../tests/common/dice.rs"]
mod dice;

use container::{PLAIN, Shape, Wave};
pub use dice::Dice;

use crate::asf::Format;

/// Bits, one after another.
#[derive(Clone, Default)]
pub struct Line(pub Vec<bool>);

impl Line {
    pub fn put(&mut self, value: u32, count: u32) {
        assert!(count == 32 || value >> count == 0, "{value} in {count} bits");
        self.0.extend((0..count).rev().map(|i| value >> i & 1 != 0));
    }

    pub fn add(&mut self, other: &[bool]) {
        self.0.extend(other);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.chunks(8).map(|bits| bits.iter().zip((0..8).rev()).map(|(&bit, i)| u8::from(bit) << i).sum()).collect()
    }

    /// Goes on with bits by chance, `most` in all, until `read` takes them. It
    /// says where it got to, and whether all was well up to there. What comes
    /// after is left out.
    pub fn chance(&mut self, dice: &mut Dice, most: usize, mut read: impl FnMut(&[u8]) -> Result<usize, usize>) {
        let from = self.len();
        for tries in 1.. {
            assert!(tries < 100_000, "no luck");
            while self.len() < most {
                self.0.push(dice.roll(2) == 0);
            }
            let failed = match read(&self.bytes()) {
                Ok(end) if end <= self.len() => {
                    self.0.truncate(end);
                    return;
                }
                Ok(end) | Err(end) => end,
            };
            // Most of what was read is good: only the last bits change.
            let back = if tries % 40 == 0 { 0 } else { failed.min(self.len()).saturating_sub(dice.roll(300)) };
            self.0.truncate(back.max(from));
        }
    }
}

/// Lays frames in the packets of WMA Pro and WMA Lossless.
pub struct Packer {
    align: usize,
    size_bits: u32,
    measured: bool,
    packets: Vec<(u64, Vec<u8>)>,
    /// What the packet being filled has after its header.
    line: Line,
    /// How much of it is of a frame that started before.
    over: usize,
    entry: bool,
    /// No frame has started in it.
    fresh: bool,
    /// The last frame, which says whether another one comes after it.
    waiting: Option<Line>,
    count: usize,
    ms: f64,
}

impl Packer {
    pub fn new(format: &Format, measured: bool, frame: usize) -> Packer {
        Packer {
            align: usize::from(format.block_align),
            size_bits: format.block_align.ilog2() + 4,
            measured,
            packets: Vec::new(),
            line: Line::default(),
            over: 0,
            entry: false,
            fresh: true,
            waiting: None,
            count: 0,
            ms: frame as f64 * 1000.0 / f64::from(format.rate),
        }
    }

    fn room(&self) -> usize {
        8 * self.align - 6 - self.size_bits as usize
    }

    /// Adds a frame; `entry`: decoding can start at it.
    pub fn frame(&mut self, frame: &Line, entry: bool) {
        self.put(true);
        if self.fresh {
            (self.entry, self.fresh) = (entry, false);
        }
        let mut line = Line::default();
        if self.measured {
            // One bit closes the frame, and another says whether more come.
            line.put(frame.len() as u32 + self.size_bits + 2, self.size_bits);
        }
        line.add(&frame.0);
        if self.measured {
            line.put(1, 1);
        }
        self.waiting = Some(line);
    }

    /// Puts the last frame in its place.
    fn put(&mut self, more: bool) {
        let Some(mut frame) = self.waiting.take() else { return };
        self.count += 1;
        // Whether another one starts in this packet.
        frame.0.push(more && self.line.len() + frame.len() + 1 < self.room());
        let mut left = &frame.0[..];
        while self.line.len() + left.len() >= self.room() {
            let (here, after) = left.split_at(self.room() - self.line.len());
            self.line.add(here);
            self.close();
            self.over = after.len();
            left = after;
        }
        self.line.add(left);
    }

    fn close(&mut self) {
        let mut packet = Line::default();
        packet.put(self.packets.len() as u32 & 15, 4);
        packet.put(u32::from(self.entry) << 1, 2);
        packet.put(self.over.min((1 << self.size_bits) - 1) as u32, self.size_bits);
        packet.add(&self.line.0);
        packet.0.resize(8 * self.align, false);
        self.packets.push(((self.count as f64 * self.ms) as u64, packet.bytes()));
        self.line.0.clear();
        (self.over, self.entry, self.fresh) = (0, false, true);
    }

    pub fn finish(mut self) -> Vec<(u64, Vec<u8>)> {
        self.put(false);
        if self.line.len() > 0 {
            self.close();
        }
        self.packets
    }
}

/// The extra data that WMA Pro and WMA Lossless share.
pub fn extra(bits: u16, mask: u32, flags: u16) -> Vec<u8> {
    let mut extra = bits.to_le_bytes().to_vec();
    extra.extend(mask.to_le_bytes());
    extra.extend([0; 8]);
    extra.extend(flags.to_le_bytes());
    extra.extend([0; 2]);
    extra
}

/// How many frames of sound of a frame to leave out at its start and at its
/// end.
pub fn put_trims(line: &mut Line, trims: [u32; 2], frame: usize) {
    line.put(u32::from(trims != [0; 2]), 1);
    if trims != [0; 2] {
        for trim in trims {
            line.put(u32::from(trim > 0), 1);
            if trim > 0 {
                line.put(trim, frame.ilog2() + 1);
            }
        }
    }
}

/// Writes a file for the tests.
pub fn save(name: &str, format: &Format, packets: &[(u64, Vec<u8>)]) {
    let wave = Wave {
        tag: format.tag,
        channels: format.channels,
        rate: format.rate,
        bytes_per_second: format.bytes_per_second,
        block_align: format.block_align,
        bits: format.bits,
        extra: &format.extra,
    };
    let last = packets.last().map_or(0, |packet| packet.0);
    let shape = Shape { size: usize::from(format.block_align) + 30, ..PLAIN };
    let file = container::write(&wave, packets, &shape, last + 1);
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    std::fs::write(folder.join(name), file).unwrap();
}
