//! How many bits each band gets (section 4.3.3). Nothing of this is in the
//! packet but a few corrections: the decoder has to reach the same integers as
//! the encoder.

use super::tables::{ALLOCATION, CAPS, EDGES, LOG_WIDTH, LOG2_EIGHTHS, TRIM};
use super::{BANDS, Span};
use crate::range::Range;

/// The most fine energy bits per band and channel.
pub const MOST_FINE: i32 = 8;

/// Bits are counted here in eighths.
pub struct Allocation {
    /// For the shape of each band.
    pub shape: [i32; BANDS],
    /// Whole bits for the energy of each band and channel.
    pub fine: [i32; BANDS],
    /// Which bands are last to get the leftover bits.
    pub later: [bool; BANDS],
    /// Bands from here on have no shape bits.
    pub coded: usize,
    /// Bands from here on share the shape of both channels.
    pub intensity: usize,
    /// Left and right are coded apart.
    pub dual: bool,
    /// Bits over the caps, to share out while decoding the shapes.
    pub balance: i32,
}

fn width(band: usize) -> i32 {
    (EDGES[band + 1] - EDGES[band]) as i32
}

/// Coefficients per channel from a band to another.
fn spread_over(from: usize, to: usize) -> i32 {
    (EDGES[to] - EDGES[from]) as i32
}

/// The most each band can use.
pub fn caps(span: &Span) -> [i32; BANDS] {
    let channels = span.channels as i32;
    let caps = &CAPS[2 * span.log + span.channels - 1];
    std::array::from_fn(|band| (caps[band] as i32 + 64) * channels * (width(band) << span.log) >> 2)
}

/// Reads the bands the encoder favours, and gives the bits that are left.
pub fn boosts(range: &mut Range, span: &Span, caps: &[i32; BANDS]) -> ([i32; BANDS], i32) {
    let mut boosts = [0; BANDS];
    let mut total = range.len() as i32 * 64;
    let mut log = 6;
    for band in span.bands() {
        let size = span.channels as i32 * width(band) << span.log;
        let step = (size << 3).min(size.max(48));
        let mut this_log = log;
        while range.tell_eighths() + (this_log << 3) < total && boosts[band] < caps[band] {
            if !range.bit(this_log as u32) {
                break;
            }
            boosts[band] += step;
            total -= step;
            this_log = 1;
        }
        if boosts[band] > 0 {
            log = (log - 1).max(2);
        }
    }
    (boosts, total)
}

/// Reads the tilt of the curve.
pub fn trim(range: &mut Range, total: i32) -> i32 {
    if range.tell_eighths() + 48 <= total { range.symbol(&TRIM, 7) as i32 } else { 5 }
}

struct Curve<'a> {
    span: &'a Span,
    caps: &'a [i32; BANDS],
    boosts: &'a [i32; BANDS],
    tilt: [i32; BANDS],
    /// Below this a band gets no shape bits.
    least: [i32; BANDS],
    /// One bit per channel.
    floor: i32,
}

impl Curve<'_> {
    /// What one of the fixed curves gives to a band, before the boosts.
    fn fixed(&self, curve: usize, band: usize) -> i32 {
        let bits = (self.span.channels as i32 * width(band) * ALLOCATION[curve][band] as i32) << self.span.log >> 2;
        if bits > 0 { (bits + self.tilt[band]).max(0) } else { 0 }
    }

    /// Bits used if each band gets what `bits` says: from the top, the bands
    /// below their least get one bit or none until one is above.
    fn total(&self, mut bits: impl FnMut(usize) -> i32) -> i32 {
        let mut sum = 0;
        let mut reached = false;
        for band in self.span.bands().rev() {
            sum += self.granted(bits(band), band, &mut reached);
        }
        sum
    }

    fn granted(&self, bits: i32, band: usize, reached: &mut bool) -> i32 {
        if bits >= self.least[band] || *reached {
            *reached = true;
            bits.min(self.caps[band])
        } else if bits >= self.floor {
            self.floor
        } else {
            0
        }
    }
}

