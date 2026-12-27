//! The "OpusHead" packet (RFC 7845, section 5.1).

use crate::{Error, Result};

/// What the first packet of a stream says.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    pub channels: usize,
    /// Frames at 48 kHz to drop from the beginning. The decoder leaves them in.
    pub pre_skip: usize,
    /// Sampling rate of the original, only to be shown: 0 if it is not known.
    pub input_rate: u32,
    /// Gain that the decoder applies.
    pub gain_db: f64,
    pub(crate) mapping: Mapping,
}

/// Which of the streams in a packet each channel comes from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mapping {
    pub streams: usize,
    /// How many of them, the first ones, are stereo.
    pub pairs: usize,
    /// For each output channel, the decoded one: those of the pairs first.
    pub sources: Vec<Option<u8>>,
}

/// Output channels of the Vorbis order in the order of a WAV.
const WAV_ORDER: [&[usize]; 8] = [
    &[0],
    &[0, 1],
    &[0, 2, 1],
    &[0, 1, 2, 3],
    &[0, 2, 1, 3, 4],
    &[0, 2, 1, 5, 3, 4],
    &[0, 2, 1, 6, 5, 3, 4],
    &[0, 2, 1, 7, 5, 6, 3, 4],
];

const BROKEN: Error = Error::Invalid("a damaged Opus header");

impl Head {
    pub fn parse(packet: &[u8]) -> Result<Head> {
        if packet.len() < 19 || &packet[..8] != b"OpusHead" {
            return Err(BROKEN);
        }
        if packet[8] >= 16 {
            return Err(Error::Unsupported("a newer version of Opus"));
        }
        let channels = packet[9] as usize;
        let gain = i16::from_le_bytes([packet[16], packet[17]]);
        let family = packet[18];
        let allowed = match family {
            0 => 1..=2,
            1 => 1..=8,
            2 | 3 => return Err(Error::Unsupported("Opus with ambisonics")),
            _ => 1..=255,
        };
        if !allowed.contains(&channels) {
            return Err(BROKEN);
        }
        let mapping = if family == 0 {
            Mapping { streams: 1, pairs: channels - 1, sources: (0..channels as u8).map(Some).collect() }
        } else {
            let table = packet.get(19..21 + channels).ok_or(BROKEN)?;
            let (streams, pairs) = (table[0] as usize, table[1] as usize);
            let decoded = streams + pairs;
            let right = |&source: &u8| source == 255 || (source as usize) < decoded;
            if streams == 0 || pairs > streams || decoded > 255 || !table[2..].iter().all(right) {
                return Err(BROKEN);
            }
            let source = |i: usize| Some(table[2 + i]).filter(|&source| source != 255);
            let sources = match family {
                1 => WAV_ORDER[channels - 1].iter().map(|&i| source(i)).collect(),
                _ => (0..channels).map(source).collect(),
            };
            Mapping { streams, pairs, sources }
        };
        Ok(Head {
            channels,
            pre_skip: u16::from_le_bytes([packet[10], packet[11]]) as usize,
            input_rate: u32::from_le_bytes([packet[12], packet[13], packet[14], packet[15]]),
            gain_db: gain as f64 / 256.0,
            mapping,
        })
    }
}
