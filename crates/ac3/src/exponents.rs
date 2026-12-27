//! Exponents: how many times each coefficient was doubled before coding it.

use crate::Error;
use crate::bits::Bits;

/// What each code of 7 bits adds to the three exponents it is for.
static STEPS: [[i8; 3]; 125] = {
    let mut steps = [[0; 3]; 125];
    let mut i = 0;
    while i < 125 {
        steps[i] = [i as i8 / 25 - 2, i as i8 % 25 / 5 - 2, i as i8 % 5 - 2];
        i += 1;
    }
    steps
};

/// Reads the exponents of `groups` codes into the start of `out`, each one
/// for 1, 2 or 4 coefficients (`strategy` 1, 2 or 3).
pub fn read(bits: &mut Bits, first: u8, groups: usize, strategy: u8, out: &mut [u8]) -> Result<(), Error> {
    const WRONG: Error = Error::Invalid("an impossible exponent");
    let each = 1 << (strategy - 1);
    let mut value = first as i8;
    for places in out.chunks_exact_mut(3 * each).take(groups) {
        let steps = STEPS.get(bits.get(7) as usize).ok_or(WRONG)?;
        for (places, step) in places.chunks_exact_mut(each).zip(steps) {
            value += step;
            if !(0..=24).contains(&value) {
                return Err(WRONG);
            }
            places.fill(value as u8);
        }
    }
    Ok(())
}
