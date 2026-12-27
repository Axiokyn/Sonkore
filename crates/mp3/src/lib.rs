//! MPEG audio (ISO/IEC 11172-3 and 13818-3), in double precision: layers I,
//! II and III of MPEG 1, 2 and 2.5.
//!
//! [`Decoder`] takes whole frames; finding them in the file is the caller's
//! work, with [`Header`] and, for what the first frame may say of the whole
//! file, [`Tag`].

mod bits;
mod header;
mod layer3;
mod layers12;
mod synthesis;
mod tag;
mod window;

pub use header::{Header, Mode, Version};
pub use tag::{Tag, Toc};

use layer3::Layer3;
use layers12::Rows;
pub use synthesis::{COSINES, Cosines, Synthesis};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Layer III: the frame starts in earlier ones that were not decoded, as
    /// after a jump. It served to go on: the next ones will sound.
    NotYet,
    Unsupported(&'static str),
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotYet => f.write_str("a frame that starts in earlier ones"),
            Error::Unsupported(why) | Error::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

fn invalid<T>(why: &'static str) -> Result<T, Error> {
    Err(Error::Invalid(why))
}

/// The loudest sample that is taken for sound: 24 dB over full scale, twice
/// the highest peak of the standard's own test files. Only damaged frames have
/// more.
const LOUDEST: f64 = 16.0;

pub struct Decoder {
    layer3: Layer3,
    synthesis: [Synthesis; 2],
    rows: Box<Rows>,
    /// How many checksums were right, less those that weren't. There are
    /// encoders that write them all wrong: they mean something only where
    /// others were right.
    trust: u8,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// Frames of delay of layer III's synthesis, to cut the start of a file
    /// exactly where the sound begins: [`Tag::delay`] counts only the encoder's.
    pub const DELAY: u32 = 529;

    pub fn new() -> Decoder {
        Decoder {
            layer3: Layer3::new(),
            synthesis: std::array::from_fn(|_| Synthesis::new()),
            rows: Box::new([[[0.0; 32]; 36]; 2]),
            trust: 0,
        }
    }

    /// Decodes one whole frame, header included, and appends its samples to
    /// `out`: `Header::frames` for each channel, interleaved. Returns how many
    /// frames that is. With any error `out` stays as it was, and that much
    /// silence belongs in its place.
    ///
    /// After [`Error::NotYet`] (or an error) the first frames that decode are
    /// not exact yet, because each one is added to the one before: one of MPEG
    /// 1 or two of the others.
    pub fn decode(&mut self, frame: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        let Some(header) = Header::parse(frame) else {
            self.reset();
            return invalid("not a frame of MPEG audio");
        };
        let mut trust = |right: bool| {
            let known = self.trust >= 2;
            self.trust = if right { (self.trust + 1).min(8) } else { self.trust.saturating_sub(1) };
            right || !known
        };
        if header.layer != 3 {
            self.layer3.forget();
            self.layer3.silence();
        }
        let result = match header.layer {
            1 => layers12::layer1(&header, frame, &mut self.rows, &mut trust),
            2 => layers12::layer2(&header, frame, &mut self.rows, &mut trust),
            _ => self.layer3.decode(&header, frame, &mut self.rows, &mut trust),
        };
        let start = out.len();
        if let Ok(()) | Err(Error::NotYet) = result {
            let channels = header.channels;
            out.resize(start + header.frames * channels, 0.0);
            let cosines = &*COSINES;
            for ch in 0..channels {
                let out = out[start + ch..].chunks_mut(32 * channels);
                for (row, out) in self.rows[ch].iter().zip(out) {
                    self.synthesis[ch].run(cosines, row, out, channels);
                }
            }
            if channels == 1 {
                self.synthesis[1].reset();
            }
            if out[start..].iter().all(|x| x.abs() <= LOUDEST) {
                if result.is_err() {
                    out.truncate(start);
                }
                return result.map(|()| header.frames);
            }
            out.truncate(start);
        }
        self.silence();
        result.and(invalid("a level that no sound has"))
    }

    /// Forgets everything that was decoded, before going on from another
    /// place of the file.
    pub fn reset(&mut self) {
        self.layer3.forget();
        self.silence();
    }

    /// The next frame starts from silence.
    fn silence(&mut self) {
        self.layer3.silence();
        self.synthesis.iter_mut().for_each(Synthesis::reset);
    }
}
