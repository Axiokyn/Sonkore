//! Streams of WMA 1 and 2 with what FFmpeg's encoder does not write: frames
//! that run over from a packet to the next, blocks of varying lengths, noise
//! and line spectral pairs. See [`written`](crate::written).

use super::Standard;
use crate::asf::Format;
use crate::bits::Bits;
use crate::written::{Dice, Line, save};

/// What the decoder keeps from one frame to the next.
struct State {
    standard: Standard,
    /// How much of the packet being filled is of the frame before, how many
    /// frames start in it, and all its bits.
    over: usize,
    count: usize,
    body: Line,
    packets: Vec<Vec<bool>>,
}

impl State {
    fn head(&self) -> usize {
        8 + self.standard.layout.offset_bits as usize
    }

    /// A frame by chance, that ends where the decoder says. It leaves the
    /// decoder ready for the next one.
    fn frame(&mut self, dice: &mut Dice, most: usize) -> Option<Line> {
        // Some of it goes by whole bytes of the packet.
        let before = (self.head() + self.body.len()) % 8;
        let standard = &mut self.standard;
        let (sizes, fresh) = (standard.sizes, self.count == 0);
        let channels = standard.channels.clone();
        let mut line = Line(vec![false; before]);
        let (mut blocks, mut all) = (0, false);
        while !all {
            blocks += 1;
            let limit = line.len() + most;
            line.chance(dice, limit, |bytes| {
                standard.channels.clone_from(&channels);
                (standard.sizes, standard.fresh) = (sizes, fresh);
                let mut bits = Bits::new(bytes);
                bits.skip(before as u32);
                let mut at = 0;
                for _ in 0..blocks {
                    // Exponents kept from none have no sound.
                    let done = standard.block(&mut bits, &mut at);
                    done.ok().filter(|whole| *whole).ok_or(bits.pos())?;
                }
                all = at == standard.layout.frame;
                // The length of the next block is said already: it has to fit.
                if !all && at + standard.layout.sizes[standard.sizes[2]].length > standard.layout.frame {
                    return Err(bits.pos());
                }
                let mut sound = standard.channels.iter().flat_map(|channel| &channel.sound);
                if sound.any(|value| value.abs() > 0.5) {
                    return Err(bits.pos());
                }
                Ok(bits.pos())
            });
        }
        line.0.drain(..before);
        (line.len() < most).then_some(line)
    }

    /// Puts a frame in its place.
    fn put(&mut self, line: &Line, align: usize) {
        self.body.add(&line.0);
        self.count += 1;
        let room = 8 * align - self.head();
        if self.body.len() >= room {
            // The frame ends in the next packet, if only by nothing.
            let rest = self.body.0.split_off(room);
            self.close();
            self.over = rest.len();
            self.body.0 = rest;
        }
    }

    fn close(&mut self) {
        let mut packet = Line::default();
        packet.put(self.packets.len() as u32 & 15, 4);
        packet.put(self.count as u32, 4);
        packet.put(self.over as u32, self.standard.layout.offset_bits);
        packet.add(&self.body.0);
        self.packets.push(packet.0);
        self.body.0.clear();
        (self.over, self.count) = (0, 0);
    }
}

/// A stream that is never louder than full scale.
fn stream(format: &Format, count: usize, seed: u64) -> Vec<(u64, Vec<u8>)> {
    let align = usize::from(format.block_align);
    let mut dice = Dice(seed);
    let ready = Standard::new(format).unwrap();
    let ms = ready.frame() as f64 * 1000.0 / f64::from(format.rate);
    let most = (1 << ready.layout.offset_bits).min(8 * align - 40);
    let mut state = State { standard: ready, over: 0, count: 0, body: Line::default(), packets: Vec::new() };
    let mut done = 0;
    while done < count {
        // The sound that the next one is added to is kept apart, for the
        // decoder does not move it on here.
        let (sizes, channels) = (state.standard.sizes, state.standard.channels.clone());
        let line = state.frame(&mut dice, most);
        let frame = state.standard.frame();
        match line {
            Some(line) if state.count < 13 => {
                state.put(&line, align);
                state.standard.channels.iter_mut().for_each(|channel| channel.sound.copy_within(frame.., 0));
                done += 1;
            }
            _ => (state.standard.sizes, state.standard.channels) = (sizes, channels),
        }
    }
    state.close();
    let packets = state.packets.into_iter().enumerate();
    packets
        .map(|(i, mut packet)| {
            packet.resize(8 * align, false);
            ((i as f64 * ms) as u64, Line(packet).bytes())
        })
        .collect()
}

#[test]
#[ignore = "writes the files that the other tests read"]
fn write_the_files() {
    // The flags: exponents by bands, frames that run over, blocks that vary
    // and how much. FFmpeg does not know the bands of the short blocks of WMA
    // 1, which its files do not seem to have.
    for (i, (tag, rate, channels, bytes_per_second, flags, align)) in [
        (0x161, 44100, 2, 16000, 7 | 3 << 3, 400),
        (0x161, 22050, 1, 2500, 6 | 1 << 3, 250),
        (0x160, 44100, 2, 8000, 3, 150),
        (0x161, 32000, 2, 4000, 7 | 1 << 3, 350),
        (0x160, 16000, 1, 2000, 2, 80),
        (0x161, 8000, 1, 700, 3, 80),
        (0x161, 48000, 2, 5000, 7 | 2 << 3, 350),
        (0x161, 11025, 2, 2500, 6 | 1 << 3, 150),
    ]
    .into_iter()
    .enumerate()
    {
        let mut extra = vec![0; if tag == 0x160 { 4 } else { 10 }];
        let at = if tag == 0x160 { 2 } else { 4 };
        extra[at..at + 2].copy_from_slice(&u16::to_le_bytes(flags));
        let format = Format { tag, channels, rate, bytes_per_second, block_align: align, bits: 16, extra };
        save(&format!("standard-{i}.wma"), &format, &stream(&format, 24, 21 + i as u64));
    }
}
