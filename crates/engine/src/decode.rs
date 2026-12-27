//! Decoding: every format to interleaved
//! samples as the engine takes them — integer sources as left-justified
//! s32 (16-bit << 16, 24-bit << 8), so a lossless file reaches the device
//! untouched; float and lossy sources as f64, never clipped. Seeks land on
//! the exact sample. MP3 / AAC encoder delay and padding are trimmed (gapless).
//! Every format is decoded by Sonkore itself (`sonkore_media`,
//! `sonkore_dsd`).

use std::fs::File;
use std::path::Path;

use crate::quantize::S32_INV_FULL_SCALE;

#[derive(Debug)]
pub struct DecodeError(pub String);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

impl From<std::io::Error> for DecodeError {
    fn from(e: std::io::Error) -> Self {
        DecodeError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// What a stream is.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub rate: u32,
    pub channels: usize,
    /// The source's integer bits (16, 24…); 0 for float and lossy sources.
    pub bits: u32,
    /// Samples are floating point (float files, lossy codecs).
    pub float: bool,
    /// Integer and lossless: the samples are the music, bit for bit.
    pub lossless: bool,
    pub total_frames: Option<u64>,
    /// The codec's short name ("FLAC", "MP3", "AAC"…).
    pub codec: String,
    /// What decodes it ("Sonkore", "DSD reader"…).
    pub decoder: String,
}

impl StreamInfo {
    /// The bits the bit-perfect check compares with the device's: the source's,
    /// else 32 for float and lossy ones.
    pub fn source_bits(&self) -> u32 {
        if self.bits > 0 && !self.float { self.bits } else { 32 }
    }

    pub fn duration_seconds(&self) -> Option<f64> {
        self.total_frames.map(|f| f as f64 / self.rate.max(1) as f64)
    }
}

/// A decoded stream.
pub trait Decoder: Send {
    fn info(&self) -> &StreamInfo;
    /// Up to `out.len() / channels` frames as left-justified s32; 0 at the end.
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize>;
    /// Up to `out.len() / channels` frames as f64 (s32 / 2^31 for integer
    /// sources: exact); 0 at the end.
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize>;
    /// Goes to `frame` (clamped to the stream); returns where it is.
    fn seek(&mut self, frame: u64) -> Result<u64>;
}

static FROM_MEMORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Play from memory (playback/playFromMemory): how far ahead of the decoder
/// the file is read into RAM. Read whole (up to 2 GB), the current and the
/// next track sat in memory at once: 335 MB with the user's hi-res FLACs.
const AHEAD: u64 = 32 << 20;
/// Kept behind the decoder: demuxers seek back a little (a header, a frame).
const BEHIND: u64 = 2 << 20;
/// What is read ahead before the decoder reads on: the next track, opened
/// early for gapless, waits with this much (seconds of music) instead of a
/// whole window. The window grows twice as fast as the decoder reads, up to
/// `AHEAD`.
const FIRST_AHEAD: u64 = 8 << 20;
/// What the loading thread reads at a time.
const CHUNK: usize = 1 << 20;

/// Settings › Audio › Play from memory: each file opened from now on is read
/// ahead into RAM by a thread of its own (32 MB), so playback never waits on
/// the disk.
pub fn set_from_memory(on: bool) {
    FROM_MEMORY.store(on, std::sync::atomic::Ordering::Relaxed);
}

thread_local! {
    /// Set by `open_from_disk`: this thread's opening ignores Play from memory.
    static DISK_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opens as `open` does, always reading from the disk: for a file read once
/// from start to end in the background (the waveform), where reading ahead
/// into RAM only adds a copy of it.
pub fn open_from_disk(path: &Path) -> Result<Box<dyn Decoder>> {
    DISK_ONLY.with(|d| d.set(true));
    let opened = open(path);
    DISK_ONLY.with(|d| d.set(false));
    opened
}

/// The file to decode: read ahead into memory when asked, else on disk.
enum FileSource {
    Disk(File),
    Memory(Prefetch),
}

fn open_source(path: &Path) -> std::io::Result<FileSource> {
    let file = File::open(path)?;
    if !FROM_MEMORY.load(std::sync::atomic::Ordering::Relaxed) || DISK_ONLY.with(|d| d.get()) {
        return Ok(FileSource::Disk(file));
    }
    let size = file.metadata()?.len();
    Ok(FileSource::Memory(Prefetch::start(file, size)))
}

/// A file read ahead into memory by a thread of its own: up to `ahead`
/// bytes past where the decoder reads, and `BEHIND` before it; what was
/// played is let go. The decoder never waits for it: what is not loaded (the
/// headers at first, or a seek out of the window) is read from the file where
/// it is, and the window moves there. The loading stops when the decoder is
/// dropped (a track skipped).
struct Prefetch {
    shared: std::sync::Arc<PrefetchShared>,
    file: std::sync::Arc<File>,
    pos: u64,
    len: u64,
}

struct PrefetchShared {
    loaded: std::sync::Mutex<Loaded>,
    /// The loading thread waits on it for the decoder to move on.
    wake: std::sync::Condvar,
    ahead: u64,
}

struct Loaded {
    /// The file from `start` to `end`, in chunks of CHUNK bytes (the file's
    /// last one may be shorter).
    chunks: std::collections::VecDeque<Vec<u8>>,
    start: u64,
    end: u64,
    /// Where the decoder reads.
    reader: u64,
    /// What the decoder has read so far.
    consumed: u64,
    /// Bumped when the window moves: a chunk read for the old one is dropped.
    generation: u64,
    /// The decoder is gone.
    closed: bool,
}

impl Loaded {
    /// The window follows the reader: it moves when the reader left it (a
    /// seek; a small gap ahead is read from the file meanwhile), and lets go
    /// of what is well behind it.
    fn follow(&mut self) {
        if self.reader < self.start || self.reader > self.end + CHUNK as u64 {
            self.chunks.clear();
            self.start = self.reader;
            self.end = self.reader;
            self.generation += 1;
        }
        while self.chunks.len() > 1 && self.start + CHUNK as u64 + BEHIND <= self.reader {
            self.chunks.pop_front();
            self.start += CHUNK as u64;
        }
    }
}

/// Reads at `offset` without moving a position the other side relies on:
/// both the loading thread and the decoder read this way.
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(file, buf, offset)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(file, buf, offset)
    }
}

