//! The noise that stands for what the encoder left out.
//!
//! The formats only say how loud it is. Here it comes from the packet itself
//! and not from what was decoded before, so that a packet sounds the same
//! wherever the decoding started.

/// Uniform noise between -1 and 1.
pub struct Noise {
    state: u64,
    /// The noise FFmpeg makes, that goes on from frame to frame, to compare
    /// with it: a table, and the place in it.
    table: Vec<f64>,
    at: usize,
}

impl Noise {
    pub const NEW: Noise = Noise { state: 0, table: Vec::new(), at: 0 };

    /// A number for the bytes of a packet.
    pub fn mark(packet: &[u8]) -> u64 {
        let (words, rest) = packet.as_chunks::<8>();
        let mixed = words.iter().fold(packet.len() as u64, |mixed, word| {
            (mixed ^ u64::from_le_bytes(*word)).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)
        });
        rest.iter().fold(mixed, |mixed, &byte| (mixed ^ u64::from(byte)).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    /// Starts the noise of a frame, which only depends on these two.
    pub fn start(&mut self, mark: u64, frame: usize) {
        self.state = mark.wrapping_add((frame as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
    }

    pub fn like_ffmpeg(&mut self) {
        let mut seed = 1u32;
        self.table = std::iter::repeat_with(|| {
            seed = seed.wrapping_mul(314159).wrapping_add(1);
            f64::from(seed as i32) / (1u64 << 31) as f64
        })
        .take(8192)
        .collect();
    }

    #[inline(always)]
    pub fn next(&mut self) -> f64 {
        if let Some(&value) = self.table.get(self.at) {
            self.at = (self.at + 1) % 8192;
            return value;
        }
        self.state = self.state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
        f64::from((self.state >> 32) as i32) * (1.0 / (1u64 << 31) as f64)
    }
}
