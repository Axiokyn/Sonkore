//! What each frame says of itself, and the ways its bytes are packed.

use crate::bits::Bits;
use crate::exss::Substream;

/// First words of a core frame, in the four ways it is stored.
const CORE: u32 = 0x7ffe8001;
const CORE_LITTLE: u32 = 0xfe7f0180;
const CORE_14: u32 = 0x1fffe800;
const CORE_14_LITTLE: u32 = 0xff1f00e8;
/// First word of the extension substream.
pub const EXTENSION: u32 = 0x64582025;
/// First word of a core frame that comes inside the extension substream.
const CORE_INSIDE: u32 = 0x02b09261;

/// Rates by their code in the core; 0 where there is none.
#[rustfmt::skip]
const RATES: [u32; 16] = [
    0, 8000, 16000, 32000, 0, 0, 11025, 22050, 44100, 0, 0, 12000, 24000, 48000, 96000, 192000,
];
/// Rates by their code in the extension substream.
#[rustfmt::skip]
pub const EXTENSION_RATES: [u32; 16] = [
    8000, 16000, 32000, 64000, 128000, 22050, 44100, 88200,
    176400, 352800, 12000, 24000, 48000, 96000, 192000, 384000,
];
/// Channels of each arrangement, bass apart.
pub const CHANNELS: [usize; 10] = [1, 2, 2, 2, 2, 3, 3, 4, 4, 5];

/// How a frame is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Packing {
    /// Words of 16 bits, high byte first.
    Big,
    /// Words of 16 bits, low byte first.
    Little,
    /// 14 bits in each word of 16, for compact discs.
    Big14,
    Little14,
}

impl Packing {
    fn of(data: &[u8]) -> Option<Packing> {
        match u32::from_be_bytes(*data.first_chunk()?) {
            CORE | EXTENSION => Some(Packing::Big),
            CORE_LITTLE => Some(Packing::Little),
            // The next word tells it from sound: the frame is a whole one.
            CORE_14 if data.get(4..6)? == [0x07, data[5]] && data[5] >> 4 == 0xf => Some(Packing::Big14),
            CORE_14_LITTLE if data.get(4..6)? == [data[4], 0x07] && data[4] >> 4 == 0xf => Some(Packing::Little14),
            _ => None,
        }
    }

    /// Adds `data` to `out` as if it had come with 16 bits, high byte first.
    pub fn undo(self, data: &[u8], out: &mut impl Extend<u8>) {
        let words = data.chunks(2).map(|w| {
            let w = [w[0], w.get(1).copied().unwrap_or(0)];
            match self {
                Packing::Big | Packing::Big14 => u16::from_be_bytes(w),
                Packing::Little | Packing::Little14 => u16::from_le_bytes(w),
            }
        });
        match self {
            Packing::Big => out.extend(data.iter().copied()),
            Packing::Little => out.extend(words.flat_map(u16::to_be_bytes)),
            Packing::Big14 | Packing::Little14 => {
                let (mut held, mut count) = (0u32, 0);
                for word in words {
                    held = held << 14 | u32::from(word & 0x3fff);
                    count += 14;
                    while count >= 8 {
                        count -= 8;
                        out.extend([(held >> count) as u8]);
                    }
                }
            }
        }
    }
}

/// The first bytes of a frame, unpacked.
#[derive(Default)]
struct Start {
    data: [u8; 24],
    len: usize,
}

impl Extend<u8> for Start {
    fn extend<I: IntoIterator<Item = u8>>(&mut self, bytes: I) {
        for (to, byte) in self.data[self.len..].iter_mut().zip(bytes) {
            *to = byte;
            self.len += 1;
        }
    }
}

/// Header of a core frame.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct CoreHeader {
    pub checksums: bool,
    /// Samples of each subband.
    pub blocks: usize,
    /// Bytes, unpacked.
    pub size: usize,
    /// Arrangement of the channels.
    pub mode: usize,
    pub rate: u32,
    /// The bit rate is an open one: it is quantised more finely.
    pub open: bool,
    pub dynamic_range: bool,
    pub time_code: bool,
    pub auxiliary: bool,
    /// Kind of extension after the core, if there is one.
    pub extension: Option<u32>,
    /// A sync word ends each group of samples, not just the last one.
    pub synced: bool,
    /// The bass channel: absent, 128 times fewer samples, or 64.
    pub bass: usize,
    /// Prediction goes on from the frame before.
    pub history: bool,
    pub perfect: bool,
    /// The surround channels carry the centre one of an extension.
    pub mixed: bool,
    pub front_difference: bool,
    pub surround_difference: bool,
}