impl Prefetch {
    fn start(file: File, len: u64) -> Prefetch {
        Self::start_with(file, len, AHEAD, std::time::Duration::ZERO)
    }

    /// The loading thread's side, to see when it has ended (tests).
    #[cfg(test)]
    fn watch(&self) -> std::sync::Weak<PrefetchShared> {
        std::sync::Arc::downgrade(&self.shared)
    }

    /// The bytes in memory now (tests).
    #[cfg(test)]
    fn in_memory(&self) -> (u64, u64) {
        let l = self.shared.loaded.lock().unwrap();
        (l.start, l.end)
    }

    /// `ahead`: how far to read ahead; `delay` before each chunk: a slow
    /// disk, for the tests.
    fn start_with(file: File, len: u64, ahead: u64, delay: std::time::Duration) -> Prefetch {
        let file = std::sync::Arc::new(file);
        let shared = std::sync::Arc::new(PrefetchShared {
            loaded: std::sync::Mutex::new(Loaded {
                chunks: std::collections::VecDeque::new(),
                start: 0,
                end: 0,
                reader: 0,
                consumed: 0,
                generation: 0,
                closed: false,
            }),
            wake: std::sync::Condvar::new(),
            ahead,
        });
        let filling = shared.clone();
        let reading = file.clone();
        std::thread::spawn(move || {
            loop {
                let (at, generation) = {
                    let mut l = filling.loaded.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if l.closed {
                            return;
                        }
                        l.follow();
                        let ahead = filling.ahead.min(FIRST_AHEAD + 2 * l.consumed);
                        if l.end < len && l.end - l.reader.min(l.end) < ahead {
                            break;
                        }
                        l = filling.wake.wait(l).unwrap_or_else(|e| e.into_inner());
                    }
                    (l.end, l.generation)
                };
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let mut chunk = vec![0u8; CHUNK.min((len - at) as usize)];
                let mut got = 0;
                while got < chunk.len() {
                    match read_at(&reading, &mut chunk[got..], at + got as u64) {
                        Ok(0) => break,
                        Ok(n) => got += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => return, // the rest is read from the file as asked
                    }
                }
                if got == 0 {
                    return; // shorter than it said: the rest from the file
                }
                chunk.truncate(got);
                let mut l = filling.loaded.lock().unwrap_or_else(|e| e.into_inner());
                if l.generation == generation && l.end == at {
                    l.end += got as u64;
                    l.chunks.push_back(chunk);
                }
            }
        });
        Prefetch { shared, file, pos: 0, len }
    }

    /// Tells the loading thread where the decoder is now.
    fn moved(&self, loaded: &mut Loaded) {
        loaded.reader = self.pos;
        self.shared.wake.notify_one();
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.shared.loaded.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.shared.wake.notify_one();
    }
}

