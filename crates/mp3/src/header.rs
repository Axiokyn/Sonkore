#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Mpeg1,
    /// Half the sampling rates of MPEG 1.
    Mpeg2,
    /// A quarter of them: not in the standard, but in use.
    Mpeg25,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Stereo,
    /// Two channels that share data: middle and side, or intensity.
    Joint,
    /// Two unrelated channels (two languages).
    Dual,
    Mono,
}

/// The first four bytes of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// 1, 2 or 3.
    pub layer: u8,
    pub version: Version,
    pub mode: Mode,
    /// What `Mode::Joint` joins; its meaning depends on the layer.
    pub(crate) joint: u8,
    pub channels: usize,
    /// Samples per second.
    pub rate: u32,
    /// Bits per second; None: free format, where it isn't said.
    pub bitrate: Option<u32>,
    /// Bytes of the frame with its header; None in free format, where every
    /// frame of the file is as long as the first, except for `padding`.
    pub len: Option<usize>,
    /// Bytes that this frame is longer than others of its bit rate; they are
    /// already in `len`.
    pub padding: usize,
    /// Samples per channel.
    pub frames: usize,
    /// Whether a checksum follows the header.
    pub crc: bool,
    /// Emphasis of the recording, that the player should undo: 0 none,
    /// 1 50/15 µs, 3 CCIT J.17. Encoders set it by mistake more than on purpose.
    pub emphasis: u8,
}

/// In thousands, by version (MPEG 1, the rest), layer and index.
#[rustfmt::skip]
const BITRATES: [[[u16; 15]; 3]; 2] = [
    [
        [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
        [0, 32, 48, 56,  64,  80,  96, 112, 128, 160, 192, 224, 256, 320, 384],
        [0, 32, 40, 48,  56,  64,  80,  96, 112, 128, 160, 192, 224, 256, 320],
    ],
    [
        [0, 32, 48, 56,  64,  80,  96, 112, 128, 144, 160, 176, 192, 224, 256],
        [0,  8, 16, 24,  32,  40,  48,  56,  64,  80,  96, 112, 128, 144, 160],
        [0,  8, 16, 24,  32,  40,  48,  56,  64,  80,  96, 112, 128, 144, 160],
    ],
];

impl Header {
    /// None if these are not the first bytes of a frame.
    pub fn parse(bytes: &[u8]) -> Option<Header> {
        let head = u32::from_be_bytes(*bytes.first_chunk::<4>()?);
        let field = |from: u32, bits: u32| (head >> from & ((1 << bits) - 1)) as usize;
        if field(21, 11) != 0x7FF {
            return None;
        }
        let version = match field(19, 2) {
            0 => Version::Mpeg25,
            2 => Version::Mpeg2,
            3 => Version::Mpeg1,
            _ => return None,
        };
        let layer = match field(17, 2) {
            0 => return None,
            code => 4 - code,
        };
        let rate = [44100, 48000, 32000].get(field(10, 2))?
            >> match version {
                Version::Mpeg1 => 0,
                Version::Mpeg2 => 1,
                Version::Mpeg25 => 2,
            };
        let later = version != Version::Mpeg1;
        let bitrate = match BITRATES[usize::from(later)][layer - 1].get(field(12, 4))? {
            0 => None,
            &thousands => Some(u32::from(thousands) * 1000),
        };
        let mode = [Mode::Stereo, Mode::Joint, Mode::Dual, Mode::Mono][field(6, 2)];
        // Layer I counts in groups of four bytes.
        let slot = if layer == 1 { 4 } else { 1 };
        let frames = match layer {
            1 => 384,
            3 if later => 576,
            _ => 1152,
        };
        let padding = field(9, 1) * slot;
        let len = bitrate.map(|bits| frames / 8 / slot * bits as usize / rate as usize * slot + padding);
        Some(Header {
            layer: layer as u8,
            version,
            mode,
            joint: field(4, 2) as u8,
            channels: if mode == Mode::Mono { 1 } else { 2 },
            rate,
            bitrate,
            len,
            padding,
            frames,
            crc: field(16, 1) == 0,
            emphasis: field(0, 2) as u8,
        })
    }

    /// Bytes of layer III's side information.
    pub(crate) fn side_len(&self) -> usize {
        match (self.version == Version::Mpeg1, self.channels) {
            (true, 1) => 17,
            (true, _) => 32,
            (false, 1) => 9,
            (false, _) => 17,
        }
    }
}
