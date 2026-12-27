//! ADTS: the header each frame carries in a bare `.aac` file or a broadcast.

use crate::Error;
use crate::bits::Bits;
use crate::config::RATES;

/// Bytes of a header without the checksum.
pub const HEADER: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    /// Bytes of the frame, this header included.
    pub frame: usize,
    /// Bytes until the first packet: the header, its checksum and, with more
    /// than one packet, where each starts.
    pub header: usize,
    /// How many packets (`raw_data_block`) the frame carries, 1 to 4.
    pub blocks: usize,
    /// There is a checksum: in the header, or after each packet if there are
    /// several (two bytes each).
    pub crc: bool,
    /// The `AudioSpecificConfig` this amounts to. With no channel
    /// configuration, the packets tell the channels.
    pub config: [u8; 2],
    pub rate: u32,
    /// The `channel_configuration`: 0 if the packets tell.
    pub channels: u8,
}

/// Reads the header at the start of `data`, of which there must be at least
/// [`HEADER`] bytes.
pub fn header(data: &[u8]) -> Result<Header, Error> {
    let bits = &mut Bits::new(data.get(..HEADER).ok_or(Error::Invalid("an ADTS header cut short"))?);
    if bits.get(12) != 0xFFF {
        return Err(Error::Invalid("not an ADTS header"));
    }
    bits.skip(1); // MPEG-4 or MPEG-2.
    if bits.get(2) != 0 {
        return Err(Error::Invalid("not an ADTS header"));
    }
    let crc = !bits.bit();
    let profile = bits.get(2);
    let index = bits.get(4);
    let rate = *RATES.get(index as usize).ok_or(Error::Invalid("a sampling rate that does not exist"))?;
    bits.skip(1);
    let channels = bits.get(3);
    bits.skip(4);
    let frame = bits.get(13) as usize;
    bits.skip(11);
    let blocks = bits.get(2) as usize + 1;
    let header = HEADER + if crc { 2 * blocks } else { 0 };
    if frame < header {
        return Err(Error::Invalid("an ADTS frame smaller than its header"));
    }
    let config = ((profile + 1) << 11 | index << 7 | channels << 3) as u16;
    Ok(Header { frame, header, blocks, crc, config: config.to_be_bytes(), rate, channels: channels as u8 })
}