impl std::io::Read for Prefetch {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        {
            let mut loaded = self.shared.loaded.lock().unwrap_or_else(|e| e.into_inner());
            if self.pos >= loaded.start && self.pos < loaded.end {
                let off = (self.pos - loaded.start) as usize;
                let chunk = &loaded.chunks[off / CHUNK];
                let at = off % CHUNK;
                let n = buf.len().min(chunk.len() - at);
                buf[..n].copy_from_slice(&chunk[at..at + n]);
                self.pos += n as u64;
                loaded.consumed += n as u64;
                self.moved(&mut loaded);
                return Ok(n);
            }
            self.moved(&mut loaded);
        }
        // Not loaded (yet): from the file, without waiting for it.
        let n = read_at(&self.file, buf, self.pos)?;
        self.pos += n as u64;
        let mut loaded = self.shared.loaded.lock().unwrap_or_else(|e| e.into_inner());
        loaded.consumed += n as u64;
        self.moved(&mut loaded);
        Ok(n)
    }
}

impl std::io::Seek for Prefetch {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            std::io::SeekFrom::Start(p) => p as i128,
            std::io::SeekFrom::End(d) => self.len as i128 + d as i128,
            std::io::SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if pos < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"));
        }
        self.pos = pos as u64;
        Ok(self.pos)
    }
}

/// Opens a file with the decoder for its format; "<sheet>.cue#<n>" opens
/// that track of the CD image the sheet describes.
///
/// Should a damaged file make a decoder panic, opening it and every read and
/// seek of the decoder returned turn it into an error,
/// as for a file that cannot be read. The track is skipped instead of the
/// worker thread (and, with panics that unwind, only it) dying.
pub fn open(path: &Path) -> Result<Box<dyn Decoder>> {
    let inner = guarded(|| open_unguarded(path))?;
    Ok(Box::new(Guarded { inner, broken: false }))
}

/// Runs `f` (reading a file's data), a panic becoming an error. Free when
/// nothing panics.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    sonkore_core::panic_guard::catch(f).unwrap_or_else(|p| Err(damaged(p.as_ref())))
}

fn damaged(panic: &(dyn std::any::Any + Send)) -> DecodeError {
    let why = sonkore_core::panic_guard::message(panic);
    DecodeError(format!("damaged file (the decoder failed: {why})"))
}

/// A decoder whose panics are errors (see [`open`]). Once one panicked it
/// is not called again: its state is whatever the panic left.
struct Guarded {
    inner: Box<dyn Decoder>,
    broken: bool,
}

impl Guarded {
    fn call<T>(&mut self, f: impl FnOnce(&mut dyn Decoder) -> Result<T>) -> Result<T> {
        if self.broken {
            return Err(DecodeError("damaged file".into()));
        }
        let inner = &mut *self.inner;
        sonkore_core::panic_guard::catch(|| f(inner)).unwrap_or_else(|p| {
            self.broken = true;
            Err(damaged(p.as_ref()))
        })
    }
}

impl Decoder for Guarded {
    fn info(&self) -> &StreamInfo {
        self.inner.info()
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        self.call(|d| d.read_i32(out))
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        self.call(|d| d.read_f64(out))
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        self.call(|d| d.seek(frame))
    }
}

fn open_unguarded(path: &Path) -> Result<Box<dyn Decoder>> {
    if let Some(track) = sonkore_hdcd::cue::open_track(path) {
        let track = track.map_err(DecodeError)?;
        let image = open_file(&track.file)?;
        let rate = image.info().rate;
        let range = track.range(rate, image.info().total_frames);
        return Ok(Box::new(RangeDecoder::new(image, range)?));
    }
    if sonkore_dsd::is_dsd(path) {
        return Ok(Box::new(DsdPcm::open(path)?));
    }
    open_file(path)
}

