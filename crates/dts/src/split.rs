//! A stream as it is in a file, apart into packets.

use std::ops::Range;

use crate::header::Header;

/// The packets of a stream: each core frame with the extension substream
/// after it. What is not DTS between them (as the padding of the ones made
/// for compact discs) is passed over; a last one that is cut does not come,
/// or only as its core.
pub fn packets(data: &[u8]) -> impl Iterator<Item = Range<usize>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let rest = data.get(at..).filter(|rest| rest.len() >= 16)?;
            // Only what may be the first byte of a header is worth a look.
            let Some(head) = Header::parse_short(rest) else {
                at += 1;
                continue;
            };
            let start = at;
            let mut end = start + head.len;
            if !head.extension {
                let next = start + head.len.next_multiple_of(4);
                if let Some(extension) = data.get(next..).and_then(Header::parse_short).filter(|h| h.extension)
                    && next + extension.len <= data.len()
                {
                    end = next + extension.len;
                }
            }
            if end > data.len() {
                return None;
            }
            at = end;
            return Some(start..end);
        }
    })
}
