//! Mantissas: the coefficients, between -1 and 1 before their exponents.

use crate::Error;
use crate::bits::Bits;
use crate::noise::Noise;
use crate::tables::HEBAP_BITS;
use crate::vectors;

/// How far the noise in place of a coefficient without bits goes, of ±1: what
/// the standard calls the optimum.
const NOISE: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Value of step `i` of a quantiser with `levels` of them evenly spread.
const fn level(i: usize, levels: usize) -> f64 {
    (2 * i as i32 - (levels as i32 - 1)) as f64 / levels as f64
}

/// The values of the codes that hold three.
const fn threes<const N: usize>(levels: usize) -> [[f64; 3]; N] {
    let mut table = [[0.0; 3]; N];
    let mut i = 0;
    while i < N {
        table[i] =
            [level(i / (levels * levels), levels), level(i / levels % levels, levels), level(i % levels, levels)];
        i += 1;
    }
    table
}

static THREE_OF_3: [[f64; 3]; 27] = threes(3);
static THREE_OF_5: [[f64; 3]; 125] = threes(5);

/// 2^-n, for n up to 1000.
#[inline(always)]
pub fn halves(n: u32) -> f64 {
    f64::from_bits(u64::from(1023 - n) << 52)
}

const WRONG: Error = Error::Invalid("an impossible mantissa");

/// Values already read with the first one of their group, the next one last.
/// Groups go on from a channel to the next, within a block.
#[derive(Default)]
pub struct Groups {
    of_3: ([f64; 2], usize),
    of_5: ([f64; 2], usize),
    of_11: Option<f64>,
}

/// The next value of a quantiser whose codes hold three.
#[inline(always)]
fn grouped(bits: &mut Bits, len: u32, table: &[[f64; 3]], kept: &mut ([f64; 2], usize)) -> Result<f64, Error> {
    let (values, count) = kept;
    if *count == 0 {
        let [first, second, third] = *table.get(bits.get(len) as usize).ok_or(WRONG)?;
        *kept = ([third, second], 2);
        return Ok(first);
    }
    *count -= 1;
    Ok(values[*count & 1])
}

/// A number in two's complement of `n` bits, from 1 to 32.
#[inline(always)]
fn signed(bits: &mut Bits, n: u32) -> i32 {
    let value = bits.peek().cast_signed() >> (32 - n);
    bits.skip(n);
    value
}

/// Reads a block's coefficients of a channel. Without `noise`, those without
/// bits are zero.
pub fn read(
    bits: &mut Bits,
    groups: &mut Groups,
    pointers: &[u8],
    exponents: &[u8],
    mut noise: Option<&mut Noise>,
    out: &mut [f64],
) -> Result<(), Error> {
    for ((x, pointer), e) in out.iter_mut().zip(pointers).zip(exponents) {
        let exponent = u32::from(*e);
        let value = match pointer {
            0 => match &mut noise {
                Some(noise) => noise.next() * NOISE,
                None => 0.0,
            },
            1 => grouped(bits, 5, &THREE_OF_3, &mut groups.of_3)?,
            2 => grouped(bits, 7, &THREE_OF_5, &mut groups.of_5)?,
            3 => match bits.get(3) as usize {
                code @ ..7 => level(code, 7),
                _ => return Err(WRONG),
            },
            4 => match groups.of_11.take() {
                Some(value) => value,
                None => {
                    let code = bits.get(7) as usize;
                    if code > 120 {
                        return Err(WRONG);
                    }
                    groups.of_11 = Some(level(code % 11, 11));
                    level(code / 11, 11)
                }
            },
            5 => match bits.get(4) as usize {
                code @ ..15 => level(code, 15),
                _ => return Err(WRONG),
            },
            _ => {
                // 5 to 12 bits, 14 and 16.
                let pointer = u32::from(*pointer);
                let len = if pointer < 14 { pointer - 1 } else { pointer * 2 - 14 };
                *x = f64::from(signed(bits, len)) * halves(len - 1 + exponent);
                continue;
            }
        };
        *x = value * halves(exponent);
    }
    Ok(())
}

/// How much louder than [`NOISE`] the noise has to be. Under the adaptive
/// hybrid transform it belongs in the six values of a coefficient before they
/// are transformed, and what comes out has the power of the six. Half the
/// range there: the standard accepts it, Nero's decoder and FFmpeg do it, and
/// it is already more than what coefficients with a few bits have.
pub fn noise_level(hybrid: bool) -> f64 {
    if hybrid { 3f64.sqrt() } else { 1.0 }
}

/// Noise where there are no bits, as loud as the exponents say.
pub fn fill(noise: &mut Noise, pointers: &[u8], exponents: &[u8], mut place: impl FnMut(usize, f64)) {
    for (i, (_, e)) in pointers.iter().zip(exponents).enumerate().filter(|(_, (p, _))| **p == 0) {
        place(i, noise.next() * NOISE * halves(u32::from(*e)));
    }
}

/// The six blocks of a channel under the adaptive hybrid transform, where
/// each coefficient's six values are transformed once more.
pub type Six = [[f64; 256]; 6];

