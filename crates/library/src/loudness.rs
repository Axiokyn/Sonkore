//! ReplayGain 2.0 analysis: EBU R128 integrated loudness with true peak
//! (`r128`), over the samples that Sonkore decodes. Files are never written:
//! results go to the library.
//!
//! Lossy files are measured from what the decoder gives, so a peak above
//! full scale is seen, not clipped. A CD image track (`<sheet>.cue#<n>`) is
//! its stretch of the image file.
//!
//! DSD is measured as it sounds where the output takes none.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cue::{self, CueSheet};
use crate::r128::{Meter, Power, loudness};
use sonkore_dsd::Decoder as _;

fn measure_source(mut src: Stretch<impl Seekable>, cancel: &AtomicBool) -> Option<(Power, f64)> {
    let channels = src.channels();
    let mut meter = Meter::new(channels, src.rate())?;
    let mut buffer = vec![0.0f64; BLOCK_FRAMES * channels];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let got = src.read(&mut buffer).min(BLOCK_FRAMES);
        if got > 0 {
            meter.add(&buffer[..got * channels]);
        }
        if got < BLOCK_FRAMES {
            break;
        }
    }
    Some(meter.finish())
}

/// ReplayGain 2.0's reference level.
pub const REFERENCE_LUFS: f64 = -18.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measurement {
    /// Decoded and not silent.
    pub ok: bool,
    /// EBU R128 integrated loudness.
    pub lufs: f64,
    /// True peak, linear (1.0 = full scale).
    pub peak: f64,
}

impl Measurement {
    pub fn gain_db(&self) -> f64 {
        REFERENCE_LUFS - self.lufs
    }
}

#[derive(Clone, Debug, Default)]
pub struct AlbumMeasurement {
    /// In the order of the paths.
    pub tracks: Vec<Measurement>,
    /// All tracks gated together, the highest peak.
    pub album: Measurement,
}

const BLOCK_FRAMES: usize = 16384;

/// CD frames (1/75 s) to sample frames, rounded.
fn cd_to_frames(cd: u64, rate: u64) -> u64 {
    (cd * rate + 37) / 75
}

/// The loudness of one file and its true peak; None when it cannot be
/// decoded (or `cancel` is set).
fn measure_file(path: &str, cancel: &AtomicBool) -> Option<(Power, f64)> {
    // A CD image track: the image file, from its start to its end.
    let (file, range) = match cue::split_track_path(path) {
        Some((sheet, number)) => {
            let sheet = CueSheet::parse(Path::new(&sheet))?;
            let t = sheet.track(number)?;
            (t.file.clone(), Some((t.start, t.end)))
        }
        None => (path.into(), None),
    };
    if sonkore_dsd::is_dsd(&file) {
        // (As it sounds where the output takes no DSD.)
        return measure_stream(sonkore_dsd::DsdToPcm::open(&file).ok()?, range, cancel);
    }
    measure_stream(sonkore_media::Stream::open_path(&file).ok()?, range, cancel)
}

/// A decoder that goes to any frame, or its stretch [start, end) (CD frames).
fn measure_stream(mut stream: impl Seekable, range: Option<(u64, u64)>, cancel: &AtomicBool) -> Option<(Power, f64)> {
    let rate = stream.format().0 as u64;
    let mut left = None;
    if let Some((start, end)) = range {
        let first = cd_to_frames(start, rate);
        stream.go_to(first)?;
        if end > 0 {
            left = Some(cd_to_frames(end, rate).saturating_sub(first));
        }
    }
    measure_source(Stretch { stream, left }, cancel)
}

/// What the decoders have in common.
trait Seekable {
    /// Its rate and channels.
    fn format(&self) -> (u32, usize);
    fn go_to(&mut self, frame: u64) -> Option<u64>;
    /// Interleaved samples, 1.0 being full scale, not clipped: the frames
    /// read, 0 at the end.
    fn read(&mut self, out: &mut [f64]) -> usize;
}

impl Seekable for sonkore_media::Stream {
    fn format(&self) -> (u32, usize) {
        (self.info().rate, self.info().channels)
    }
    fn go_to(&mut self, frame: u64) -> Option<u64> {
        self.seek(frame).ok()
    }
    fn read(&mut self, out: &mut [f64]) -> usize {
        self.read_f64(out).unwrap_or(0)
    }
}

impl Seekable for sonkore_dsd::DsdToPcm {
    fn format(&self) -> (u32, usize) {
        (self.info().rate, self.info().channels)
    }
    fn go_to(&mut self, frame: u64) -> Option<u64> {
        self.seek(frame).ok()
    }
    fn read(&mut self, out: &mut [f64]) -> usize {
        self.read_f64(out).unwrap_or(0)
    }
}

/// A decoder's samples, up to `left` frames.
struct Stretch<S> {
    stream: S,
    left: Option<u64>,
}

impl<S: Seekable> Stretch<S> {
    fn rate(&self) -> u32 {
        self.stream.format().0
    }
    fn channels(&self) -> usize {
        self.stream.format().1
    }
    fn read(&mut self, out: &mut [f64]) -> usize {
        let ch = self.channels();
        let want = match self.left {
            Some(left) => (out.len() / ch).min(left as usize),
            None => out.len() / ch,
        };
        let got = self.stream.read(&mut out[..want * ch]);
        if let Some(left) = &mut self.left {
            *left -= got as u64;
        }
        got
    }
}

/// Decodes every file once. The album value is measured over all its
/// tracks together, as ReplayGain asks, not averaged. Returns early (with
/// what is not measured left `ok = false`) once `cancel` is set.
pub fn measure_album(paths: &[String], cancel: &AtomicBool) -> AlbumMeasurement {
    let mut result =
        AlbumMeasurement { tracks: vec![Measurement::default(); paths.len()], album: Measurement::default() };
    let mut powers: Vec<Power> = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        // Should a damaged file make a decoder panic, it is not measured and
        // the scan thread goes on with the others.
        let measured = sonkore_core::panic_guard::catch(|| measure_file(path, cancel)).unwrap_or(None);
        if cancel.load(Ordering::Relaxed) {
            return result;
        }
        let Some((power, peak)) = measured else { continue };
        // Silence (below the absolute gate) has no loudness: no gain for it.
        if let Some(lufs) = loudness(std::iter::once(&power)) {
            result.tracks[i] = Measurement { ok: true, lufs, peak };
            result.album.peak = result.album.peak.max(peak);
            powers.push(power);
        }
    }
    if let Some(lufs) = loudness(powers.iter()) {
        result.album.ok = true;
        result.album.lufs = lufs;
    }
    result
}
