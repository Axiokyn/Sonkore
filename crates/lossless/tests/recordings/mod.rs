//! The recordings the files in `data` were made from: computed with integers
//! only, so they are the same on every machine.

/// A file in `data` and what was recorded in it.
pub struct Recording {
    pub name: &'static str,
    pub bits: u32,
    pub channels: usize,
    pub frames: usize,
    pub float: bool,
}

const fn recording(name: &'static str, bits: u32, channels: usize, frames: usize) -> Recording {
    Recording { name, bits, channels, frames, float: false }
}

const fn float(name: &'static str, channels: usize, frames: usize) -> Recording {
    Recording { name, bits: 32, channels, frames, float: true }
}

pub const RATE: u32 = 44_100;

/// (`long-` files have several blocks of their format, to seek among them.)
pub const RECORDINGS: [Recording; 34] = [
    recording("fast-16.flac", 16, 2, 6000),
    recording("best-16.flac", 16, 2, 6000),
    recording("mono-8.flac", 8, 1, 6000),
    recording("best-24.flac", 24, 2, 4000),
    recording("high-32.flac", 32, 2, 3000),
    recording("six-16.flac", 16, 6, 2000),
    recording("long-16.flac", 16, 1, 160_000),
    recording("fast-16.ape", 16, 2, 6000),
    recording("normal-16.ape", 16, 2, 6000),
    recording("high-16.ape", 16, 2, 6000),
    recording("extra-16.ape", 16, 2, 6000),
    recording("insane-16.ape", 16, 2, 6000),
    recording("mono-8.ape", 8, 1, 6000),
    recording("extra-24.ape", 24, 2, 4000),
    recording("high-32.ape", 32, 2, 3000),
    float("float.ape", 2, 3000),
    recording("six-16.ape", 16, 6, 2000),
    recording("long-16.ape", 16, 1, 160_000),
    recording("normal-16.wv", 16, 2, 6000),
    recording("fast-8.wv", 8, 1, 6000),
    recording("best-24.wv", 24, 2, 4000),
    recording("high-32.wv", 32, 2, 3000),
    float("float.wv", 2, 3000),
    recording("hybrid-16.wv", 16, 2, 6000),
    recording("six-16.wv", 16, 6, 2000),
    recording("long-16.wv", 16, 1, 160_000),
    recording("mono-8.tak", 8, 1, 6000),
    recording("stereo-16.tak", 16, 2, 10_000),
    recording("stereo-24.tak", 24, 2, 6000),
    recording("six-16.tak", 16, 6, 5000),
    recording("long-16.tak", 16, 1, 160_000),
    recording("stereo-16.tta", 16, 2, 6000),
    recording("mono-24.tta", 24, 1, 4000),
    recording("long-16.tta", 16, 1, 160_000),
];

impl Recording {
    /// The samples as they come out of the decoder: s32, left-justified, or
    /// the bits of f32.
    pub fn samples(&self) -> Vec<i32> {
        let mut noise = 0x9E37_79B9u32;
        let mut samples = Vec::with_capacity(self.frames * self.channels);
        let top = i64::from(i32::MAX);
        for i in 0..self.frames as i64 {
            let part = i * 8 / self.frames as i64;
            for channel in 0..self.channels as i64 {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                let noise = i64::from(noise as i32);
                // Two triangle waves, a little apart in each channel.
                let wave = |period: i64| ((i + channel * 11) % period * 4 - period * 2).abs() - period;
                let music = wave(401) * (top / 401 / 2) + wave(37) * (top / 37 / 8);
                let value = match part {
                    _ if self.frames > 100_000 => music / 64 + (noise >> 14),
                    0 | 5 => music + (noise >> 9),
                    1 => noise >> 12,
                    2 => 0,
                    // One channel alone.
                    3 => (music + (noise >> 6)) * i64::from(channel == 0),
                    // As loud as it goes.
                    4 => [top, -top - 1][(i / 25 % 2) as usize],
                    6 => noise,
                    _ => wave(401) * (top / 401 / 2),
                };
                let value = value.clamp(-top - 1, top) as i32;
                samples.push(if self.float {
                    (value as f32 / 2_147_483_648.0).to_bits() as i32
                } else {
                    value >> (32 - self.bits) << (32 - self.bits)
                });
            }
        }
        samples
    }

    pub fn path(&self) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(self.name)
    }

    /// What the encoders were given.
    pub fn wav(&self) -> Vec<u8> {
        let width = self.bits as usize / 8;
        let data: Vec<u8> = self
            .samples()
            .iter()
            .flat_map(|&s| if width == 1 { (s ^ i32::MIN).to_le_bytes() } else { s.to_le_bytes() })
            .enumerate()
            .filter_map(|(i, byte)| (i % 4 >= 4 - width).then_some(byte))
            .collect();
        let frame = self.channels * width;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0");
        wav.extend(if self.float { 3u16 } else { 1 }.to_le_bytes());
        wav.extend((self.channels as u16).to_le_bytes());
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * frame as u32).to_le_bytes());
        wav.extend((frame as u16).to_le_bytes());
        wav.extend((self.bits as u16).to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        wav
    }
}
