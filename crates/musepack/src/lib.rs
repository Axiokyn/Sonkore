//! Musepack, stream versions 7 and 8, in double precision.
//!
//! The sound is that of 32 bands, each with its precision and three scales
//! for the 1152 samples of a frame, joined by the filter bank of MPEG audio.
//! [`Decoder`] takes frames of SV7, one by one, or packets of SV8, which hold
//! several; finding them in the file is the caller's work.

mod bits;
mod book;
#[cfg(test)]
mod encode;
mod sv7;
mod sv8;
mod tables;

pub use sv7::{Frame, Scales};

use std::sync::LazyLock;

use sonkore_mp3::{COSINES, Synthesis};

/// Samples of a frame, for each channel.
pub const FRAME: usize = 1152;
/// Frames of sound of the filter bank's delay: what comes out before the
/// first one that was put in.
pub const DELAY: usize = 481;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// What a file's header says of all its frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub version: Version,
    pub rate: u32,
    /// How many bands may have sound (in SV8, one more).
    pub bands: usize,
    /// Some bands may be the sum and the difference of the channels.
    pub mid_side: bool,
    pub channels: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Seven,
    /// With this many frames in each packet.
    Eight(usize),
}

const RATES: [u32; 4] = [44_100, 48_000, 37_800, 32_000];

impl Config {
    /// SV7, from the 32 bits of the header that come after the number of
    /// frames, the first one highest.
    pub fn seven(word: u32) -> Result<Config> {
        let bands = (word >> 24 & 63) as usize + 1;
        if bands > 32 {
            return Err(Error("more bands than there are"));
        }
        let rate = RATES[(word >> 16 & 3) as usize];
        Ok(Config { version: Version::Seven, rate, bands, mid_side: word >> 30 & 1 != 0, channels: 2 })
    }

    /// SV8, from the last two bytes of what its header packet has to have.
    pub fn eight(bytes: [u8; 2]) -> Result<Config> {
        let [a, b] = bytes.map(usize::from);
        let Some(&rate) = RATES.get(a >> 5) else { return Err(Error("not a sampling rate")) };
        let (bands, channels) = ((a & 31) + 1, (b >> 4) + 1);
        if channels > 2 {
            return Err(Error("more than two channels"));
        }
        let version = Version::Eight(1 << (2 * (b & 7)));
        Ok(Config { version, rate, bands, mid_side: b >> 3 & 1 != 0, channels })
    }

    /// Samples of a packet, for each channel.
    pub fn unit(&self) -> usize {
        match self.version {
            Version::Seven => FRAME,
            Version::Eight(frames) => frames * FRAME,
        }
    }
}

/// The samples of a band before their scale: whole steps of its precision.
type Steps = [[f64; 36]; 2];

#[derive(Clone, Copy, Default)]
struct Band {
    /// 0 is silence, -1 is noise and the others have 3, 5, 7, 9, 15, 31…
    /// levels.
    precision: [i32; 2],
    /// Which scales are not said, because they are like the one before.
    sharing: [u8; 2],
    /// A third of the frame each.
    scales: [[i32; 3]; 2],
    mid_side: bool,
}

/// A step of each precision from -1 on, as part of full scale.
static STEPS: LazyLock<[f64; 19]> = LazyLock::new(|| {
    std::array::from_fn(|i| match i {
        // (Made of four random bytes: as loud as half a step.)
        0 => 3f64.sqrt() / 510.0,
        1 => 0.0,
        2..=5 => 2.0 / (2 * i - 1) as f64,
        _ => 2.0 / ((1 << (i - 2)) - 1) as f64,
    })
});

/// Each scale is this much softer than the one before: 1.59 dB. Number 1 is
/// full scale.
const SCALE: f64 = 1.200_508_057_748_407_504_76;

static SCALES: LazyLock<[f64; 256]> = LazyLock::new(|| std::array::from_fn(|i| SCALE.powi(129 - i as i32)));

fn scale(number: i32) -> f64 {
    // (Those out of the table are only in damaged frames.)
    if number > 127 { 0.0 } else { SCALES[(number + 128).max(0) as usize] }
}

/// The loudest sample that is taken for sound: 24 dB over full scale. Only
/// damaged frames have more.
const LOUDEST: f64 = 16.0;

/// The noise that stands for what an encoder left out.
struct Noise(u32);

impl Noise {
    /// Its own for each frame, but always the same one: a piece sounds the
    /// same wherever playing began.
    fn of(data: &[u8]) -> Noise {
        let start = data.iter().take(64).fold(0x811c_9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        Noise((start ^ data.len() as u32) | 1)
    }

    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0.to_be_bytes().into_iter().map(i32::from).sum::<i32>() - 510)
    }
}

pub struct Decoder {
    config: Config,
    synthesis: [Synthesis; 2],
    bands: [Band; 32],
    steps: Box<[Steps; 32]>,
    rows: Box<[[[f64; 32]; 36]; 2]>,
    /// SV7: the last scales of each band.
    scales: Scales,
}

