//! The elements a packet is made of (`raw_data_block`).

use crate::Error;
use crate::bits::Bits;
use crate::config::{self, Kind, Layout};

/// What comes next in a packet.
pub enum Item<'a> {
    /// A channel element, to be read where the bits are.
    Element(Kind, u8),
    /// The list of the elements there are.
    Program(Layout),
    /// SBR for the element just before it.
    Sbr(Bits<'a>, usize),
}

/// Goes through a packet and gives how many bytes it took. Whoever takes a
/// channel element has to read it whole.
pub fn walk<'a>(
    packet: &'a [u8],
    mut take: impl FnMut(Item<'a>, &mut Bits<'a>) -> Result<(), Error>,
) -> Result<usize, Error> {
    if packet.is_empty() {
        return Err(Error::Invalid("an empty packet"));
    }
    let bits = &mut Bits::new(packet);
    let mut element = false;
    loop {
        let kind = match bits.get(3) {
            0 => Kind::Single,
            1 => Kind::Pair,
            2 => Kind::Coupling,
            3 => Kind::Lfe,
            4 => {
                skip_data(bits);
                continue;
            }
            5 => {
                let layout = config::program(bits, 0)?.0;
                take(Item::Program(layout), bits)?;
                continue;
            }
            6 => {
                fill(bits, element, &mut take)?;
                continue;
            }
            _ if bits.over() => return Err(Error::Invalid("a packet cut short")),
            _ => {
                bits.align();
                return Ok(bits.pos() / 8);
            }
        };
        let tag = bits.get(4) as u8;
        take(Item::Element(kind, tag), bits)?;
        element = true;
        if bits.over() {
            return Err(Error::Invalid("a packet cut short"));
        }
    }
}

/// `data_stream_element`: something that is not sound.
fn skip_data(bits: &mut Bits) {
    bits.skip(4);
    let aligned = bits.bit();
    let mut count = bits.get(8) as usize;
    if count == 255 {
        count += bits.get(8) as usize;
    }
    if aligned {
        bits.align();
    }
    bits.seek(bits.pos() + 8 * count);
}

/// `fill_element`: padding, and what was added to AAC later.
fn fill<'a>(
    bits: &mut Bits<'a>,
    element: bool,
    take: &mut impl FnMut(Item<'a>, &mut Bits<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut count = bits.get(4) as usize;
    if count == 15 {
        count = 14 + bits.get(8) as usize;
    }
    let end = bits.pos() + 8 * count;
    if end > bits.len() {
        return Err(Error::Invalid("a packet cut short"));
    }
    if count > 0 && element {
        let mut data = bits.clone();
        let mut kind = data.get(4);
        if kind == 11 {
            skip_loudness(&mut data);
            kind = data.get(4);
        }
        if (kind == 13 || kind == 14) && data.pos() < end {
            if kind == 14 {
                data.skip(10); // A checksum: damage shows by itself.
            }
            take(Item::Sbr(data, end), bits)?;
        }
    }
    bits.seek(end);
    Ok(())
}

/// `dynamic_range_info`, after its kind: how to play it less loud, that
/// nobody asked for.
fn skip_loudness(data: &mut Bits) {
    if data.bit() {
        data.skip(8);
    }
    if data.bit() {
        while data.get(8) & 1 != 0 && !data.over() {}
    }
    let mut bands = 1;
    if data.bit() {
        bands += data.get(4);
        data.skip(4);
        (0..bands).for_each(|_| data.skip(8));
    }
    if data.bit() {
        data.skip(8);
    }
    (0..bands).for_each(|_| data.skip(8));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbr_after_the_loudness() {
        // Kind 11, a tag, two groups of channels left out, two bands and a
        // level: ten bytes. Then SBR, of kind 13.
        let bits = "1011 1 00000000 1 0000001 1 0000000 0 1 0001 0000 11111111 11111111 1 0000000 0 \
                    00000000 00000000 1101 1010 0101 0000";
        let bits: Vec<u8> = bits.bytes().filter(|b| b"01".contains(b)).map(|b| b - b'0').collect();
        let count = bits.len() / 8;
        let mut all: Vec<u8> = (0..4).rev().map(|i| (count >> i) as u8 & 1).collect();
        all.extend(&bits);
        all.resize(all.len().next_multiple_of(8), 0);
        let data: Vec<u8> = all.chunks(8).map(|c| c.iter().fold(0, |v, b| v << 1 | b)).collect();
        let mut found = None;
        let mut take = |item: Item, _: &mut Bits| {
            if let Item::Sbr(mut data, _) = item {
                found = Some(data.get(8));
            }
            Ok(())
        };
        fill(&mut Bits::new(&data), true, &mut take).unwrap();
        assert_eq!(found, Some(0b1010_0101));
    }
}
