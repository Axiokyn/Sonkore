//! The resampler's frequency response, measured with sines: pass-band
//! ripple, where the pass band ends, and the stop-band attenuation (images
//! when upsampling, aliases when downsampling).

mod common;

use common::{measure, resample_all};
use sonkore_dsp::resampler::{Filter, Resampler};

#[test]
fn frequency_response() {
    for (i, o) in
        [(44100u32, 48000u32), (48000, 44100), (44100, 96000), (96000, 44100), (44100, 88200), (192000, 48000)]
    {
        for filter in [Filter::Linear, Filter::LinearSteep] {
            let q = measure(i, o, 0.9, 1.005, &mut |x| {
                resample_all(&mut Resampler::new(i, o, 1, filter).unwrap(), x, 4096)
            });
            println!(
                "{i} -> {o} {filter:?}: ripple {:.2e} dB to 0.9, flat (0.1 dB) to {:.3}, stop band {:.1} dB",
                q.ripple_db, q.flat_to, q.stopband_db
            );
            assert!(q.ripple_db < 0.001, "ripple {}", q.ripple_db);
            assert!(q.stopband_db > 175.0, "stop band {}", q.stopband_db);
            assert!(q.flat_to >= if filter == Filter::LinearSteep { 0.98 } else { 0.94 }, "flat to {}", q.flat_to);
        }
    }
}
