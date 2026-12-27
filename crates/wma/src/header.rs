//! The extra data of WMA Pro and WMA Lossless, which is the same.

use crate::Error;
use crate::asf::Format;
use crate::tiles::CHANNELS;

pub struct Header {
    pub rate: u32,
    pub channels: usize,
    pub bits: u32,
    /// Which speakers there are, as in WAV; zero when it is not said.
    pub mask: u32,
    pub flags: u16,
    /// Frames of sound of each frame.
    pub frame: usize,
}

impl Header {
    pub fn new(format: &Format) -> Result<Header, Error> {
        let Some(extra) = format.extra.first_chunk::<16>() else {
            return Err(Error::Invalid("WMA without its header"));
        };
        let bits = u32::from(u16::from_le_bytes([extra[0], extra[1]]));
        let mask = u32::from_le_bytes([extra[2], extra[3], extra[4], extra[5]]);
        let flags = u16::from_le_bytes([extra[14], extra[15]]);
        let channels = if mask == 0 { usize::from(format.channels) } else { mask.count_ones() as usize };
        if channels == 0 || channels != usize::from(format.channels) {
            return Err(Error::Invalid("WMA with speakers that are not its channels"));
        }
        if channels > CHANNELS {
            return Err(Error::Unsupported("WMA with more than eight channels"));
        }
        if !(1..=32).contains(&bits) || format.rate == 0 {
            return Err(Error::Invalid("WMA with an impossible rate or resolution"));
        }
        let length = match format.rate {
            ..=16000 => 9,
            ..=22050 => 10,
            ..=48000 => 11,
            ..=96000 => 12,
            _ => 13,
        };
        let length = match flags & 6 {
            0 => length,
            2 => length + 1,
            4 => length - 1,
            _ => length - 2,
        };
        Ok(Header { rate: format.rate, channels, bits, mask, flags, frame: 1 << length })
    }

    /// Which channel of the stream goes in each place of the frames that come
    /// out. They come in the order of the speakers in WAV, which is the one
    /// wanted but for the 6.1 with its surround pair at the back.
    pub fn order(&self) -> [usize; CHANNELS] {
        let mut order = std::array::from_fn(|i| i);
        if self.mask == 0x13F {
            order[4..7].copy_from_slice(&[6, 4, 5]);
        }
        order
    }
}

/// Reads what goes before the tiles' own data in a frame: how many frames of
/// sound to leave out at the start and at the end of what it gives.
pub fn trims(bits: &mut crate::bits::Bits, frame: usize) -> [usize; 2] {
    let one = bits.bit();
    [(); 2].map(|()| if one && bits.bit() { bits.get(frame.ilog2() + 1) as usize } else { 0 })
}
