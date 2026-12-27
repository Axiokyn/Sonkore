//! Streams of WMA Lossless with all that it has: see [`written`](crate::written).

use super::Lossless;
use crate::asf::Format;
use crate::written::{Dice, Line, Packer, extra, put_trims, save};

/// Writes what the filters missed the way it is read.
fn put_missed(line: &mut Line, sample: i32, mean: &mut u32, smooth: u32) {
    let value = (sample << 1 ^ sample >> 31) as u32;
    let around = (*mean + (1 << smooth)) >> (smooth + 1);
    let low = if around <= 1 { 0 } else { 32 - (around - 1).leading_zeros() };
    let high = value >> low;
    if high < 32 {
        (0..high).for_each(|_| line.put(1, 1));
        line.put(0, 1);
    } else {
        line.put(u32::MAX, 32);
        line.put(0, 1);
        let length = 32 - (high - 32).max(1).leading_zeros();
        line.put(length - 1, 5);
        line.put(high - 32, length);
    }
    line.put(value & ((1 << low) - 1), low);
    *mean = value + *mean - (*mean >> smooth);
}

struct Writer {
    dice: Dice,
    channels: usize,
    bits: u32,
    frame: usize,
    halves: u32,
    later: bool,
    gains: bool,
    means: [u32; 8],
    smooth: u32,
    sides: bool,
}

impl Writer {
    /// How the filters are where decoding can start.
    fn start(&mut self, line: &mut Line) {
        let dice = &mut self.dice;
        let fixed = dice.roll(2) == 0;
        self.sides = self.channels == 2 && dice.roll(2) == 0;
        let joint = self.channels > 1 && dice.roll(2) == 0;
        line.put(0, 1);
        [fixed, self.sides, joint].iter().for_each(|&on| line.put(u32::from(on), 1));
        if fixed {
            // Its weights have to add up to less than one, or it goes off.
            let (order, shift) = (1 + dice.roll(16) as u32, 5 + dice.roll(8) as u32);
            line.put(order - 1, 4);
            line.put(shift, 4);
            (0..order).for_each(|_| line.put(dice.roll((1 << shift) / order as usize) as u32, shift));
        }
        if joint {
            let (half, shift) = (1 + dice.roll(16) as u32, 12 + dice.roll(4) as u32);
            line.put(half - 1, 4);
            line.put(shift, 4);
            let sent = dice.roll(2) == 0;
            line.put(u32::from(sent), 1);
            if sent {
                let size = (shift + 1).next_power_of_two().ilog2();
                line.put(6, size);
                let count = 2 * half as usize * self.channels.pow(2) + self.channels * (self.channels - 1) / 2;
                (0..count).for_each(|_| line.put(dice.roll(200) as u32, 8));
            }
        }
        let sent = dice.roll(2) == 0;
        line.put(u32::from(sent), 1);
        for _ in 0..self.channels {
            let count = 1 + dice.roll(8);
            line.put(count as u32 - 1, 3);
            let orders: Vec<u32> = (0..count).map(|_| [8, 16, 16, 24, 32, 32, 128, 256][dice.roll(8)]).collect();
            orders.iter().for_each(|order| line.put(order / 8 - 1, 7));
            // FFmpeg forgets the sign of the weights sent for a shift under 14.
            let shifts: Vec<u32> =
                (0..count).map(|_| if sent { 14 + dice.roll(2) } else { 12 + dice.roll(4) } as u32).collect();
            shifts.iter().for_each(|&shift| line.put(shift, 4));
            if sent {
                for (order, shift) in orders.into_iter().zip(shifts) {
                    let few = 1 + dice.roll(order.min(20) as usize) as u32;
                    line.put(few - 1, order.next_power_of_two().ilog2());
                    line.put(6, (shift + 1).next_power_of_two().ilog2());
                    // Eight bits with their sign.
                    (0..few).for_each(|_| line.put((dice.roll(17) as u32).wrapping_sub(8) & 255, 8));
                }
            }
        }
        self.smooth = dice.roll(8) as u32;
        line.put(self.smooth, 3);
        // How far apart the values are.
        line.put([0, 0, 1, 4][dice.roll(4)], 8);
        self.means = [0; 8];
    }

    fn block(&mut self, line: &mut Line, length: usize, entry: bool) {
        line.put(u32::from(entry), 1);
        if entry {
            self.start(line);
        }
        let raw = self.dice.roll(8) == 0;
        line.put(u32::from(raw), 1);
        let coded: Vec<bool> = (0..self.channels).map(|_| self.dice.roll(6) > 0).collect();
        if !raw {
            coded.iter().for_each(|&on| line.put(u32::from(on), 1));
            if self.later {
                line.put(0, 1);
            }
        }
        let zeros = match (raw, self.dice.roll(3)) {
            (true, _) => self.bits - 6,
            (_, 0) => 1 + self.dice.roll(3) as u32,
            _ => 0,
        };
        line.put(u32::from(zeros > 0), 1);
        if zeros > 0 {
            line.put(zeros, 5);
        }
        if raw {
            (0..length * self.channels)
                .for_each(|_| line.put(self.dice.roll(1 << (self.bits - zeros)) as u32, self.bits - zeros));
            return;
        }
        for i in (0..self.channels).filter(|&i| coded[i]) {
            let sudden = self.dice.roll(4) == 0;
            line.put(u32::from(sudden), 1);
            if sudden {
                line.put(self.dice.roll(1 << length.ilog2()) as u32, length.ilog2());
            }
            let size = 1 << self.dice.roll(self.bits as usize / 2);
            let mut from = 0;
            if entry {
                let mean = self.dice.roll(size) as u32;
                line.put(mean, self.bits);
                self.means[i] = mean << (self.smooth + 1);
                let depth = self.bits + u32::from(self.sides);
                line.put((self.dice.roll(2 * size) as u32).wrapping_sub(size as u32) & ((1 << depth) - 1), depth);
                from = 1;
            }
            for _ in from..length {
                // Once in a while one that is far from the others.
                let size = if self.dice.roll(100) == 0 { 40 * size } else { size };
                let sample = self.dice.roll(2 * size) as i32 - size as i32;
                put_missed(line, sample, &mut self.means[i], self.smooth);
            }
        }
    }

