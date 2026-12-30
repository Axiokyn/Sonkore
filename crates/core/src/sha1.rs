//! SHA-1 (RFC 3174), for the names of the covers kept on disk: it only has to
//! give the same ones as always, not to keep anything safe.

/// The digest of `data`, as 40 hexadecimal figures.
pub fn hex(data: &[u8]) -> String {
    digest(data).iter().map(|w| format!("{w:08x}")).collect()
}

fn digest(data: &[u8]) -> [u32; 5] {
    let mut state = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let (blocks, rest) = data.as_chunks::<64>();
    blocks.iter().for_each(|b| mix(&mut state, b));
    // The end: a bit, zeros and how many bits there were.
    let mut end = [0; 128];
    end[..rest.len()].copy_from_slice(rest);
    end[rest.len()] = 0x80;
    let long = if rest.len() < 56 { 64 } else { 128 };
    end[long - 8..long].copy_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    end[..long].as_chunks::<64>().0.iter().for_each(|b| mix(&mut state, b));
    state
}

fn mix(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0; 80];
    for (w, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *w = u32::from_be_bytes(*b);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, w) in w.iter().enumerate() {
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), 0x5A827999),
            1 => (b ^ c ^ d, 0x6ED9EBA1),
            2 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
            _ => (b ^ c ^ d, 0xCA62C1D6u32),
        };
        let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_digests() {
        assert_eq!(hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let two = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(hex(two), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(hex(&[b'a'; 1_000_000]), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    /// Around where the end does not fit in the last block.
    #[test]
    fn every_length_near_a_block() {
        let all: String = (50..70).map(|n| hex(&vec![b'x'; n])).collect();
        assert_eq!(hex(all.as_bytes()), EXPECTED);
    }
    const EXPECTED: &str = "387e177f3b782f086ae08f2d20a68f80bd2e5a50";
}
