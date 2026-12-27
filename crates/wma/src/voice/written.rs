//! Streams of WMA Voice with all that it has but music: see
//! [`written`](crate::written).

use super::Voice;
use crate::asf::Format;
use crate::bits::Bits;
use crate::written::{Dice, Line, save};

/// Lays superframes in packets.
fn pack(format: &Format, superframes: &[Line], together: bool) -> Vec<(u64, Vec<u8>)> {
    let align = usize::from(format.block_align);
    let size_bits = 3 + align.next_power_of_two().ilog2();
    let room = 8 * align - 11 - size_bits as usize;
    let (mut packets, mut done, mut over) = (Vec::new(), 0, Vec::new());
    while done < superframes.len() || !over.is_empty() {
        let (from, mut body) = (done, over.clone());
        while body.len() < room && done < superframes.len() {
            body.extend(&superframes[done].0);
            done += 1;
        }
        let mut packet = Line::default();
        packet.put(packets.len() as u32 & 15, 4);
        packet.put(u32::from(together), 1);
        packet.put((done - from) as u32, 6);
        packet.put(over.len() as u32, size_bits);
        over = body.split_off(room.min(body.len()));
        packet.add(&body);
        packet.0.resize(8 * align, false);
        packets.push((done as u64 * 480_000 / u64::from(format.rate), packet.bytes()));
    }
    packets
}

/// A stream that is never louder than full scale.
fn stream(format: &Format, count: usize, together: bool, seed: u64) -> Vec<(u64, Vec<u8>)> {
    let (mut superframes, mut dice) = (Vec::new(), Dice(seed));
    while superframes.len() < count {
        // What a superframe can have depends on those before.
        let mut before = Voice::new(format).unwrap().reader;
        for line in &superframes {
            let line: &Line = line;
            before.read(&mut Bits::new(&line.bytes()), together).unwrap();
        }
        let mut line = Line::default();
        line.put(1, 1);
        if dice.roll(8) == 0 {
            line.put(1, 1);
            line.put(dice.roll(481) as u32, 12);
        } else {
            line.put(0, 1);
        }
        // No longer than a packet has room for.
        line.chance(&mut dice, 8 * usize::from(format.block_align) - 30, |bytes| {
            let mut bits = Bits::new(bytes);
            let done = before.clone().read(&mut bits, together);
            done.map(|_| bits.pos()).map_err(|_| bits.pos())
        });
        superframes.push(line);
        let (mut decoder, mut out) = (Voice::new(format).unwrap(), Vec::new());
        let packets = pack(format, &superframes, together);
        let fine = packets.iter().all(|(_, packet)| decoder.decode(packet, &mut out).is_ok());
        decoder.finish(&mut out);
        if !fine || out.iter().any(|sample| sample.abs() > 1.0) {
            // It can be the one before that leaves no way on.
            superframes.truncate((superframes.len() - 1).saturating_sub(dice.roll(10) / 9));
        }
    }
    pack(format, &superframes, together)
}

#[test]
#[ignore = "writes the files that the other tests read"]
fn write_the_files() {
    // Each file has other kinds of frame with the shortest codes, which are
    // the ones that come out most often.
    for (i, (rate, flags, together, align)) in [
        (8000, 0, false, 120),
        (11025, 0x4000, true, 150),
        (16000, 0x1000, true, 200),
        (22050, 0x1000 | 0x2000, true, 200),
        (8000, 0x2000, true, 100),
        (16000, 0x1000 | 0x4000, false, 200),
    ]
    .into_iter()
    .enumerate()
    {
        let mut extra = vec![0; 18];
        extra.extend(u32::to_le_bytes(flags));
        let mut codes = Line::default();
        (0..17).for_each(|kind| codes.put((kind + 17 - 3 * i as u32) % 17 / 3, 3));
        extra.extend(codes.bytes());
        extra.resize(46, 0);
        let format =
            Format { tag: 0x0A, channels: 1, rate, bytes_per_second: 2000, block_align: align, bits: 16, extra };
        save(&format!("voice-{i}.wma"), &format, &stream(&format, 30, together, 9 + i as u64));
    }
}
