use sonkore_mp3::{Decoder, Error, Header};

/// Where the sound starts: after an ID3v2 tag, if there is one.
fn start(file: &[u8]) -> usize {
    match file.first_chunk::<10>() {
        Some([b'I', b'D', b'3', _, _, _, a, b, c, d]) => {
            10 + [a, b, c, d].iter().fold(0, |len, &&byte| len << 7 | usize::from(byte & 127))
        }
        _ => 0,
    }
}

/// Where it ends: before an ID3v1 tag and an APE one, if there are.
fn end(file: &[u8]) -> usize {
    let mut end = file.len();
    if end >= 128 && file[end - 128..].starts_with(b"TAG") {
        end -= 128;
    }
    if end >= 32 && file[end - 32..].starts_with(b"APETAGEX") {
        let len = u32::from_le_bytes(*file[end - 20..].first_chunk().unwrap()) as usize;
        end = end.saturating_sub(len);
        if end >= 32 && file[end - 32..].starts_with(b"APETAGEX") {
            end -= 32;
        }
    }
    end
}

/// Whether two headers can be of the same file.
fn alike(a: &Header, b: &Header) -> bool {
    a.layer == b.layer && a.version == b.version && a.rate == b.rate && a.bitrate.is_none() == b.bitrate.is_none()
}

/// The frames of a file, one after the other: only as clever as the tests
/// need.
pub fn split(file: &[u8]) -> Vec<&[u8]> {
    let file = &file[..end(file)];
    let mut frames = Vec::new();
    let mut at = start(file);
    // Of the free format: the last header and its frames' length without padding.
    let mut free: Option<(Header, usize)> = None;
    while at + 4 <= file.len() {
        let next = |at: usize| file.get(at..).and_then(Header::parse);
        let Some(header) = next(at) else {
            at += 1;
            continue;
        };
        let len = match header.len {
            Some(len) => len,
            None => {
                let known = free.filter(|(other, _)| alike(&header, other)).map(|(_, base)| base);
                let base = known.unwrap_or_else(|| {
                    let next = (at + 24..file.len()).find(|&to| next(to).is_some_and(|other| alike(&header, &other)));
                    next.unwrap_or(file.len()) - at - header.padding
                });
                free = Some((header, base));
                base + header.padding
            }
        };
        // Lost: only a header that another follows is one.
        let end = at + len;
        if frames.is_empty() && end + 4 <= file.len() && !next(end).is_some_and(|other| alike(&header, &other)) {
            at += 1;
            continue;
        }
        frames.push(&file[at..end.min(file.len())]);
        at = end;
    }
    frames
}

/// Everything, with silence in place of the frames that don't decode, and
/// how many they were.
pub fn decode(frames: &[&[u8]]) -> (Vec<f64>, Vec<(usize, Error)>) {
    let (mut decoder, mut out, mut errors) = (Decoder::new(), Vec::new(), Vec::new());
    for (i, frame) in frames.iter().enumerate() {
        if let Err(e) = decoder.decode(frame, &mut out) {
            errors.push((i, e));
            let header = Header::parse(frame).unwrap();
            out.resize(out.len() + header.frames * header.channels, 0.0);
        }
    }
    (out, errors)
}
