//! `.dtshd` files: chunks around the stream, most of them about it.

/// What the file says before the stream.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct File {
    /// Where the stream starts, and its bytes. A length of 0 is unknown: to
    /// the end of the file.
    pub start: u64,
    pub len: u64,
    pub rate: Option<u32>,
    /// Packets in the stream.
    pub packets: Option<u32>,
    /// Frames of sound in each.
    pub frame: Option<u32>,
    /// Frames of the sound that was encoded.
    pub frames: Option<u64>,
    /// Frames the encoder put before it.
    pub delay: Option<u32>,
}

/// Every `.dtshd` file starts with this.
pub const MAGIC: &[u8; 8] = b"DTSHDHDR";

/// Reads the chunks before the stream. `head` is the beginning of the file: a
/// megabyte is plenty. `None`: not such a file, or the stream does not start
/// within `head`.
pub fn parse(head: &[u8]) -> Option<File> {
    if !head.starts_with(MAGIC) {
        return None;
    }
    let mut file = File::default();
    let mut at = 0usize;
    loop {
        let (tag, rest) = head.get(at..)?.split_first_chunk::<8>()?;
        let len = u64::from_be_bytes(*rest.first_chunk()?);
        at += 16;
        match tag {
            b"STRMDATA" => {
                // The stream may be padded after its last frame.
                return Some(File { start: at as u64, len, ..file });
            }
            b"AUPR-HDR" if len >= 21 => {
                let chunk = head.get(at..at + 21)?;
                let number = |at: usize, len: usize| chunk[at..at + len].iter().fold(0, |v, &b| v << 8 | u64::from(b));
                file.rate = Some(number(3, 3) as u32).filter(|&r| r > 0);
                file.packets = Some(number(6, 4) as u32);
                file.frame = Some(number(10, 2) as u32).filter(|&n| n > 0);
                file.frames = Some(number(12, 5)).filter(|&n| n > 0);
                file.delay = Some(number(19, 2) as u32);
            }
            _ => {}
        }
        at = at.checked_add(usize::try_from(len).ok()?)?;
    }
}
