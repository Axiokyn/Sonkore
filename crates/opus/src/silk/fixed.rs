//! The integer arithmetic that the parameters of the speech model are defined
//! with (RFC 6716, section 4.2.7): the filters must be the same ones that the
//! encoder worked with.

/// `a` times the low 16 bits of `b`, over 65536.
pub fn mul16(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i16 as i64) >> 16) as i32
}

/// `a` times `b`, over 65536.
pub fn mul32(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) >> 16) as i32
}

/// The high half of `a` times `b`.
pub fn mul_top(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) >> 32) as i32
}

/// Over 2^`by`, to the nearest.
pub fn round(a: i32, by: u32) -> i32 {
    ((a >> (by - 1)).wrapping_add(1)) >> 1
}

pub fn round_long(a: i64, by: u32) -> i64 {
    ((a >> (by - 1)) + 1) >> 1
}

/// 2^`bits` over a positive `b`, near enough: the format says how near.
pub fn inverse(b: i32, bits: i32) -> i32 {
    let room = b.leading_zeros() as i32 - 1;
    let high = b << room;
    let rough = (i32::MAX >> 2) / (high >> 16);
    let error = ((1 << 29) - mul16(high, rough)) << 3;
    let result = (rough << 16).wrapping_add(mul32(error, rough));
    shift(result, 61 - room - bits)
}

/// `a` times 65536 over `b`, near enough.
pub fn ratio(a: i32, b: i32) -> i32 {
    let (room_a, room_b) = (a.leading_zeros() as i32 - 1, b.leading_zeros() as i32 - 1);
    let (a, b) = (a << room_a, b << room_b);
    let inverse = (i32::MAX >> 2) / (b >> 16);
    let rough = mul16(a, inverse);
    let left = a.wrapping_sub(mul_top(b, rough) << 3);
    let result = rough.wrapping_add(mul16(left, inverse));
    shift(result, 13 + room_a - room_b)
}

/// To the right, or to the left if it is negative, without going round.
fn shift(x: i32, by: i32) -> i32 {
    match by {
        ..=0 => ((x as i64) << (-by).min(31)).clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        1..=31 => x >> by,
        _ => 0,
    }
}

/// The square root, near enough.
pub fn root(x: i32) -> i32 {
    if x <= 0 {
        return 0;
    }
    let zeros = x.leading_zeros();
    let fraction = (x as u32).rotate_right(24u32.wrapping_sub(zeros) & 31) as i32 & 127;
    let start = if zeros & 1 == 1 { 32768 } else { 46214 };
    let y = start >> (zeros >> 1);
    y + mul16(y, 213 * fraction)
}

/// 2^(`log` / 128), near enough.
pub fn power(log: i32) -> i32 {
    if log < 0 {
        return 0;
    }
    let whole = 1 << (log >> 7);
    let fraction = log & 127;
    let curve = fraction + mul16(fraction * (128 - fraction), -174);
    if log < 2048 { whole + (whole * curve >> 7) } else { whole + (whole >> 7) * curve }
}
