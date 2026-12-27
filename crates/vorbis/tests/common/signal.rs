//! Sound to encode: tones, noise and blows, different in each channel and
//! the same each time.

use std::f64::consts::TAU;

/// The next of a series of numbers that look random.
pub fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state >> 8
}

/// Interleaved, up to about ±0.6.
pub fn signal(rate: u32, channels: usize, frames: usize) -> Vec<f64> {
    let rate = f64::from(rate);
    let mut state = 0x9E37_79B9_7F4A_7C15;
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let t = i as f64 / rate;
        // It goes up from 100 Hz to 0.4 of the rate, over and over.
        let sweep = (t % 2.0) / 2.0;
        let span = (0.4 * rate / 100.0).ln();
        let sweep = 0.15 * (TAU * 100.0 * 2.0 / span * ((sweep * span).exp() - 1.0)).sin();
        let blow = (-(t % 0.37) * 90.0).exp();
        let noise = |state: &mut u64| random(state) as f64 / (1u64 << 55) as f64 - 1.0;
        let shared = noise(&mut state);
        for ch in 0..channels {
            let own = noise(&mut state);
            let tone = (TAU * 220.0 * (1.0 + 0.5 * ch as f64) * t).sin();
            let side = if ch % 2 == 0 { 1.0 } else { 0.6 };
            out.push(side * (sweep + 0.25 * blow * (0.7 * shared + 0.3 * own)) + 0.12 * tone + 0.004 * own);
        }
    }
    out
}

/// A WAV file of 32-bit floats.
pub fn wav(rate: u32, channels: usize, sound: &[f64]) -> Vec<u8> {
    let len = 4 * sound.len() as u32;
    let frame = 4 * channels as u16;
    let mut file = Vec::with_capacity(44 + 4 * sound.len());
    file.extend(b"RIFF");
    file.extend((36 + len).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(3u16.to_le_bytes());
    file.extend((channels as u16).to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend((rate * u32::from(frame)).to_le_bytes());
    file.extend(frame.to_le_bytes());
    file.extend(32u16.to_le_bytes());
    file.extend(b"data");
    file.extend(len.to_le_bytes());
    file.extend(sound.iter().flat_map(|&x| (x as f32).to_le_bytes()));
    file
}