impl CoreHeader {
    pub fn read(bits: &mut Bits) -> Option<CoreHeader> {
        if !matches!(bits.get(32), CORE | CORE_INSIDE) {
            return None;
        }
        let mut h = CoreHeader::default();
        bits.skip(1);
        let samples_per_block = bits.get(5) + 1;
        h.checksums = bits.bit();
        h.blocks = bits.get(7) as usize + 1;
        h.size = bits.get(14) as usize + 1;
        h.mode = bits.get(6) as usize;
        h.rate = RATES[bits.get(4) as usize];
        h.open = bits.get(5) == 31;
        let reserved = bits.bit();
        h.dynamic_range = bits.bit();
        h.time_code = bits.bit();
        h.auxiliary = bits.bit();
        bits.skip(1);
        let kind = bits.get(3);
        h.extension = bits.bit().then_some(kind);
        h.synced = bits.bit();
        h.bass = bits.get(2) as usize;
        h.history = bits.bit();
        if h.checksums {
            // The checksum of the header is of no use: decoders are not to
            // test it, and there are encoders that write anything.
            bits.skip(16);
        }
        h.perfect = bits.bit();
        bits.skip(4 + 2);
        let resolution = bits.get(3);
        h.mixed = resolution & 1 != 0;
        h.front_difference = bits.bit();
        h.surround_difference = bits.bit();
        bits.skip(4);
        let sound = samples_per_block == 32
            && h.blocks >= 8
            && h.blocks % 8 == 0
            && h.size >= 96
            && h.mode < CHANNELS.len()
            && h.rate != 0
            && !reserved
            && h.bass != 3
            && !matches!(resolution, 4 | 7)
            && !bits.over();
        sound.then_some(h)
    }
}

/// Header of a frame, as it is in the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    /// Bytes of the frame in the file.
    pub len: usize,
    /// Frames of sound in it; 0 if this one does not say (the ones that
    /// [`Decoder::new`](crate::Decoder::new) is given tell).
    pub frames: usize,
    /// Rate of those frames; 0 if this one does not say. Extensions may
    /// double or quadruple the core's.
    pub rate: u32,
    /// An extension substream, which belongs with the core frame before it if
    /// there is one, and not a core frame.
    pub extension: bool,
    /// How the frame is written; extensions are always `Big`.
    pub packing: Packing,
}

impl Header {
    /// Bytes [`parse`](Header::parse) needs to tell all there is to tell.
    pub const BYTES: usize = 4096 + 32;

    /// The header of the frame that starts here. 24 bytes are enough for a
    /// core frame. The length of an extension substream is in its first 10,
    /// but its duration may need up to [`BYTES`](Header::BYTES).
    pub fn parse(head: &[u8]) -> Option<Header> {
        let mut found = Header::parse_short(head)?;
        if found.extension {
            (found.frames, found.rate) = Substream::default().duration(head).unwrap_or((0, 0));
        }
        Some(found)
    }

    /// The same without the duration of an extension, which takes the longest
    /// to find.
    pub(crate) fn parse_short(head: &[u8]) -> Option<Header> {
        let packing = Packing::of(head)?;
        if head.starts_with(&EXTENSION.to_be_bytes()) {
            let (_, len) = Substream::lengths(&mut Bits::new(head))?;
            return Some(Header { len, frames: 0, rate: 0, extension: true, packing });
        }
        let mut plain = Start::default();
        packing.undo(&head[..head.len().min(24)], &mut plain);
        let h = CoreHeader::read(&mut Bits::new(&plain.data[..plain.len]))?;
        let len = match packing {
            Packing::Big | Packing::Little => h.size,
            // Whole words of 14 bits.
            Packing::Big14 | Packing::Little14 => (h.size * 8).div_ceil(14) * 2,
        };
        Some(Header { len, frames: h.blocks * 32, rate: h.rate, extension: false, packing })
    }
}