/// A PCM file (not a sheet, not DSD).
fn open_file(path: &Path) -> Result<Box<dyn Decoder>> {
    use sonkore_media::Error;
    match MediaDecoder::open(path) {
        Ok(d) => Ok(Box::new(d)),
        Err(Error::Io(e)) => Err(e.into()),
        Err(Error::Unsupported(_)) => {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Err(DecodeError(UNKNOWN_KIND.replace("{0}", &name)))
        }
        Err(why) => Err(DecodeError(why.to_string())),
    }
}

/// What the interface says of a sound file of a kind that is not decoded
/// here, a rare one ("{0}" is the file's name).
pub const UNKNOWN_KIND: &str = "Sonkore does not know how to play this kind of file: {0}";

/// The file's name in an UNKNOWN_KIND message, for its translation.
pub fn unknown_kind_file(message: &str) -> Option<&str> {
    let (before, after) = UNKNOWN_KIND.split_once("{0}")?;
    message.strip_prefix(before)?.strip_suffix(after)
}

/// DSD (DSF, DSDIFF, DST, or in WavPack) converted to PCM: 352.8 or
/// 176.4 kHz floating point, for outputs that do not take DSD.
pub struct DsdPcm {
    inner: sonkore_dsd::DsdToPcm,
    info: StreamInfo,
}

impl DsdPcm {
    pub fn open(path: &Path) -> Result<Self> {
        use sonkore_dsd::Decoder as _;
        let source: Box<dyn sonkore_dsd::Source> = match open_source(path).map_err(|e| DecodeError(e.to_string()))? {
            FileSource::Disk(f) => Box::new(f),
            FileSource::Memory(m) => Box::new(m),
        };
        let inner = sonkore_dsd::DsdToPcm::from_source(source).map_err(|e| DecodeError(e.to_string()))?;
        let i = inner.info();
        let info = StreamInfo {
            rate: i.rate,
            channels: i.channels,
            bits: 0,
            float: true,
            lossless: false,
            total_frames: Some(i.total_frames),
            codec: i.codec.clone(),
            decoder: if i.codec.contains("DST") { "DST decoder" } else { "DSD reader" }.into(),
        };
        Ok(DsdPcm { inner, info })
    }
}

impl Decoder for DsdPcm {
    fn info(&self) -> &StreamInfo {
        &self.info
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        use sonkore_dsd::Decoder as _;
        self.inner.read_i32(out).map_err(|e| DecodeError(e.to_string()))
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        use sonkore_dsd::Decoder as _;
        self.inner.read_f64(out).map_err(|e| DecodeError(e.to_string()))
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        use sonkore_dsd::Decoder as _;
        self.inner.seek(frame).map_err(|e| DecodeError(e.to_string()))
    }
}

/// DSD as packed words for a device that takes DSD (in
/// DoP or native packing): the 1-bit stream untouched, at the frame rate of
/// the packing (DSD rate / 16 or / 32).
pub struct DsdRaw {
    inner: sonkore_dsd::DsdDecoder,
    info: StreamInfo,
}

impl DsdRaw {
    pub fn open(path: &Path, packing: sonkore_dsd::DsdPacking) -> Result<Self> {
        use sonkore_dsd::Decoder as _;
        let source: Box<dyn sonkore_dsd::Source> = match open_source(path).map_err(|e| DecodeError(e.to_string()))? {
            FileSource::Disk(f) => Box::new(f),
            FileSource::Memory(m) => Box::new(m),
        };
        let inner = sonkore_dsd::DsdDecoder::from_source(source, packing).map_err(|e| DecodeError(e.to_string()))?;
        let i = inner.info();
        let info = StreamInfo {
            rate: i.rate,
            channels: i.channels,
            bits: i.bits,
            float: false,
            lossless: true,
            total_frames: Some(i.total_frames),
            codec: i.codec.clone(),
            decoder: if i.codec.contains("DST") { "DST decoder" } else { "DSD reader" }.into(),
        };
        Ok(DsdRaw { inner, info })
    }

    pub fn packing(&self) -> sonkore_dsd::DsdPacking {
        self.inner.packing()
    }
}

impl Decoder for DsdRaw {
    fn info(&self) -> &StreamInfo {
        &self.info
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        use sonkore_dsd::Decoder as _;
        self.inner.read_i32(out).map_err(|e| DecodeError(e.to_string()))
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        use sonkore_dsd::Decoder as _;
        self.inner.read_f64(out).map_err(|e| DecodeError(e.to_string()))
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        use sonkore_dsd::Decoder as _;
        self.inner.seek(frame).map_err(|e| DecodeError(e.to_string()))
    }
}

