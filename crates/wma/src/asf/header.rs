//! The header objects of ASF, up to the first data packet.

use std::io::{Read, Seek, SeekFrom};

use super::{Format, Spread};
use crate::Error;

type Guid = [u8; 16];

/// A GUID as it is written: its first three numbers with the lowest byte
/// first.
const fn guid(a: u32, b: u16, c: u16, rest: u64) -> Guid {
    let (a, b, c, rest) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes(), rest.to_be_bytes());
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], rest[0], rest[1], rest[2], rest[3], rest[4], rest[5], rest[6],
        rest[7],
    ]
}

const HEADER: Guid = guid(0x75B2_2630, 0x668E, 0x11CF, 0xA6D9_00AA_0062_CE6C);
const DATA: Guid = guid(0x75B2_2636, 0x668E, 0x11CF, 0xA6D9_00AA_0062_CE6C);
const FILE: Guid = guid(0x8CAB_DCA1, 0xA947, 0x11CF, 0x8EE4_00C0_0C20_5365);
const STREAM: Guid = guid(0xB7DC_0791, 0xA9B7, 0x11CF, 0x8EE6_00C0_0C20_5365);
const EXTENSION: Guid = guid(0x5FBF_03B5, 0xA92E, 0x11CF, 0x8EE3_00C0_0C20_5365);
const EXTENDED_STREAM: Guid = guid(0x14E6_A5CB, 0xC672, 0x4332, 0x8399_A969_5206_5B5A);
const AUDIO: Guid = guid(0xF869_9E40, 0x5B4D, 0x11CF, 0xA8FD_0080_5F5C_442B);
const SPREAD: Guid = guid(0xBFC3_CD50, 0x618F, 0x11CF, 0x8BB2_00AA_00B4_E220);
const ENCRYPTION: [Guid; 3] = [
    guid(0x2211_B3FB, 0xBD23, 0x11D2, 0xB4B7_00A0_C955_FC6E),
    guid(0x298A_E614, 0x2622, 0x4C17, 0xB935_DAE0_7EE9_289C),
    guid(0x4305_8533, 0x6981, 0x49E6, 0x9B74_AD12_CB86_D58C),
];
/// The objects that follow the data: the four kinds of index.
const AFTER: [Guid; 4] = [
    guid(0x3300_0890, 0xE5B1, 0x11CF, 0x89F4_00A0_C903_49CB),
    guid(0xD6E2_29D3, 0x35DA, 0x11D1, 0x9034_00A0_C903_49BE),
    guid(0xFEB1_03F8, 0x12AD, 0x4C64, 0x840F_2A1D_2F7A_D48C),
    guid(0x3CB7_3FD0, 0x0C4A, 0x4803, 0x953D_EDF7_B622_8F0C),
];

/// The GUID and the size that every object starts with.
const START: u64 = 24;
/// Those of the data object, and the fields before its packets.
const DATA_START: u64 = 50;
/// The most an object read into memory may take. The ones that can be longer
/// (tags with pictures) are not read.
const LARGEST_OBJECT: u64 = 1 << 20;
const LARGEST_PACKET: u32 = 1 << 24;

/// Whether these bytes are the end of the data and the start of an index.
pub fn after_data(bytes: &[u8]) -> bool {
    bytes.first_chunk::<16>().is_some_and(|start| AFTER.contains(start))
}

pub struct Header {
    pub format: Format,
    pub stream: u8,
    pub spread: Option<Spread>,
    /// In ms: how much later than the sound the times of the packets are.
    pub preroll: u64,
    pub duration: Option<u64>,
    pub count: Option<u64>,
    /// Where the data packets start, and end if it is known.
    pub first: u64,
    pub end: Option<u64>,
    /// How long each packet is, at the most and at the least.
    pub size: usize,
    least: usize,
    /// The packets start with the usual mark, so that a lost one is found.
    pub marked: bool,
}

/// The numbers of an object, one after another. None past its end.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self, n: usize) -> Option<u64> {
        Some(self.bytes(n)?.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    fn guid(&mut self) -> Option<Guid> {
        self.bytes(16)?.try_into().ok()
    }
}

struct File {
    live: bool,
    count: u64,
    /// In units of 100 ns, with the preroll.
    play: u64,
    preroll: u64,
    least: u32,
    most: u32,
}

impl File {
    fn read(object: &[u8]) -> Option<File> {
        let mut fields = Fields(object);
        fields.bytes(16 + 8 + 8)?;
        let count = fields.number(8)?;
        let play = fields.number(8)?;
        fields.number(8)?;
        let preroll = fields.number(8)?;
        let live = fields.number(4)? & 1 != 0;
        Some(File { live, count, play, preroll, least: fields.number(4)? as u32, most: fields.number(4)? as u32 })
    }
}

struct Stream {
    number: u8,
    format: Format,
    spread: Option<Spread>,
}

