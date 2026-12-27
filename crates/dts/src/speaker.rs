//! The loudspeakers of the format, and the order of the output's channels.
//! A set of them is a number with a bit for each.

pub const C: usize = 0;
pub const L: usize = 1;
pub const R: usize = 2;
pub const LS: usize = 3;
pub const RS: usize = 4;
pub const LFE: usize = 5;
pub const CS: usize = 6;
pub const LSS: usize = 9;
pub const RSS: usize = 10;
/// Highest one there is, plus one.
pub const COUNT: usize = 32;

pub const STEREO: u32 = 1 << L | 1 << R;

/// The loudspeakers of the core's channels, by their arrangement.
pub const CORE: [&[usize]; 10] = [
    &[C],
    &[L, R],
    &[L, R],
    &[L, R],
    &[L, R],
    &[C, L, R],
    &[L, R, CS],
    &[C, L, R, CS],
    &[L, R, LS, RS],
    &[C, L, R, LS, RS],
];

pub fn set(speakers: &[usize]) -> u32 {
    speakers.iter().fold(0, |set, s| set | 1 << s)
}

/// Channels of a set given by pairs: some of its bits are two loudspeakers.
pub fn count_pairs(set: u32) -> u32 {
    (set & 0xffff | (set & 0xae66) << 16).count_ones()
}

/// The channel of a WAV file (the bit in its mask) for each loudspeaker.
#[rustfmt::skip]
const WAV: [u8; 28] = [
    2, 0, 1, 9, 10, 3, 8, 4, 5, 9, 10, 6, 7, 12, 13, 14, 3, 6, 7, 11, 12, 14, 16, 15, 17, 8, 4, 5,
];

/// The loudspeakers of `set` in the order of the output. Of two that would be
/// the same channel of a file, the first stays.
pub fn order(set: u32) -> Vec<usize> {
    places(set).into_iter().flatten().collect()
}

/// The loudspeaker at each bit of a WAV's mask.
pub fn places(set: u32) -> [Option<usize>; 18] {
    const WIDE: u32 = STEREO | 1 << C | 1 << LS | 1 << RS | 1 << 17 | 1 << 18;
    const SURROUND: u32 = 1 << LS | 1 << RS | 1 << LSS | 1 << RSS;
    let mut places = [None; 18];
    for (speaker, &place) in WAV.iter().enumerate().filter(|(s, _)| set >> s & 1 != 0) {
        // With a pair at the sides of the front one, the surround channels
        // are the ones behind.
        let place = match speaker {
            // And the same with others at the sides of who listens.
            LS | RS if set & (SURROUND | 0b11 << 7) == SURROUND => speaker + 1,
            LS | RS if set & !(1 << LFE) == WIDE => speaker + 1,
            17 | 18 if set & !(1 << LFE) == WIDE => speaker - 8,
            _ => usize::from(place),
        };
        places[place].get_or_insert(speaker);
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_order() {
        assert_eq!(order(1 << C), [C]);
        assert_eq!(order(set(&[C, L, R, LS, RS, LFE])), [L, R, C, LFE, LS, RS]);
        assert_eq!(order(set(&[C, L, R, LS, RS, LFE, CS])), [L, R, C, LFE, CS, LS, RS]);
        assert_eq!(order(set(&[C, L, R, LS, RS, LFE, 7, 8])), [L, R, C, LFE, 7, 8, LS, RS]);
        assert_eq!(order(set(&[C, L, R, LFE, 7, 8, LSS, RSS])), [L, R, C, LFE, 7, 8, LSS, RSS]);
        assert_eq!(order(set(&[C, L, R, LS, RS, LFE, 17, 18])), [L, R, C, LFE, LS, RS, 17, 18]);
        assert_eq!(order(set(&[C, L, R, LS, RS, LFE, LSS, RSS])), [L, R, C, LFE, LS, RS, LSS, RSS]);
        // The second bass channel has no place of its own.
        assert_eq!(order(set(&[L, R, LFE, 16])), [L, R, LFE]);
        assert_eq!(count_pairs(0b1111), 1 + 2 + 2 + 1);
    }
}