/// HDCD decoding (libhdcd) over a 16-bit stereo source that carries HDCD
/// codes: 32-bit output at -6 dB, so peak extension has room above the
/// original full scale. Reset per track and per seek.
pub struct HdcdDecoder {
    inner: Box<dyn Decoder>,
    hdcd: sonkore_hdcd::hdcd::Hdcd,
    info: StreamInfo,
    ints: Vec<i32>,
}

impl HdcdDecoder {
    /// `inner` when it is eligible and its first 5 s carry HDCD codes.
    pub fn wrap(mut inner: Box<dyn Decoder>) -> Box<dyn Decoder> {
        let i = inner.info().clone();
        if !sonkore_hdcd::hdcd::eligible(i.channels, i.bits) || i.float {
            return inner;
        }
        let found = sonkore_hdcd::hdcd::detect(i.rate, |buf| inner.read_i32(buf).unwrap_or(0));
        if inner.seek(0).is_err() || !found {
            return inner;
        }
        let mut hdcd = sonkore_hdcd::hdcd::Hdcd::new();
        hdcd.reset_ext(i.rate, 16);
        let info = StreamInfo { bits: 24, codec: format!("{} HDCD", i.codec), ..i };
        Box::new(HdcdDecoder { inner, hdcd, info, ints: Vec::new() })
    }
}

impl Decoder for HdcdDecoder {
    fn info(&self) -> &StreamInfo {
        &self.info
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        let n = self.inner.read_i32(out)?;
        self.hdcd.process_s32(&mut out[..n * 2]);
        Ok(n)
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        self.ints.resize(out.len(), 0);
        let mut ints = std::mem::take(&mut self.ints);
        let n = self.read_i32(&mut ints)?;
        for (o, &s) in out.iter_mut().zip(&ints[..n * 2]) {
            *o = s as f64 * S32_INV_FULL_SCALE;
        }
        self.ints = ints;
        Ok(n)
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        let at = self.inner.seek(frame)?;
        self.hdcd.reset_ext(self.info.rate, 16);
        Ok(at)
    }
}

/// One track of a CD image: the image's
/// frames from the track's start, for its length; seeks inside it.
pub struct RangeDecoder {
    inner: Box<dyn Decoder>,
    range: sonkore_hdcd::cue::TrackRange,
    info: StreamInfo,
    position: u64,
}

impl RangeDecoder {
    pub fn new(mut inner: Box<dyn Decoder>, range: sonkore_hdcd::cue::TrackRange) -> Result<Self> {
        let mut info = inner.info().clone();
        info.total_frames = Some(range.frames);
        inner.seek(range.start)?;
        Ok(RangeDecoder { inner, range, info, position: 0 })
    }
}

impl Decoder for RangeDecoder {
    fn info(&self) -> &StreamInfo {
        &self.info
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        let ch = self.info.channels;
        let n = self.range.readable(self.position, (out.len() / ch) as u64) as usize;
        let got = self.inner.read_i32(&mut out[..n * ch])?;
        self.position += got as u64;
        Ok(got)
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        let ch = self.info.channels;
        let n = self.range.readable(self.position, (out.len() / ch) as u64) as usize;
        let got = self.inner.read_f64(&mut out[..n * ch])?;
        self.position += got as u64;
        Ok(got)
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        let (position, image) = self.range.seek(frame);
        self.inner.seek(image)?;
        self.position = position;
        Ok(position)
    }
}

// --- Sonkore's own decoders ----------------------------------------------------------

/// `sonkore_media`, read through the same file source as the others (Play
/// from memory applies).
pub struct MediaDecoder {
    inner: sonkore_media::Stream,
    info: StreamInfo,
}

impl MediaDecoder {
    pub fn open(path: &Path) -> std::result::Result<Self, sonkore_media::Error> {
        let source = |path: &Path| -> std::io::Result<sonkore_media::Input> {
            Ok(match open_source(path)? {
                FileSource::Disk(f) => Box::new(f),
                FileSource::Memory(m) => Box::new(m),
            })
        };
        // (Only WavPack has a file that corrects another.)
        let correction = || source(&sonkore_media::correction_path(path)?).ok();
        let inner = sonkore_media::Stream::open(source(path)?, correction)?;
        let i = inner.info();
        // (Some lossy ones are integers, but not the original's.)
        let lossless = i.lossless && !i.float;
        let info = StreamInfo {
            rate: i.rate,
            channels: i.channels,
            bits: if lossless { i.bits } else { 0 },
            float: !lossless,
            lossless,
            total_frames: i.frames,
            codec: i.codec.into(),
            decoder: "Sonkore".into(),
        };
        Ok(MediaDecoder { inner, info })
    }
}

