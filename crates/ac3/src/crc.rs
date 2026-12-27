//! The checksum of a syncframe: CRC-16 with x¹⁶ + x¹⁵ + x² + 1, highest bit
//! first. The words that hold it are chosen so that all of it gives zero.

const POLYNOMIAL: u16 = 0x8005;

/// What each byte adds, by how many more bytes follow it in a group of four.
static STEPS: [[u16; 256]; 4] = {
    let mut steps = [[0; 256]; 4];
    let mut i = 0;
    while i < 256 {
        let mut value = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 0x8000 != 0 { value << 1 ^ POLYNOMIAL } else { value << 1 };
            bit += 1;
        }
        steps[0][i] = value;
        i += 1;
    }
    let mut later = 1;
    while later < 4 {
        let mut i = 0;
        while i < 256 {
            let before = steps[later - 1][i];
            steps[later][i] = before << 8 ^ steps[0][(before >> 8) as usize];
            i += 1;
        }
        later += 1;
    }
    steps
};

/// Goes on from `value`, which is 0 to start.
pub fn crc(value: u16, data: &[u8]) -> u16 {
    let (fours, rest) = data.as_chunks::<4>();
    let value = fours.iter().fold(value, |v, [a, b, c, d]| {
        let [high, low] = v.to_be_bytes();
        STEPS[3][usize::from(a ^ high)]
            ^ STEPS[2][usize::from(b ^ low)]
            ^ STEPS[1][usize::from(*c)]
            ^ STEPS[0][usize::from(*d)]
    });
    rest.iter().fold(value, |v, byte| v << 8 ^ STEPS[0][usize::from((v >> 8) as u8 ^ byte)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_the_same_bit_by_bit() {
        let data: Vec<u8> = (0..103u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        for len in [0, 1, 2, 3, 4, 5, 64, 103] {
            let slow = data[..len].iter().fold(0u16, |v, byte| {
                (0..8).fold(v ^ u16::from(*byte) << 8, |v, _| if v >> 15 != 0 { v << 1 ^ POLYNOMIAL } else { v << 1 })
            });
            assert_eq!(crc(0, &data[..len]), slow, "{len} bytes");
        }
    }
}