impl Decoder {
    pub fn new(config: Config) -> Decoder {
        Decoder {
            config,
            synthesis: std::array::from_fn(|_| Synthesis::new()),
            bands: [Band::default(); 32],
            steps: Box::new([[[0.0; 36]; 2]; 32]),
            rows: Box::new([[[0.0; 32]; 36]; 2]),
            scales: Scales::default(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Goes on from another place of the file. An SV7 frame counts its scales
    /// from those of the ones before it, which whoever looked for it knows.
    pub fn reset(&mut self, scales: Scales) {
        self.scales = scales;
        self.silence();
    }

    fn silence(&mut self) {
        self.synthesis.iter_mut().for_each(Synthesis::reset);
    }

    /// Decodes a frame of SV7 and appends its [`FRAME`] samples for each
    /// channel, interleaved. With an error `out` stays as it was, and that much
    /// silence belongs in its place.
    pub fn frame(&mut self, frame: &Frame, out: &mut Vec<f64>) -> Result<()> {
        let mut bits = frame.bits();
        let mut noise = Noise::of(frame.data);
        let mut scales = self.scales;
        let start = out.len();
        let count = sv7::side(&mut bits, &self.config, &mut scales, &mut self.bands).and_then(|count| {
            sv7::samples(&mut bits, &self.bands[..count], &mut self.steps, &mut noise);
            if bits.pos == frame.end() { Ok(count) } else { Err(Error("a frame of another length than it says")) }
        });
        match count {
            Ok(count) => {
                self.scales = scales;
                self.sound(count, out);
                self.check(start, out)
            }
            Err(e) => {
                self.silence();
                Err(e)
            }
        }
    }

    /// Decodes the first `frames` frames of a packet of SV8, which has more
    /// only if it is not the last one, and appends them. With an error it is
    /// as with [`Decoder::frame`], for the whole packet.
    pub fn packet(&mut self, data: &[u8], frames: usize, out: &mut Vec<f64>) -> Result<()> {
        let mut bits = bits::Bits::new(data, 0);
        let mut noise = Noise::of(data);
        let mut state = sv8::State::default();
        let start = out.len();
        out.reserve(frames * FRAME * self.config.channels);
        for _ in 0..frames {
            let count = sv8::frame(&mut bits, &self.config, &mut state, &mut self.bands, &mut self.steps, &mut noise)
                .filter(|_| bits.pos <= 8 * data.len());
            let Some(count) = count else {
                out.truncate(start);
                self.silence();
                return Err(Error("a damaged packet"));
            };
            self.sound(count, out);
        }
        if self.config.version == Version::Eight(frames) && bits.pos + 8 <= 8 * data.len() {
            out.truncate(start);
            self.silence();
            return Err(Error("a packet longer than its frames"));
        }
        self.check(start, out)
    }

    fn check(&mut self, start: usize, out: &mut Vec<f64>) -> Result<()> {
        if out[start..].iter().all(|x| x.abs() <= LOUDEST) {
            return Ok(());
        }
        out.truncate(start);
        self.silence();
        Err(Error("a level that no sound has"))
    }

    /// The first `count` bands, turned into sound.
    fn sound(&mut self, count: usize, out: &mut Vec<f64>) {
        self.rows.iter_mut().flatten().for_each(|row| row.fill(0.0));
        for (i, (band, steps)) in self.bands[..count].iter().zip(&*self.steps).enumerate() {
            for ch in 0..2 {
                if band.precision[ch] == 0 {
                    continue;
                }
                let step = STEPS[(band.precision[ch] + 1) as usize];
                let rows = self.rows[ch].chunks_exact_mut(12).zip(steps[ch].chunks_exact(12));
                for ((rows, steps), number) in rows.zip(band.scales[ch]) {
                    let gain = step * scale(number);
                    rows.iter_mut().zip(steps).for_each(|(row, s)| row[i] = s * gain);
                }
            }
            if band.mid_side {
                let [left, right] = &mut *self.rows;
                for (l, r) in left.iter_mut().zip(right) {
                    (l[i], r[i]) = (l[i] + r[i], l[i] - r[i]);
                }
            }
        }
        let channels = self.config.channels;
        let start = out.len();
        out.resize(start + FRAME * channels, 0.0);
        let cosines = &*COSINES;
        for ch in 0..channels {
            let out = out[start + ch..].chunks_mut(32 * channels);
            for (row, out) in self.rows[ch].iter().zip(out) {
                self.synthesis[ch].run(cosines, row, out, channels);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_and_steps_are_those_of_the_format() {
        assert!((scale(1) - 1.0).abs() < 1e-12);
        assert!((scale(0) * 256.0 / 307.330_047_607 - 1.0).abs() < 1e-6);
        assert!((scale(63) * 256.0 / 0.003_073_300_700_634_718 - 1.0).abs() < 1e-6, "{}", scale(63) * 256.0);
        assert_eq!(scale(400), 0.0);
        let known = [111.285_962_475, 0.0, 21845.3333, 13107.2, 9362.2857, 7281.7778, 4369.0667, 2114.0645];
        for (step, known) in STEPS.iter().zip(known) {
            assert!((step * 32768.0 - known).abs() < 1e-3, "{step} {known}");
        }
        assert!((STEPS[18] * 32768.0 - 1.0).abs() < 1e-4);
    }

    #[test]
    fn noise_is_half_a_step_loud() {
        let mut noise = Noise::of(b"any frame");
        let n = 200_000;
        let power: f64 = (0..n).map(|_| (noise.next() * STEPS[0]).powi(2)).sum::<f64>() / f64::from(n);
        assert!((power.sqrt() - 0.5).abs() < 0.005, "{}", power.sqrt());
    }
}
