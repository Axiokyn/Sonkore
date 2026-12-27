//! Temporal noise shaping: a filter over the spectrum that gives the noise
//! of the coding the envelope of the sound within the window.

use std::f64::consts::PI;

use crate::Error;
use crate::bits::Bits;
use crate::channel::{Setup, Windows};
use crate::tables::bands;

/// The standard allows 12 in most profiles and 20 in Main; some encoders do
/// not look.
const ORDER: usize = 20;

#[derive(Clone, Copy)]
struct Filter {
    /// Its window.
    window: usize,
    /// How many bands it covers, down from where the last one ended.
    bands: usize,
    order: usize,
    /// From the highest coefficient down.
    down: bool,
    taps: [f64; ORDER],
}

/// Up to one filter in each short window, or three in a long one.
#[derive(Clone, Copy)]
pub struct Tns {
    count: usize,
    filters: [Filter; 8],
}

impl Default for Tns {
    fn default() -> Self {
        Tns { count: 0, filters: [Filter { window: 0, bands: 0, order: 0, down: false, taps: [0.0; ORDER] }; 8] }
    }
}

impl Tns {
    pub fn read(bits: &mut Bits, windows: &Windows) -> Result<Tns, Error> {
        let mut tns = Tns::default();
        let (count, bands, order, windows) = if windows.short() { (1, 4, 3, 8) } else { (2, 6, 5, 1) };
        for window in 0..windows {
            let filters = bits.get(count);
            let fine = filters > 0 && bits.bit();
            for _ in 0..filters {
                let filter = &mut tns.filters[tns.count];
                tns.count += 1;
                filter.window = window;
                filter.bands = bits.get(bands) as usize;
                filter.order = bits.get(order) as usize;
                if filter.order == 0 {
                    continue;
                }
                if filter.order > ORDER {
                    return Err(Error::Invalid("a filter too long"));
                }
                filter.down = bits.bit();
                let short = bits.bit();
                let resolution = 3 + u32::from(fine);
                let width = resolution - u32::from(short);
                // The reflection coefficients are the sines of what is coded.
                let steps = f64::from(1u32 << (resolution - 1));
                for m in 0..filter.order {
                    let shift = 32 - width;
                    let value = f64::from((bits.get(width) << shift) as i32 >> shift);
                    let k = (value * PI / 2.0 / (steps + if value < 0.0 { 0.5 } else { -0.5 })).sin();
                    // Step up from them to those of the filter.
                    let before = filter.taps;
                    for i in 0..m {
                        filter.taps[i] = before[i] + k * before[m - 1 - i];
                    }
                    filter.taps[m] = k;
                }
            }
        }
        Ok(tns)
    }

    /// Shapes the spectrum; or flattens it, as the encoder did, with
    /// `inverse`: long term prediction works before the shaping.
    pub fn apply(&self, spectrum: &mut [f64], windows: &Windows, setup: &Setup, inverse: bool) {
        let limit = if windows.short() { bands::TNS_SHORT[setup.index] } else { bands::TNS_LONG[setup.index] };
        let reach = usize::from(limit).min(windows.bands);
        let (mut window, mut top) = (usize::MAX, 0);
        for filter in &self.filters[..self.count] {
            if filter.window != window {
                (window, top) = (filter.window, windows.edges.len() - 1);
            }
            let bottom = top.saturating_sub(filter.bands);
            let from = window * setup.short() + usize::from(windows.edges[bottom.min(reach)]);
            let to = window * setup.short() + usize::from(windows.edges[top.min(reach)]);
            top = bottom;
            if filter.order == 0 || from == to {
                continue;
            }
            run(&mut spectrum[from..to], &filter.taps[..filter.order], filter.down, inverse);
        }
    }
}

fn run(x: &mut [f64], taps: &[f64], down: bool, inverse: bool) {
    // The last inputs or outputs, the newest first.
    let mut past = [0.0; ORDER];
    let past = &mut past[..taps.len()];
    let mut step = |x: &mut f64| {
        let sum: f64 = taps.iter().zip(past.iter()).map(|(a, y)| a * y).sum();
        let new = if inverse {
            let input = *x;
            *x += sum;
            input
        } else {
            *x -= sum;
            *x
        };
        past.copy_within(..taps.len() - 1, 1);
        past[0] = new;
    };
    if down { x.iter_mut().rev().for_each(&mut step) } else { x.iter_mut().for_each(&mut step) }
}
