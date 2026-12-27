//! What the header of a WMA 1 or 2 stream decides: the lengths of the blocks,
//! their bands and which tables they use. Everything follows from the rate,
//! the bit rate and a few flags. The comparisons are made in single
//! precision, like those of the encoders: a value on the edge has to fall on
//! the same side.

use sonkore_fft::Imdct;

use super::tables::{BANDS_22050, BANDS_32000, BANDS_44100, COEFFICIENTS, EXPONENT_CODES, NOISE_CODES};
use crate::Error;
use crate::asf::Format;
use crate::huffman::Book;

/// Where the bands of the ear end, in Hz.
const CRITICAL: [usize; 25] = [
    100, 200, 300, 400, 510, 630, 770, 920, 1080, 1270, 1480, 1720, 2000, 2320, 2700, 3150, 3700, 4400, 5300, 6400,
    7700, 9500, 12000, 15500, 24500,
];

/// The shortest block, as a power of two.
const SHORTEST: usize = 7;

/// What there is for each length of block.
pub struct Size {
    pub length: usize,
    /// How wide the bands with an exponent are.
    pub bands: Vec<usize>,
    /// Where the bands that can be all noise start, and how wide they are.
    pub high_start: usize,
    pub high: Vec<usize>,
    /// The coefficients from here on are not sent.
    pub end: usize,
    /// The rising half of the sine window.
    pub window: Vec<f64>,
    pub imdct: Imdct,
    /// From a level to the coefficient that [`Imdct`] takes, which counts the
    /// phase the other way round.
    pub scale: f64,
}

pub struct Layout {
    pub version: u8,
    pub channels: usize,
    pub frame: usize,
    /// The exponents are coded by bands, and not as line spectral pairs.
    pub by_bands: bool,
    pub reservoir: bool,
    /// How many bits say the length of a block. None when it is always that
    /// of the frame.
    pub size_bits: Option<u32>,
    pub sizes: Vec<Size>,
    /// How many bits say where the first whole frame of a packet is.
    pub offset_bits: u32,
    /// How loud the noise is that fills what is not sent, if any.
    pub noise: Option<f64>,
    /// The first coefficients are not sent.
    pub start: usize,
    pub coefficients: [Book; 2],
    pub exponents: Book,
    pub noises: Book,
    /// 10^(i/16), from i = -60 on.
    pub powers: Vec<f64>,
    /// 2·cos(πi/frame), for the line spectral pairs.
    pub cosines: Vec<f64>,
}

impl Layout {
    pub fn new(format: &Format) -> Result<Layout, Error> {
        let version = if format.tag == 0x160 { 1 } else { 2 };
        let rate = format.rate as usize;
        let channels = usize::from(format.channels);
        if !(1..=2).contains(&channels) {
            return Err(Error::Unsupported("WMA with more than two channels"));
        }
        if !(1..=50_000).contains(&rate) {
            return Err(Error::Unsupported("WMA at more than 50 kHz"));
        }
        if format.bytes_per_second == 0 || format.block_align == 0 {
            return Err(Error::Invalid("WMA without a bit rate"));
        }
        let flags = |at: usize| format.extra.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let flags = if version == 1 { flags(2) } else { flags(4) };
        // An old encoder says that it varies the length and does not.
        let varies = flags & 4 != 0 && !(version == 2 && format.extra.len() >= 8 && flags == 0xd);

        let bit_rate = f64::from(format.bytes_per_second) * 8.0;
        let frame_bits = match rate {
            ..=16000 => 9,
            ..=22050 => 10,
            ..=32000 if version == 1 => 10,
            _ => 11,
        };
        let frame = 1usize << frame_bits;
        let mut shorter = 0;
        if varies {
            shorter = usize::from(flags >> 3 & 3) + 1;
            if bit_rate as u64 / channels as u64 >= 32000 {
                shorter += 2;
            }
            shorter = shorter.min(frame_bits - SHORTEST);
        }

        let per_sample = bit_rate as f32 / (channels * rate) as f32;
        let bytes = (f64::from(per_sample * frame as f32) / 8.0 + 0.5) as u32;
        let offset_bits = bytes.max(1).ilog2() + 2 + 3;
        if offset_bits > 25 {
            return Err(Error::Invalid("WMA with an impossible bit rate"));
        }
        let mut spread = per_sample;
        if channels == 2 {
            spread = (f64::from(per_sample) * 1.6) as f32;
        }
        let high = noise_from(version, rate, f64::from(per_sample), f64::from(spread));
        // Without noise the bands above it are not used.
        let high_from = (f64::from(rate as f32 * 0.5) * high.unwrap_or(1.0)) as f32;
        let sizes = (0..=shorter).map(|k| Size::new(version, rate, frame_bits, k, high_from)).collect::<Vec<_>>();
        if sizes.iter().any(|size| size.bands.iter().sum::<usize>() != size.length) {
            return Err(Error::Unsupported("WMA at an unusual rate"));
        }

        let spread = f64::from(spread);
        let table = match rate {
            32000.. if spread < 0.72 => 0,
            32000.. if spread < 1.16 => 2,
            _ => 4,
        };
        let by_bands = flags & 1 != 0;
        Ok(Layout {
            version,
            channels,
            frame,
            by_bands,
            reservoir: flags & 2 != 0,
            size_bits: varies.then(|| if shorter > 0 { shorter.ilog2() + 1 } else { 1 }),
            sizes,
            offset_bits,
            noise: high.map(|_| if by_bands { 0.02 } else { 0.04 }),
            start: if version == 1 { 3 } else { 0 },
            coefficients: [COEFFICIENTS[table].book(), COEFFICIENTS[table + 1].book()],
            exponents: Book::new(&EXPONENT_CODES, 9, u32::from),
            noises: Book::new(&NOISE_CODES, 9, u32::from),
            powers: (0..156).map(|i| 10f64.powf(f64::from(i - 60) / 16.0)).collect(),
            cosines: (0..frame).map(|i| 2.0 * (std::f64::consts::PI * i as f64 / frame as f64).cos()).collect(),
        })
    }
}