/// No sound is this loud (a thousand million times full scale): a damaged
/// floating point file, whose samples may not even be numbers. One of them
/// would stay in the filters until the next seek.
const LOUDEST: f64 = 1e9;

impl Decoder for MediaDecoder {
    fn info(&self) -> &StreamInfo {
        &self.info
    }
    fn read_i32(&mut self, out: &mut [i32]) -> Result<usize> {
        self.inner.read_i32(out).map_err(media_failed)
    }
    fn read_f64(&mut self, out: &mut [f64]) -> Result<usize> {
        let frames = self.inner.read_f64(out).map_err(media_failed)?;
        if self.info.float {
            for sample in &mut out[..frames * self.info.channels] {
                *sample = if sample.abs() <= LOUDEST { *sample } else { 0.0 };
            }
        }
        Ok(frames)
    }
    fn seek(&mut self, frame: u64) -> Result<u64> {
        self.inner.seek(frame).map_err(media_failed)
    }
}

fn media_failed(e: sonkore_media::Error) -> DecodeError {
    DecodeError(e.to_string())
}

/// A WAV file for the tests: `format` 1 (integer PCM) or 3 (IEEE float),
/// `data` the interleaved samples' bytes.
#[cfg(test)]
pub(crate) fn write_test_wav(path: &Path, rate: u32, channels: u16, format: u16, bits: u16, data: &[u8]) {
    let block = channels as u32 * bits as u32 / 8;
    let mut w = Vec::new();
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&format.to_le_bytes());
    w.extend_from_slice(&channels.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&rate.wrapping_mul(block).to_le_bytes());
    w.extend_from_slice(&(block as u16).to_le_bytes());
    w.extend_from_slice(&bits.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(data.len() as u32).to_le_bytes());
    w.extend_from_slice(data);
    std::fs::write(path, w).unwrap();
}