/// Reads all of them, from the first block. Coefficients without bits are
/// left at zero.
pub fn hybrid(
    bits: &mut Bits,
    pointers: &[u8; 256],
    exponents: &[u8; 256],
    (start, end): (usize, usize),
    out: &mut Six,
) -> Result<(), Error> {
    let mode = bits.get(2);
    let adaptive = match mode {
        0 => 0..0,
        1 => 8..12,
        _ => 8..17,
    };
    // How much the small values of each coefficient were amplified: 2^n.
    let mut gains = [0; 256];
    let mut group = [0; 3];
    let mut count = 0;
    for (gain, _) in gains[start..end].iter_mut().zip(&pointers[start..end]).filter(|(_, p)| adaptive.contains(*p)) {
        if mode < 3 {
            *gain = bits.get(1) * mode;
            continue;
        }
        if count % 3 == 0 {
            let code = bits.get(5);
            if code > 26 {
                return Err(Error::Invalid("an impossible gain"));
            }
            group = [code / 9, code / 3 % 3, code % 3];
        }
        *gain = group[count % 3];
        count += 1;
    }
    for bin in start..end {
        let pointer = pointers[bin];
        let len = u32::from(HEBAP_BITS[usize::from(pointer).min(HEBAP_BITS.len() - 1)]);
        let mut six = [0.0; 6];
        match pointer {
            0 => {}
            1..8 => {
                let code = bits.get(len) as usize;
                let vector = match pointer {
                    1 => vectors::VECTORS_1.get(code),
                    2 => vectors::VECTORS_2.get(code),
                    3 => vectors::VECTORS_3.get(code),
                    4 => vectors::VECTORS_4.get(code),
                    5 => vectors::VECTORS_5.get(code),
                    6 => vectors::VECTORS_6.get(code),
                    _ => vectors::VECTORS_7.get(code),
                };
                six = vector.ok_or(WRONG)?.map(|v| f64::from(v) / 32768.0);
            }
            _ => six.iter_mut().for_each(|x| *x = adapted(bits, len, gains[bin])),
        }
        let scale = halves(u32::from(exponents[bin]));
        for (block, x) in out.iter_mut().zip(turn(six)) {
            block[bin] = x * scale;
        }
    }
    Ok(())
}

/// A value of a quantiser of `len` bits: it has fewer when small, if its
/// coefficient was amplified. The standard gives the steps, and constants of
/// 16 bits to get near them; these are the steps.
fn adapted(bits: &mut Bits, len: u32, gain: u32) -> f64 {
    if gain == 0 {
        return 2.0 * f64::from(signed(bits, len)) / f64::from((1 << len) - 1);
    }
    let small = len - gain;
    let code = signed(bits, small);
    if code != -1 << (small - 1) {
        return f64::from(code) * halves(len - 1);
    }
    // The lowest code says that it is a large one, which follows: from half
    // or a quarter up.
    let (large, least, step) = if gain == 1 {
        (len - 1, 0.5, 1.0 / f64::from((1 << (len - 1)) - 1))
    } else {
        (len, 0.25, 1.5 / f64::from((1 << len) - 1))
    };
    let code = signed(bits, large);
    if code >= 0 { least + f64::from(code) * step } else { f64::from(code + 1) * step - least }
}

/// The inverse transform of six: x0 + √2 Σ xj cos(j(2m + 1)π/12).
fn turn([x0, x1, x2, x3, x4, x5]: [f64; 6]) -> [f64; 6] {
    // √2 cos(π/6) and √2 cos(5π/12).
    const A: f64 = 1.224_744_871_391_589;
    const B: f64 = 0.366_025_403_784_438_65;
    let (a, b, c) = (x2 * A, x4 * std::f64::consts::SQRT_2, (x1 + x5) * B);
    let middle = x0 + b / 2.0;
    let even = [middle + a, x0 - b, middle - a];
    let odd = [c + x1 + x3, x1 - x3 - x5, c + x5 - x3];
    [even[0] + odd[0], even[1] + odd[1], even[2] + odd[2], even[2] - odd[2], even[1] - odd[1], even[0] - odd[0]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_turn_as_the_formula_says() {
        let x = [0.3, -0.7, 0.11, 0.9, -0.45, 0.2];
        for (m, y) in turn(x).into_iter().enumerate() {
            let angle = |j: usize| (j * (2 * m + 1)) as f64 * std::f64::consts::PI / 12.0;
            let sum: f64 = (1..6).map(|j| x[j] * angle(j).cos()).sum();
            assert!((y - x[0] - sum * std::f64::consts::SQRT_2).abs() < 1e-15);
        }
    }

    /// Table E.2.6 of the standard, in 1/32768: the steps have to be those of
    /// its constants.
    #[test]
    fn steps_are_those_of_the_standard() {
        let near = |x: f64, y: f64| assert!((x - y).abs() < 2.0 / 32768.0, "{x} is not {y}");
        for (len, a, b, c, d) in [
            (3, 0xd555u16, 0xeaabu16, 0xedb7u16, 0xfb6eu16),
            (4, 0xc925, 0xd249, 0xe666, 0xeccd),
            (7, 0xc104, 0xc208, 0xe0c2, 0xe183),
            (11, 0xc010, 0xc020, 0xe00c, 0xe018),
        ] {
            let constant = |x: u16| f64::from(x.cast_signed()) / 32768.0;
            for (gain, large, a, least, b) in [(1, len - 1, a, 0.5, b), (2, len, c, 0.25, d)] {
                let small = len - gain;
                for code in [0, 1, (1 << large) - 1, 1 << (large - 1)] {
                    let word = (1u32 << (small - 1)) << large | code;
                    let data = (word << (32 - small - large)).to_be_bytes();
                    let x = f64::from((code << (32 - large)).cast_signed()) / f64::from(1u32 << 31);
                    let expected = x + constant(a) * x + if x >= 0.0 { least } else { constant(b) };
                    near(adapted(&mut Bits::new(&data), len, gain), expected);
                }
            }
        }
    }
}
