//! The lowest subbands are too wide for the ear: here they are divided
//! further (8.6.4.3), in 71 or 91 bands in all. Each of these filters has 13
//! points, and adding their outputs gives back the subband, 6 slots later.

/// Subbands of the filterbank that are divided, at most.
pub const LOW: usize = 5;
/// Slots before and after the one that is divided.
pub const REACH: usize = 6;
const POINTS: usize = 2 * REACH + 1;

/// A slot of the subbands that are divided.
pub type Low = ([f64; LOW], [f64; LOW]);

/// Halves of the symmetric filters: for 8 and 2 bands, and for the 12, 8 and
/// 4 of the finer division (from FFmpeg's `aacps.c` and `aacps_tablegen.h`,
/// LGPL-2.1+).
type Shape = [f64; REACH + 1];
#[rustfmt::skip]
const EIGHT: Shape = [
    0.00746082949812, 0.02270420949825, 0.04546865930473, 0.07266113929591, 0.09885108575264, 0.11793710567217, 0.125,
];
const TWO: Shape = [0.0, 0.01899487526049, 0.0, -0.07293139167538, 0.0, 0.30596630545168, 0.5];
#[rustfmt::skip]
const FINE_TWELVE: Shape = [
    0.04081179924692, 0.03812810994926, 0.05144908135699, 0.06399831151592, 0.07428313801106, 0.08100347892914,
    0.08333333333333,
];
#[rustfmt::skip]
const FINE_EIGHT: Shape = [
    0.01565675600122, 0.03752716391991, 0.05417891378782, 0.08417044116767, 0.10307344158036, 0.12222452249753, 0.125,
];
const FINE_FOUR: Shape =
    [-0.05908211155639, -0.04871498374946, 0.0, 0.07778723915851, 0.16486303567403, 0.23279856662996, 0.25];

/// The filters of a subband.
struct Group {
    /// Their first band, and how many they are.
    from: usize,
    count: usize,
    /// For each point, its real and imaginary parts in each filter.
    points: [[[f64; 12]; 2]; POINTS],
}

pub struct Split {
    groups: Vec<Group>,
    /// Bands that come out of the divided subbands.
    pub bands: usize,
}

impl Split {
    pub fn new(many: bool) -> Split {
        // For each band, those of the filterbank it is made of.
        const PLAIN: [&[usize]; 12] = [&[0], &[1], &[2], &[3], &[4], &[5], &[6], &[7], &[8], &[9], &[10], &[11]];
        const COARSE: [&[usize]; 6] = [&[6], &[7], &[0], &[1], &[2, 5], &[3, 4]];
        // The odd subbands have their frequencies backwards.
        let kinds: &[(Shape, usize, &[&[usize]])] = if many {
            &[
                (FINE_TWELVE, 12, &PLAIN),
                (FINE_EIGHT, 8, &PLAIN[..8]),
                (FINE_FOUR, 4, &PLAIN[..4]),
                (FINE_FOUR, 4, &PLAIN[..4]),
                (FINE_FOUR, 4, &PLAIN[..4]),
            ]
        } else {
            &[(EIGHT, 8, &COARSE), (TWO, 2, &[&[1], &[0]]), (TWO, 2, &[&[0], &[1]])]
        };
        let mut bands = 0;
        let groups = kinds.iter().map(|(shape, count, made)| {
            let mut points = [[[0.0; 12]; 2]; POINTS];
            for (n, point) in points.iter_mut().enumerate() {
                let size = shape[n.min(2 * REACH - n)];
                let away = n as f64 - REACH as f64;
                for (i, parts) in made.iter().enumerate() {
                    for &band in *parts {
                        // Of two bands the filters are real: their middles
                        // are at the start and at the end.
                        let middle = if *count == 2 { band as f64 } else { band as f64 + 0.5 };
                        let angle = std::f64::consts::TAU * middle * away / *count as f64;
                        point[0][i] += size * angle.cos();
                        point[1][i] -= if *count == 2 { 0.0 } else { size * angle.sin() };
                    }
                }
            }
            bands += made.len();
            Group { from: bands - made.len(), count: made.len(), points }
        });
        let groups = groups.collect();
        Split { groups, bands }
    }

    /// Divides the slot in the middle of `low`, which has those around too.
    #[inline(always)]
    pub fn split(&self, low: &[Low; POINTS], re: &mut [f64], im: &mut [f64]) {
        for (subband, group) in self.groups.iter().enumerate() {
            let mut sum = [[0.0; 12]; 2];
            for (x, [c, d]) in low.iter().zip(&group.points) {
                let (a, b) = (x.0[subband], x.1[subband]);
                for i in 0..12 {
                    sum[0][i] += a * c[i] - b * d[i];
                    sum[1][i] += a * d[i] + b * c[i];
                }
            }
            re[group.from..][..group.count].copy_from_slice(&sum[0][..group.count]);
            im[group.from..][..group.count].copy_from_slice(&sum[1][..group.count]);
        }
    }

    /// Puts the undivided subbands after the divided ones.
    #[inline(always)]
    pub fn rest(&self, row: &[f64; 64], bands: &mut [f64]) {
        let low = self.groups.len();
        bands[self.bands..][..64 - low].copy_from_slice(&row[low..]);
    }

    /// Makes the subbands again.
    #[inline(always)]
    pub fn join(&self, bands: &[f64], row: &mut [f64; 64]) {
        for (y, group) in row.iter_mut().zip(&self.groups) {
            *y = bands[group.from..][..group.count].iter().sum();
        }
        let low = self.groups.len();
        row[low..].copy_from_slice(&bands[self.bands..][..64 - low]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_divided_adds_up() {
        for (many, bands) in [(false, 10), (true, 32)] {
            let split = Split::new(many);
            assert_eq!(split.bands, bands);
            let value = |i: usize| ((i * 2654435761) % 1000) as f64 / 500.0 - 1.0;
            let low: [Low; POINTS] = std::array::from_fn(|n| {
                (std::array::from_fn(|k| value(n * 10 + k)), std::array::from_fn(|k| value(n * 10 + k + 5)))
            });
            let (mut re, mut im, mut row) = ([0.0; 96], [0.0; 96], [0.0; 64]);
            split.split(&low, &mut re, &mut im);
            for (bands, expected) in [(&re, low[REACH].0), (&im, low[REACH].1)] {
                split.join(bands, &mut row);
                for k in 0..split.groups.len() {
                    assert!((row[k] - expected[k]).abs() < 1e-9, "subband {k}: {} {}", row[k], expected[k]);
                }
            }
        }
    }
}