impl Stream {
    /// None if it is not of sound.
    fn read(object: &[u8]) -> Option<Stream> {
        let mut fields = Fields(object);
        let kind = fields.guid()?;
        let correction = fields.guid()?;
        fields.number(8)?;
        let size = fields.number(4)? as usize;
        let correction_size = fields.number(4)? as usize;
        let number = (fields.number(2)? & 127) as u8;
        fields.number(4)?;
        if kind != AUDIO {
            return None;
        }
        let mut format = Fields(fields.bytes(size)?);
        let mut read = Format {
            tag: format.number(2)? as u16,
            channels: format.number(2)? as u16,
            rate: format.number(4)? as u32,
            bytes_per_second: format.number(4)? as u32,
            block_align: format.number(2)? as u16,
            bits: format.number(2)? as u16,
            extra: Vec::new(),
        };
        // The bytes there are, when it says more.
        let extra = format.number(2).unwrap_or(0) as usize;
        read.extra = format.0[..extra.min(format.0.len())].to_vec();

        let mut spread = None;
        if correction == SPREAD {
            let mut fields = Fields(fields.bytes(correction_size).unwrap_or_default());
            if let (Some(span), Some(block), Some(chunk)) = (fields.number(1), fields.number(2), fields.number(2)) {
                let (span, block, chunk) = (span as usize, block as usize, chunk as usize);
                if span > 1 && chunk > 0 && block > chunk && block % chunk == 0 {
                    spread = Some(Spread { span, block, chunk });
                }
            }
        }
        Some(Stream { number, format: read, spread })
    }

    /// The one that comes within the extended properties of a stream, if it
    /// does.
    fn extended(object: &[u8]) -> Option<Stream> {
        let mut fields = Fields(object);
        fields.bytes(8 * 2 + 4 * 8 + 2 * 2 + 8)?;
        let names = fields.number(2)?;
        let extensions = fields.number(2)?;
        for _ in 0..names {
            fields.number(2)?;
            let length = fields.number(2)?;
            fields.bytes(length as usize)?;
        }
        for _ in 0..extensions {
            fields.bytes(16 + 2)?;
            let length = fields.number(4)?;
            fields.bytes(length as usize)?;
        }
        let kind = fields.guid()?;
        fields.number(8)?;
        if kind == STREAM { Stream::read(fields.0) } else { None }
    }
}

impl Header {
    /// Reads from the start of the file, and leaves it at the first packet.
    pub fn read<R: Read + Seek>(source: &mut R) -> Result<Header, Error> {
        let mut start = [0; 30];
        source.seek(SeekFrom::Start(0))?;
        source.read_exact(&mut start).map_err(|e| short(e, "not an ASF file"))?;
        if start[..16] != HEADER {
            return Err(Error::Invalid("not an ASF file"));
        }
        let mut at = start.len() as u64;
        let mut file = None;
        let mut stream: Option<Stream> = None;
        let mut locked = false;
        let size = loop {
            let mut start = [0; START as usize];
            source.seek(SeekFrom::Start(at))?;
            source.read_exact(&mut start).map_err(|e| short(e, "ASF without data"))?;
            let mut fields = Fields(&start);
            let kind = fields.guid().unwrap_or_default();
            let size = fields.number(8).unwrap_or_default();
            if kind == DATA {
                break size;
            }
            if size < START {
                return Err(Error::Invalid("damaged ASF header"));
            }
            // What it holds comes as the objects that follow.
            if kind == EXTENSION {
                at += START + 16 + 2 + 4;
                continue;
            }
            locked |= ENCRYPTION.contains(&kind);
            if [FILE, STREAM, EXTENDED_STREAM].contains(&kind) && size <= LARGEST_OBJECT {
                let mut object = Vec::new();
                source.take(size - START).read_to_end(&mut object)?;
                match kind {
                    FILE => file = File::read(&object),
                    STREAM => stream = stream.or_else(|| Stream::read(&object)),
                    _ => stream = stream.or_else(|| Stream::extended(&object)),
                }
            }
            at = at.checked_add(size).ok_or(Error::Invalid("damaged ASF header"))?;
        };
        if locked {
            return Err(Error::Unsupported("the file is protected (DRM)"));
        }
        let file = file.ok_or(Error::Invalid("ASF without file properties"))?;
        let Stream { number, format, spread } = stream.ok_or(Error::Unsupported("ASF without sound"))?;
        if !(1..=LARGEST_PACKET).contains(&file.most) {
            return Err(Error::Invalid("ASF with a wrong packet size"));
        }
        let first = at + DATA_START;
        let mut mark = Vec::new();
        source.seek(SeekFrom::Start(first))?;
        source.take(3).read_to_end(&mut mark)?;
        source.seek(SeekFrom::Start(first))?;
        // A recording that was never finished says zero.
        let known = !file.live && size > DATA_START;
        let play = file.play / 10_000;
        Ok(Header {
            format,
            stream: number,
            spread,
            preroll: file.preroll,
            duration: play.checked_sub(file.preroll).filter(|&ms| !file.live && ms > 0),
            count: Some(file.count).filter(|&count| !file.live && count > 0),
            first,
            end: known.then(|| at.saturating_add(size)),
            size: file.most as usize,
            least: file.least as usize,
            marked: super::packet::marked(&mark),
        })
    }

    /// Whether each packet has a length of its own.
    pub fn varies(&self) -> bool {
        self.least != self.size
    }
}

/// An end that comes too soon, for its reason.
fn short(error: std::io::Error, why: &'static str) -> Error {
    match error.kind() {
        std::io::ErrorKind::UnexpectedEof => Error::Invalid(why),
        _ => Error::Io(error),
    }
}
