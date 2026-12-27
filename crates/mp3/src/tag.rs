use crate::Header;

/// What the first frame of many files of layer III says of the whole file,
/// instead of having sound: Xing or Info (LAME and most others) and VBRI
/// (Fraunhofer). It is not to be played, and the file's length doesn't count it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    /// How many frames of MPEG audio there are after this one.
    pub frames: Option<u64>,
    /// Bytes from the start of this frame to the end of the last one.
    pub bytes: Option<u64>,
    pub toc: Option<Toc>,
    /// From 0 (best) to 100.
    pub quality: Option<u32>,
    /// The program that made it, as it says ("LAME3.100").
    pub encoder: Option<String>,
    /// Samples per channel before the sound, that the encoder added. The
    /// decoder adds `Decoder::DELAY` more.
    pub delay: Option<u32>,
    /// Samples after it, up to the end of the last frame. `Decoder::DELAY` of
    /// them don't come out: they are the ones that are late.
    pub padding: Option<u32>,
}

/// Where each part of the file is.
#[derive(Clone, Debug, PartialEq)]
pub enum Toc {
    /// For each hundredth of the time, which 256th of the bytes.
    Hundredths([u8; 100]),
    /// The bytes of each piece of so many frames, from the end of this frame.
    Pieces { frames: u32, bytes: Vec<u32> },
}

impl Tag {
    /// None if the frame is an ordinary one.
    pub fn parse(frame: &[u8]) -> Option<Tag> {
        let header = Header::parse(frame).filter(|header| header.layer == 3)?;
        // After the side information; with a checksum, some encoders put it
        // two bytes further and others don't.
        let start = 4 + header.side_len();
        [start, start + 2].into_iter().find_map(|at| Tag::xing(frame, at)).or_else(|| Tag::vbri(frame))
    }

    fn xing(frame: &[u8], start: usize) -> Option<Tag> {
        let mut rest = frame.get(start..)?;
        if !matches!(take(&mut rest)?, b"Xing" | b"Info") {
            return None;
        }
        let mut tag = Tag::default();
        let mut number = |has: bool| if has { Some(u32::from_be_bytes(*take(&mut rest)?)) } else { None };
        let has = number(true)?;
        tag.frames = number(has & 1 != 0).map(u64::from);
        tag.bytes = number(has & 2 != 0).map(u64::from);
        if has & 4 != 0 {
            tag.toc = take(&mut rest).map(|toc| Toc::Hundredths(*toc));
        }
        if has & 8 != 0 {
            tag.quality = take(&mut rest).map(|n| u32::from_be_bytes(*n));
        }
        // LAME's part. FFmpeg writes it too; what others leave there may be
        // anything, unless the checksum says that it is this.
        let crc_at = frame.len() - rest.len() + 34;
        let right = || {
            let sum = frame.get(crc_at..crc_at + 2)?;
            Some(crc16_reflected(&frame[..crc_at]) == u16::from_be_bytes([sum[0], sum[1]]))
        };
        let known = [b"LAME", b"Lavf", b"Lavc"].iter().any(|name| rest.starts_with(*name));
        if known || right() == Some(true) {
            let name: Vec<u8> =
                rest.iter().take(9).copied().take_while(|c| c.is_ascii_graphic() || *c == b' ').collect();
            tag.encoder = String::from_utf8(name).ok().map(|name| name.trim_end().to_owned()).filter(|n| !n.is_empty());
            if let Some(&[a, b, c]) = rest.get(21..).and_then(|rest| rest.first_chunk::<3>()) {
                tag.delay = Some(u32::from(a) << 4 | u32::from(b) >> 4);
                tag.padding = Some(u32::from(b & 15) << 8 | u32::from(c));
            }
        }
        Some(tag)
    }

    fn vbri(frame: &[u8]) -> Option<Tag> {
        // Always as if it were MPEG 1 in stereo.
        let mut rest = frame.get(36..)?;
        if take(&mut rest)? != b"VBRI" {
            return None;
        }
        let short = |rest: &mut &[u8]| take(rest).map(|n| u16::from_be_bytes(*n));
        let long = |rest: &mut &[u8]| take(rest).map(|n| u32::from_be_bytes(*n));
        let _version = short(&mut rest)?;
        let _delay = short(&mut rest)?;
        let quality = short(&mut rest)?;
        let bytes = long(&mut rest)?;
        let frames = long(&mut rest)?;
        let mut tag = Tag {
            frames: Some(frames.into()),
            bytes: Some(bytes.into()),
            quality: Some(quality.into()),
            ..Tag::default()
        };
        let mut pieces = || {
            let count = short(&mut rest)?;
            let scale = u32::from(short(&mut rest)?);
            let size = usize::from(short(&mut rest)?);
            let frames = short(&mut rest)?;
            let table = rest.get(..usize::from(count) * size)?;
            if !(1..=4).contains(&size) || frames == 0 {
                return None;
            }
            let bytes = table
                .chunks_exact(size)
                .map(|entry| entry.iter().fold(0u32, |n, &byte| n << 8 | u32::from(byte)).saturating_mul(scale));
            Some(Toc::Pieces { frames: frames.into(), bytes: bytes.collect() })
        };
        tag.toc = pieces();
        Some(tag)
    }

    /// About where in the file frame `frame` is (this one doesn't count), in
    /// bytes from the start of this one, whose length is `len`. None if the
    /// tag doesn't say.
    pub fn place(&self, frame: u64, len: usize) -> Option<u64> {
        let frames = self.frames.filter(|&frames| frames > 0)?;
        let frame = frame.min(frames);
        match self.toc.as_ref()? {
            Toc::Hundredths(toc) => {
                let bytes = self.bytes?;
                let at = 100.0 * frame as f64 / frames as f64;
                let point = |i: usize| toc.get(i).map_or(256.0, |&p| f64::from(p));
                let i = at as usize;
                let part = point(i) + (point(i + 1) - point(i)) * at.fract();
                Some(((part / 256.0 * bytes as f64) as u64).max(len as u64))
            }
            Toc::Pieces { frames, bytes } => {
                let (whole, rest) = (frame / u64::from(*frames), frame % u64::from(*frames));
                let whole = usize::try_from(whole).ok()?;
                let before: u64 = bytes.iter().take(whole).map(|&b| u64::from(b)).sum();
                let part = bytes.get(whole).map_or(0, |&b| u64::from(b) * rest / u64::from(*frames));
                Some(len as u64 + before + part)
            }
        }
    }
}

fn take<'a, const N: usize>(rest: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (first, others) = rest.split_first_chunk::<N>()?;
    *rest = others;
    Some(first)
}

/// The checksum of LAME's tag: the same polynomial as the frames', from the
/// lowest bit and starting from zero.
fn crc16_reflected(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte), |crc, _| crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 })
    })
}
