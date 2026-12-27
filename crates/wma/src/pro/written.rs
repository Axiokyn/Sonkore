//! Streams of WMA Pro with all that it has: see [`written`](crate::written).

use super::Pro;
use super::block::Channel;
use crate::asf::Format;
use crate::bits::Bits;
use crate::written::{Dice, Line, Packer, extra, put_trims, save};

/// A frame by chance, that ends where the decoder says.
fn frame(format: &Format, dice: &mut Dice, trims: [u32; 2]) -> Line {
    let mut pro = Pro::new(format).unwrap();
    let frames = &mut pro.frames;
    let shape = frames.layout.shape;
    let mut line = Line::default();
    line.chance(dice, 400, |bytes| {
        let mut bits = Bits::new(bytes);
        let done = frames.tiles.read(&mut bits, shape);
        done.map(|_| bits.pos()).map_err(|_| bits.pos())
    });
    if frames.layout.channels > 1 {
        let (sent, all) = (dice.roll(2) as u32, dice.roll(2) as u32);
        line.put(sent, 1);
        if sent != 0 {
            line.put(all, 1);
            (0..all as usize * frames.layout.channels.pow(2)).for_each(|_| line.put(dice.roll(16) as u32, 4));
        }
    }
    if frames.layout.gains {
        line.put(dice.roll(256) as u32, 8);
    }
    put_trims(&mut line, trims, shape.frame);
    // Block after block, since few go well.
    let (mut count, mut all) = (0, false);
    while !all {
        count += 1;
        let most = line.len() + 8 * usize::from(format.block_align);
        line.chance(dice, most, |bytes| {
            let mut bits = Bits::new(bytes);
            frames.head(&mut bits).unwrap();
            frames.channels.iter_mut().for_each(Channel::start);
            for tile in std::iter::from_fn(|| frames.tiles.next()).take(count) {
                let done = frames.block.decode(&mut bits, &mut frames.layout, &mut frames.channels, &tile, false);
                done.map_err(|_| bits.pos())?;
                // To keep factors when none have come in the frame has no
                // meaning: FFmpeg takes some of another time.
                let mut ours = frames.channels.iter().enumerate().filter(|(i, _)| tile.has(*i)).map(|(_, own)| own);
                if ours.clone().any(|channel| channel.coded) && ours.any(|channel| channel.sent.is_none()) {
                    return Err(bits.pos());
                }
            }
            all = frames.tiles.next().is_none();
            Ok(bits.pos())
        });
    }
    if format.extra[14] & 0x40 == 0 {
        line.put(1, 1 + dice.roll(9) as u32);
    }
    line
}

/// A stream that is never louder than full scale.
fn stream(format: &Format, count: usize, trims: [u32; 2]) -> Vec<(u64, Vec<u8>)> {
    let (mut frames, mut dice) = (Vec::new(), Dice(7));
    let length = Pro::new(format).unwrap().frame();
    let pack = |frames: &[Line]| {
        let mut packer = Packer::new(format, format.extra[14] & 0x40 != 0, length);
        frames.iter().for_each(|line| packer.frame(line, true));
        packer.finish()
    };
    while frames.len() < count {
        let i = frames.len();
        // The first one that gives something is the second.
        let trims = [if i == 1 { trims[0] } else { 0 }, if i + 1 == count { trims[1] } else { 0 }];
        let line = frame(format, &mut dice, trims);
        if line.len() >= 8 * usize::from(format.block_align) {
            continue;
        }
        frames.push(line);
        let (mut decoder, mut out) = (Pro::new(format).unwrap(), Vec::new());
        let fine = pack(&frames).iter().all(|(_, packet)| decoder.decode(packet, &mut out).is_ok());
        decoder.finish(&mut out);
        if !fine || out.iter().any(|sample| sample.abs() > 1.0) {
            // Half of what a frame gives only comes with the next one: it can
            // be that one that is too loud.
            frames.truncate(i.saturating_sub(dice.roll(10) / 9));
        }
    }
    pack(&frames)
}

#[test]
#[ignore = "writes the files that the other tests read"]
fn write_the_files() {
    // One flag for a length before each frame and another for the gains; then
    // how many times a block is halved, and how long the frames are.
    for (name, channels, mask, rate, bits, flags, align, count, trims) in [
        ("pro-2.wma", 2, 3, 44100, 16, 0x40 | 0x80 | 3 << 3 | 6, 700, 24, [0, 0]),
        ("pro-5.1.wma", 6, 0x3F, 48000, 24, 2 << 3 | 6, 1500, 12, [0, 0]),
        ("pro-7.1.wma", 8, 0x63F, 96000, 24, 0x40 | 3 << 3 | 6, 2500, 8, [0, 0]),
        ("pro-1.wma", 1, 4, 22050, 16, 4 << 3, 500, 16, [100, 77]),
        ("pro-long.wma", 2, 3, 44100, 16, 0x40 | 5 << 3, 2000, 8, [0, 0]),
        ("pro-3.wma", 3, 7, 16000, 16, 0x40 | 1 << 3 | 2, 900, 8, [0, 0]),
        ("pro-6.1.wma", 7, 0x13F, 48000, 24, 0x80 | 6, 1800, 8, [0, 0]),
    ] {
        let format = Format {
            tag: 0x162,
            channels,
            rate,
            bytes_per_second: 20000,
            block_align: align,
            bits: bits as u16,
            extra: extra(bits, mask, flags),
        };
        save(name, &format, &stream(&format, count, trims));
    }
}