    fn frame(&mut self, entry: bool, trims: [u32; 2]) -> Line {
        let mut line = Line::default();
        // The same blocks for all the channels, each a multiple of the
        // shortest.
        line.put(1, 1);
        let shortest = self.frame >> self.halves;
        let (mut at, mut lengths) = (0, Vec::new());
        while at < self.frame {
            let most = (self.frame - at) / shortest;
            let count = 1 + self.dice.roll(most);
            if at != self.frame - shortest {
                line.put(count as u32 - 1, self.halves);
            }
            lengths.push(count * shortest);
            at += count * shortest;
        }
        if self.gains {
            line.put(self.dice.roll(256) as u32, 8);
        }
        put_trims(&mut line, trims, self.frame);
        for (i, length) in lengths.into_iter().enumerate() {
            let entry = if i == 0 { entry } else { self.dice.roll(6) == 0 };
            self.block(&mut line, length, entry);
        }
        line
    }
}

/// A stream that decodes without a sample that does not fit.
fn stream(format: &Format, count: usize, trims: [u32; 2], seed: u64) -> Vec<(u64, Vec<u8>)> {
    let probe = Lossless::new(format).unwrap();
    let frame = probe.frame();
    let flags = u16::from_le_bytes([format.extra[14], format.extra[15]]);
    let writer = |seed| Writer {
        dice: Dice(seed),
        channels: usize::from(format.channels),
        bits: probe.bits(),
        frame,
        halves: u32::from(flags >> 3 & 7),
        later: flags & 0x100 != 0,
        gains: flags & 0x80 != 0,
        means: [0; 8],
        smooth: 0,
        sides: false,
    };
    // A frame is good if all goes well up to it.
    let (mut frames, mut dice): (Vec<(Line, bool)>, _) = (Vec::new(), Dice(seed));
    let (mut state, mut failed) = (writer(1), 0);
    while frames.len() < count {
        let i = frames.len();
        let entry = i.is_multiple_of(4);
        let mut next = Writer { dice: Dice(dice.roll(1 << 30) as u64 + 1), ..state };
        let line = next.frame(entry, [if i == 0 { trims[0] } else { 0 }, if i + 1 == count { trims[1] } else { 0 }]);
        frames.push((line, entry));
        let packets = pack(format, &frames, frame);
        let mut decoder = Lossless::new(format).unwrap();
        let mut out = Vec::new();
        let fine = packets.iter().all(|(_, packet)| decoder.decode(packet, &mut out).is_ok());
        decoder.finish(&mut out);
        let wanted = frames.len() * frame - (trims[0] + if i + 1 == count { trims[1] } else { 0 }) as usize;
        if fine && out.len() == wanted * writer(1).channels {
            (state, failed) = (next, 0);
        } else {
            frames.pop();
            failed += 1;
            if failed == 100 {
                // What came before leaves no way on: from the last entry again.
                (frames.len() > 0).then(|| frames.truncate((i - 1) / 4 * 4));
                failed = 0;
            }
        }
    }
    pack(format, &frames, frame)
}

fn pack(format: &Format, frames: &[(Line, bool)], frame: usize) -> Vec<(u64, Vec<u8>)> {
    let mut packer = Packer::new(format, format.extra[14] & 0x40 != 0, frame);
    frames.iter().for_each(|(line, entry)| packer.frame(line, *entry));
    packer.finish()
}

#[test]
#[ignore = "writes the files that the other tests read"]
fn write_the_files() {
    for (name, channels, mask, rate, bits, flags, align, count, trims) in [
        // Frames of 512 but for the last one, with blocks from 64 on.
        ("lossless-16.wma", 2, 3, 44100, 16, 0x181 | 6 | 3 << 3, 1500, 14, [0, 0]),
        ("lossless-24.wma", 2, 3, 48000, 24, 0x101 | 6 | 2 << 3, 2500, 14, [0, 0]),
        ("lossless-old.wma", 1, 4, 22050, 16, 1 | 6 | 2 << 3, 700, 14, [0, 0]),
        ("lossless-5.1.wma", 6, 0x3F, 48000, 24, 0x101 | 6 | 3 << 3, 6000, 6, [100, 77]),
        ("lossless-measured.wma", 2, 3, 44100, 16, 0x141 | 6 | 1 << 3, 1100, 14, [0, 0]),
    ] {
        let format = Format {
            tag: 0x163,
            channels,
            rate,
            bytes_per_second: 20000,
            block_align: align,
            bits: bits as u16,
            extra: extra(bits, mask, flags),
        };
        save(name, &format, &stream(&format, count, trims, 5));
    }
}