/// A 16-bit PCM WAV of `frames` frames of a quiet sine.
#[cfg(test)]
pub(crate) fn write_sine_wav(path: &Path, rate: u32, channels: u16, frames: usize) {
    let mut data = Vec::with_capacity(frames * channels as usize * 2);
    for f in 0..frames {
        for c in 0..channels as usize {
            let v = ((f as f64 * (0.05 + 0.01 * c as f64)).sin() * 8000.0) as i16;
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    write_test_wav(path, rate, channels, 1, 16, &data);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom};

    #[test]
    fn float_samples_that_are_not_numbers_are_silence() {
        // One NaN in a float file latched into the filters' state: silence
        // (or noise) until the next seek.
        let path = std::env::temp_dir().join(format!("sonkore-nan-{}.wav", std::process::id()));
        let samples = [0.25f32, -0.25, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 0.125, -0.125];
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        write_test_wav(&path, 44100, 2, 3, 32, &data);
        let mut d = open(&path).unwrap();
        assert!(d.info().float);
        let mut out = vec![1.0f64; 8];
        assert_eq!(d.read_f64(&mut out).unwrap(), 4);
        assert_eq!(out, [0.25, -0.25, 0.0, 0.0, 0.0, 0.5, 0.125, -0.125]);
        let _ = std::fs::remove_file(&path);
    }

    /// A file read into memory slowly (`delay` per chunk), as from a NAS.
    fn slow_prefetch(name: &str, len: usize) -> (std::path::PathBuf, Vec<u8>, Prefetch) {
        let path = std::env::temp_dir().join(format!("sonkore-{name}-{}", std::process::id()));
        let bytes: Vec<u8> = (0..len as u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let m =
            Prefetch::start_with(File::open(&path).unwrap(), len as u64, AHEAD, std::time::Duration::from_millis(50));
        (path, bytes, m)
    }

    #[test]
    fn a_seek_past_what_is_loaded_reads_the_disk() {
        // Seeking far into a big file waited for the whole file to load.
        let (path, bytes, mut m) = slow_prefetch("prefetch-seek", 20 << 20);
        let t = std::time::Instant::now();
        m.seek(SeekFrom::Start(19 << 20)).unwrap();
        let mut head = [0u8; 4096];
        m.read_exact(&mut head).unwrap();
        assert_eq!(head[..], bytes[19 << 20..(19 << 20) + 4096]);
        assert!(t.elapsed() < std::time::Duration::from_millis(300), "{:?}", t.elapsed());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_dropped_file_stops_loading() {
        let (path, _bytes, m) = slow_prefetch("prefetch-drop", 20 << 20);
        let watch = m.watch();
        std::thread::sleep(std::time::Duration::from_millis(80));
        drop(m);
        let t = std::time::Instant::now();
        while watch.upgrade().is_some() && t.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(t.elapsed() < std::time::Duration::from_millis(300), "the loading went on: {:?}", t.elapsed());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn only_a_window_of_the_file_stays_in_memory() {
        // Read whole, the current and the next track sat in RAM at once
        // (335 MB with the user's hi-res FLACs). 12 MB read with a 2 MB
        // window: what is in memory stays within it, ahead of the reader.
        let path = std::env::temp_dir().join(format!("sonkore-prefetch-window-{}", std::process::id()));
        let bytes: Vec<u8> = (0..12_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let ahead = 2 << 20;
        let mut m =
            Prefetch::start_with(File::open(&path).unwrap(), bytes.len() as u64, ahead, std::time::Duration::ZERO);
        let mut read = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        let mut most = 0;
        loop {
            let n = m.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            read.extend_from_slice(&buf[..n]);
            let (start, end) = m.in_memory();
            most = most.max(end - start);
            if read.len() == 6_000_000 {
                // Given a moment, it reads ahead (up to the window).
                std::thread::sleep(std::time::Duration::from_millis(100));
                let (start, end) = m.in_memory();
                assert!(start < 6_000_000 && end >= 6_000_000 + ahead - CHUNK as u64, "{start}..{end}");
            }
        }
        assert!(read == bytes, "the bytes read differ from the file");
        assert!(most <= ahead + BEHIND + 2 * CHUNK as u64, "{most} bytes in memory");
        // Back to the start, far out of the window: from the file, right.
        m.seek(SeekFrom::Start(100)).unwrap();
        let mut head = [0u8; 16];
        m.read_exact(&mut head).unwrap();
        assert_eq!(head, bytes[100..116]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_track_not_played_yet_reads_only_a_little_ahead() {
        // The next track is opened early (gapless): with its whole window
        // read, it took 32 MB while waiting its turn.
        let path = std::env::temp_dir().join(format!("sonkore-prefetch-next-{}", std::process::id()));
        let bytes = vec![7u8; 40 << 20];
        std::fs::write(&path, &bytes).unwrap();
        let mut m = Prefetch::start(File::open(&path).unwrap(), bytes.len() as u64);
        let mut head = [0u8; 4096];
        m.read_exact(&mut head).unwrap(); // its headers
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (start, end) = m.in_memory();
        assert!(end - start <= FIRST_AHEAD + CHUNK as u64, "{} MB read ahead", (end - start) >> 20);
        // Once it plays, the window grows to its whole size.
        let mut buf = vec![0u8; 1 << 20];
        for _ in 0..12 {
            m.read_exact(&mut buf).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (_, end) = m.in_memory();
        let full = (m.pos + AHEAD - CHUNK as u64).min(bytes.len() as u64); // or the end of the file
        assert!(end >= full, "{} MB ahead", (end - m.pos) >> 20);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_file_in_memory_reads_and_seeks_as_on_disk() {
        let path = std::env::temp_dir().join(format!("sonkore-prefetch-{}", std::process::id()));
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let mut m = Prefetch::start(File::open(&path).unwrap(), bytes.len() as u64);
        let mut head = [0u8; 16];
        m.read_exact(&mut head).unwrap();
        assert_eq!(head, bytes[..16]);
        // Past what the first chunk holds, and from the end.
        assert_eq!(m.seek(SeekFrom::Start(2_500_000)).unwrap(), 2_500_000);
        m.read_exact(&mut head).unwrap();
        assert_eq!(head, bytes[2_500_000..2_500_016]);
        m.seek(SeekFrom::End(-4)).unwrap();
        let mut tail = Vec::new();
        m.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, bytes[bytes.len() - 4..]);
        let _ = std::fs::remove_file(&path);
    }
}