/// From which part of the band on there can be noise in the place of the
/// coefficients. None when the bit rate is enough to do without.
fn noise_from(version: u8, rate: usize, per_sample: f64, spread: f64) -> Option<f64> {
    let rate = match rate {
        _ if version == 1 => rate,
        44100.. => 44100,
        22050.. => 22050,
        16000.. => 16000,
        11025.. => 11025,
        8000.. => 8000,
        _ => rate,
    };
    match rate {
        44100 => (spread < 0.61).then_some(0.4),
        22050 if spread >= 1.16 => None,
        22050 => Some(if spread >= 0.72 { 0.7 } else { 0.6 }),
        16000 => Some(if per_sample > 0.5 { 0.5 } else { 0.3 }),
        11025 => Some(0.7),
        8000 if per_sample <= 0.625 => Some(0.5),
        8000 => (per_sample <= 0.75).then_some(0.65),
        _ if per_sample >= 0.8 => Some(0.75),
        _ => Some(if per_sample >= 0.6 { 0.6 } else { 0.5 }),
    }
}

impl Size {
    fn new(version: u8, rate: usize, frame_bits: usize, k: usize, high_from: f32) -> Size {
        let length = 1usize << (frame_bits - k);
        let table = match rate {
            _ if version == 1 => None,
            44100.. => BANDS_44100.get(frame_bits - k - SHORTEST),
            32000.. => BANDS_32000.get(frame_bits - k - SHORTEST),
            22050.. => BANDS_22050.get(frame_bits - k - SHORTEST),
            _ => None,
        };
        let bands = match table {
            Some(bands) => bands.iter().map(|&width| usize::from(width)).collect(),
            None => {
                let mut bands = Vec::new();
                let mut last = 0;
                for frequency in CRITICAL {
                    let place = 2 * length * frequency;
                    let place = if version == 1 {
                        (place + rate / 2) / rate
                    } else {
                        // Their ends are multiples of four.
                        (place + 2 * rate) / (4 * rate) * 4
                    };
                    let place = place.min(length);
                    if place > last || version == 1 {
                        bands.push(place - last);
                    }
                    last = place;
                    if place == length {
                        break;
                    }
                }
                bands
            }
        };
        let frame = 1usize << frame_bits;
        let end = (frame - frame * 9 / 100) >> k;
        let high_start = (f64::from((2 * length) as f32 * high_from / rate as f32) + 0.5) as usize;
        let mut last = 0;
        let ends = bands.iter().map(|width| {
            last += width;
            last
        });
        let edges: Vec<usize> = std::iter::once(0).chain(ends).collect();
        let high = edges
            .windows(2)
            .map(|band| (band[0].max(high_start), band[1].min(end)))
            .filter(|(from, to)| to > from)
            .map(|(from, to)| to - from)
            .collect();
        let half = length as f64 / 2.0;
        Size {
            length,
            bands,
            high_start,
            high,
            end,
            window: (0..length)
                .map(|i| ((i as f64 + 0.5) * std::f64::consts::FRAC_PI_2 / length as f64).sin())
                .collect(),
            imdct: Imdct::new(length),
            scale: if version == 1 { half.sqrt() / half } else { 1.0 / half } / -32768.0,
        }
    }
}