impl Allocation {
    /// `total` is what is left for shapes and fine energy.
    pub fn new(
        range: &mut Range,
        span: &Span,
        caps: &[i32; BANDS],
        boosts: &[i32; BANDS],
        trim: i32,
        total: i32,
    ) -> Allocation {
        let (start, end) = (span.start, span.end);
        let channels = span.channels as i32;
        let log = span.log as i32;
        let mut total = total.max(0);
        // Bits kept to say where the skipped bands start, and how the stereo is.
        let keep_skip = if total >= 8 { 8 } else { 0 };
        total -= keep_skip;
        let (mut keep_intensity, mut keep_dual) = (0, 0);
        if channels == 2 {
            keep_intensity = LOG2_EIGHTHS[end - start];
            if keep_intensity > total {
                keep_intensity = 0;
            } else {
                total -= keep_intensity;
                keep_dual = if total >= 8 { 8 } else { 0 };
                total -= keep_dual;
            }
        }
        let mut curve = Curve { span, caps, boosts, tilt: [0; BANDS], least: [0; BANDS], floor: channels << 3 };
        for band in span.bands() {
            curve.least[band] = curve.floor.max((3 * width(band) << log << 3) >> 4);
            let above = (end - band - 1) as i32;
            curve.tilt[band] = channels * width(band) * (trim - 5 - log) * above * (1 << (log + 3)) >> 6;
            if width(band) << log == 1 {
                curve.tilt[band] -= curve.floor;
            }
        }

        // The highest fixed curve that fits, and then how far to the next one.
        let (mut low, mut high) = (1, ALLOCATION.len() - 1);
        while low <= high {
            let middle = (low + high) / 2;
            if curve.total(|band| curve.fixed(middle, band) + curve.boosts[band]) > total {
                high = middle - 1;
            } else {
                low = middle + 1;
            }
        }
        let (above, below) = (low, low - 1);
        let mut base = [0; BANDS];
        let mut step = [0; BANDS];
        let mut skip_to = start;
        for band in span.bands() {
            base[band] = curve.fixed(below, band) + if below > 0 { boosts[band] } else { 0 };
            let top = above == ALLOCATION.len();
            let next = if top { (caps[band] + curve.tilt[band]).max(0) } else { curve.fixed(above, band) };
            step[band] = (next + boosts[band] - base[band]).max(0);
            if boosts[band] > 0 {
                skip_to = band;
            }
        }
        let (mut low, mut high) = (0, 64);
        for _ in 0..6 {
            let middle = (low + high) / 2;
            if curve.total(|band| base[band] + (middle * step[band] >> 6)) > total {
                high = middle;
            } else {
                low = middle;
            }
        }
        let mut shape = [0; BANDS];
        let mut used = 0;
        let mut reached = false;
        for band in span.bands().rev() {
            shape[band] = curve.granted(base[band] + (low * step[band] >> 6), band, &mut reached);
            used += shape[band];
        }

        // Bands at the top without enough bits are skipped, and theirs shared.
        let mut coded = end;
        loop {
            let band = coded - 1;
            if band <= skip_to {
                total += keep_skip;
                break;
            }
            let left = total - used;
            let all = spread_over(start, coded);
            let each = left / all;
            let rest = (left - all * each - spread_over(start, band)).max(0);
            let mut bits = shape[band] + each * width(band) + rest;
            if bits >= curve.least[band].max(curve.floor + 8) {
                if range.bit(1) {
                    break;
                }
                used += 8;
                bits -= 8;
            }
            used -= shape[band] + keep_intensity;
            if keep_intensity > 0 {
                keep_intensity = LOG2_EIGHTHS[band - start];
            }
            used += keep_intensity;
            shape[band] = if bits >= curve.floor { curve.floor } else { 0 };
            used += shape[band];
            coded -= 1;
        }

        let intensity = if keep_intensity > 0 { start + range.uniform((coded + 1 - start) as u32) as usize } else { 0 };
        if intensity <= start {
            total += keep_dual;
            keep_dual = 0;
        }
        let dual = keep_dual > 0 && range.bit(1);

        // What is left goes to the bands that stay.
        let mut left = total - used;
        let each = left / spread_over(start, coded);
        left -= spread_over(start, coded) * each;
        for band in start..coded {
            shape[band] += each * width(band);
        }
        for band in start..coded {
            let more = left.min(width(band));
            shape[band] += more;
            left -= more;
        }

        // Each band divides its own between energy and shape.
        let stereo = channels - 1;
        let mut fine = [0; BANDS];
        let mut later = [false; BANDS];
        let mut balance = 0;
        for band in start..coded {
            let size = width(band) << log;
            shape[band] += balance;
            let mut over;
            if size > 1 {
                over = (shape[band] - caps[band]).max(0);
                shape[band] -= over;
                // Stereo has one dimension more: the angle between channels.
                let angle = channels == 2 && size > 2 && !dual && band < intensity;
                let share = channels * size + angle as i32;
                let logs = share * (LOG_WIDTH[band] as i32 + (log << 3));
                let mut offset = (logs >> 1) - share * 21;
                if size == 2 {
                    offset += share << 3 >> 2;
                }
                if shape[band] + offset < share * 2 << 3 {
                    offset += logs >> 2;
                } else if shape[band] + offset < share * 3 << 3 {
                    offset += logs >> 3;
                }
                let mut bits = ((shape[band] + offset + (share << 2)) / (share << 3)).max(0);
                if channels * bits > shape[band] >> 3 {
                    bits = shape[band] >> stereo >> 3;
                }
                fine[band] = bits.min(MOST_FINE);
                later[band] = fine[band] * (share << 3) >= shape[band] + offset;
                shape[band] -= channels * fine[band] << 3;
            } else {
                over = (shape[band] - (channels << 3)).max(0);
                shape[band] -= over;
                later[band] = true;
            }
            if over > 0 {
                let more = (over >> (stereo + 3)).min(MOST_FINE - fine[band]);
                fine[band] += more;
                let bits = more * channels << 3;
                later[band] = bits >= over - balance;
                over -= bits;
            }
            balance = over;
        }
        for band in coded..end {
            fine[band] = shape[band] >> stereo >> 3;
            shape[band] = 0;
            later[band] = fine[band] < 1;
        }
        Allocation { shape, fine, later, coded, intensity, dual, balance }
    }
}
