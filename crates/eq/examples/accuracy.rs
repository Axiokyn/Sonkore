//! How far the equalizer's filters are from the analog curves they stand
//! for, in dB, between 20 Hz and 20 kHz:
//! `cargo run --profile fast -p sonkore-eq --example accuracy`; with any
//! argument, also the most sections, the time to design them and the worst case.

use sonkore_eq::FilterType::*;
use sonkore_eq::biquad;
use sonkore_eq::exact::{self, Shape};

fn main() {
    let freqs = [30.0, 100.0, 1000.0, 3000.0, 6000.0, 10_000.0, 14_000.0, 18_000.0];
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        println!("{rate} Hz: the largest error of each centre, over Q 0.3 to 10 and ±3 to ±12 dB");
        print!("{:<12}", "");
        freqs.iter().for_each(|f| print!("{f:>9}"));
        println!();
        for kind in [Peaking, LowShelf, HighShelf, LowPass, HighPass, BandPass, Notch] {
            print!("{:<12}", format!("{kind:?}"));
            for f in freqs {
                let (mut worst, mut time, mut made, mut most) = (0.0f64, 0.0, 0, 0);
                let mut case = String::new();
                for q in [0.3, 0.7, 1.41, 3.0, 10.0] {
                    for gain in if kind.has_gain() { &[-12.0, -6.0, -3.0, 3.0, 6.0, 12.0][..] } else { &[0.0] } {
                        if matches!(kind, LowShelf | HighShelf) && q > 1.41 {
                            continue;
                        }
                        let shape = Shape::new(kind, f, q, *gain);
                        let started = std::time::Instant::now();
                        let sections = exact::design(&shape, rate);
                        time += started.elapsed().as_secs_f64();
                        made += 1;
                        most = most.max(sections.len());
                        for i in 0..400 {
                            let hz = 20.0 * 1000f64.powf(i as f64 / 399.0);
                            let want = shape.db(hz);
                            let got = biquad::cascade_db(&sections, rate, hz);
                            // What is 40 dB down is not heard.
                            if want > -40.0 && (got - want).abs() > worst {
                                worst = (got - want).abs();
                                case = format!("q {q} gain {gain} at {hz:.0}");
                            }
                        }
                    }
                }
                print!("{worst:>9.3}");
                if std::env::args().len() > 1 {
                    print!(" ({most}, {:.0} µs, {case})", time / made as f64 * 1e6);
                }
            }
            println!();
        }
    }
}
