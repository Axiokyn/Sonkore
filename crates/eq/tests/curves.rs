//! What the equalizer does to the sound is the curve it shows: the analog
//! one, written here again on its own, measured over the filters themselves,
//! in both modes; and no change of the curve is heard as anything else.

use std::f64::consts::PI;

use sonkore_core::settings::Settings;
use sonkore_eq::FilterType::{self, *};
use sonkore_eq::biquad::cascade_db;
use sonkore_eq::controller::BUILTIN_PROFILES;
use sonkore_eq::exact::{self, Shape};
use sonkore_eq::super_eq::{Band, Curve, GRAPHIC_CENTERS, GRAPHIC_Q};
use sonkore_eq::{EqController, LinearPhaseEq, Mode, SuperEq, linear_phase};

const KINDS: [FilterType; 7] = [Peaking, LowShelf, HighShelf, LowPass, HighPass, BandPass, Notch];

/// The Audio EQ Cookbook's H(s), in dB, by complex arithmetic.
fn analog_db(kind: FilterType, f0: f64, q: f64, gain: f64, hz: f64) -> f64 {
    let a = 10f64.powf(gain / 40.0);
    let x = hz / f0; // s = jx
    let ((nr, ni), (dr, di)) = match kind {
        Peaking => ((1.0 - x * x, x * a / q), (1.0 - x * x, x / (a * q))),
        LowShelf => ((a * (a - x * x), a * a.sqrt() * x / q), (1.0 - a * x * x, a.sqrt() * x / q)),
        HighShelf => ((a * (1.0 - a * x * x), a * a.sqrt() * x / q), (a - x * x, a.sqrt() * x / q)),
        LowPass => ((1.0, 0.0), (1.0 - x * x, x / q)),
        HighPass => ((-x * x, 0.0), (1.0 - x * x, x / q)),
        BandPass => ((0.0, x / q), (1.0 - x * x, x / q)),
        Notch => ((1.0 - x * x, 0.0), (1.0 - x * x, x / q)),
    };
    20.0 * (f64::hypot(nr, ni) / f64::hypot(dr, di)).max(1e-9).log10()
}

fn curve_db(curve: &Curve, hz: f64) -> f64 {
    let bands = curve.bands.iter().filter(|b| b.has_effect());
    curve.preamp_db + bands.map(|b| analog_db(b.kind, b.freq_hz, b.q, b.gain_db, hz)).sum::<f64>()
}

fn band(kind: FilterType, freq_hz: f64, gain_db: f64, q: f64) -> Band {
    Band { kind, freq_hz, gain_db, q, enabled: true }
}

/// `count` frequencies from 10 Hz to the top of what is heard.
fn heard(rate: f64, count: usize) -> impl Iterator<Item = f64> {
    let top = f64::min(20_000.0, rate * 20.0 / 44.1);
    (0..count).map(move |i| 10.0 * (top / 10.0).powf(i as f64 / (count - 1) as f64))
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, from: f64, to: f64) -> f64 {
        from * (to / from).powf(self.next())
    }
}

#[test]
fn every_band_follows_the_analog_curve() {
    let mut random = Random(0x5EED_CAFE);
    let (mut worst, mut far) = ((0.0, String::new()), 0);
    let count = 6000;
    for i in 0..count {
        let kind = KINDS[i % 7];
        let rate = [8000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0, 192_000.0, 768_000.0][i / 7 % 7];
        let (f, q) = (random.between(10.0, 24_000.0), random.between(0.05, 30.0));
        // Nobody makes a shelf of a high Q; the ones there are do not hum.
        let q = if matches!(kind, LowShelf | HighShelf) { q.min(4.0) } else { q };
        let gain = (random.next() * 2.0 - 1.0) * 24.0;
        let sections = exact::design(&Shape::new(kind, f, q, gain), rate);
        let what = format!("{kind:?} at {f:.1} Hz, Q {q:.3}, {gain:.1} dB, {rate} Hz");
        assert!(sections.iter().all(|c| c.a2.abs() < 1.0 && c.a1.abs() < 1.0 + c.a2), "{what}: not stable");
        let mut off = 0.0;
        for hz in heard(rate, 200) {
            let (want, got) = (analog_db(kind, f, q, gain, hz), cascade_db(&sections, rate, hz));
            // The deeper, the less it matters: 0.01 dB of what is 40 dB down.
            off = f64::max(off, (got - want).abs() * 10f64.powf((want + 40.0).min(0.0) / 20.0));
        }
        far += usize::from(off > 0.01);
        if off > worst.0 {
            worst = (off, what.clone());
        }
        for i in 0..50 {
            let hz = rate * (0.4535 + 0.0465 * f64::from(i) / 50.0);
            let above = cascade_db(&sections, rate, hz) - analog_db(kind, f, q, gain, hz).max(-60.0);
            assert!(above < 10.0, "{what}: {above:.1} dB too much at {hz:.0} Hz");
        }
    }
    println!("{count} bands: the furthest {:.4} dB ({}), {far} over 0.01 dB", worst.0, worst.1);
    assert!(worst.0 < 0.06, "{} dB: {}", worst.0, worst.1);
    assert!(far < count / 200, "{far} bands over 0.01 dB");
}

fn curves() -> Vec<Curve> {
    let rock = BUILTIN_PROFILES.iter().find(|(name, _)| *name == "Rock").unwrap().1;
    let graphic = GRAPHIC_CENTERS.iter().zip(rock).map(|(&f, g)| band(Peaking, f, g, GRAPHIC_Q));
    vec![
        Curve { bands: graphic.collect(), preamp_db: -4.0 },
        Curve {
            bands: vec![
                band(Peaking, 100.0, 6.0, 1.0),
                band(LowShelf, 80.0, -4.0, 0.7),
                band(HighShelf, 9000.0, 3.0, 0.7),
                band(LowPass, 18_000.0, 0.0, 0.7),
                band(HighPass, 25.0, 0.0, 0.5),
                band(Notch, 60.0, 0.0, 2.0),
                Band { enabled: false, ..band(Peaking, 5000.0, 12.0, 1.0) },
            ],
            preamp_db: -3.0,
        },
        Curve { bands: vec![band(BandPass, 2000.0, 0.0, 0.5), band(HighShelf, 14_000.0, 10.0, 0.7)], preamp_db: 0.0 },
    ]
}

/// The gain at `hz` of the filter that answers `impulse` to a click.
fn measured_db(impulse: &[f64], rate: f64, hz: f64) -> f64 {
    let w = 2.0 * PI * hz / rate;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, x) in impulse.iter().enumerate() {
        let (sin, cos) = (w * i as f64).sin_cos();
        re += x * cos;
        im -= x * sin;
    }
    20.0 * re.hypot(im).log10()
}

#[test]
fn both_modes_sound_as_the_curve() {
    for rate in [44_100.0, 48_000.0, 192_000.0] {
        for (n, curve) in curves().into_iter().enumerate() {
            let eq = SuperEq::new();
            eq.set_curve(curve.clone());
            let mut p = eq.processor();
            p.prepare(rate, 1);
            let mut click = vec![0.0; rate as usize];
            click[0] = 1.0;
            p.process(&mut click);
            let taps = linear_phase::taps_for(rate, &curve.bands);
            let fir = linear_phase::design(&curve.bands, curve.preamp_db, rate, taps);
            for i in 1..taps / 2 {
                assert!((fir[taps / 2 + i] - fir[taps / 2 - i]).abs() < 1e-15, "not the same both ways");
            }
            for hz in heard(rate, 24).skip(2) {
                let want = curve_db(&curve, hz);
                let (biquads, linear) = (measured_db(&click, rate, hz), measured_db(&fir, rate, hz));
                assert!((biquads - want).abs() < 0.03, "curve {n}, {rate} Hz: {biquads} dB for {want} at {hz:.0} Hz");
                assert!(
                    (linear - want).abs() < 0.01,
                    "curve {n}, {rate} Hz: {linear} dB (linear phase) for {want} at {hz:.0} Hz"
                );
            }
        }
    }
}

/// Every channel gets the same, however many there are and however long the
/// blocks.
#[test]
fn channels_and_blocks_make_no_difference() {
    let curve = curves().remove(1);
    let mut random = Random(77);
    let sound: Vec<f64> = (0..6000).map(|_| random.next() - 0.5).collect();
    let mut first: Option<Vec<f64>> = None;
    for channels in 1..=8 {
        let eq = SuperEq::new();
        let mut p = eq.processor();
        p.prepare(48_000.0, channels);
        let mut frames: Vec<f64> = sound.iter().flat_map(|&x| std::iter::repeat_n(x, channels)).collect();
        let mut at = 0;
        for size in [512, 300, 1024, 17, 700, 64, 1].into_iter().cycle() {
            if at == sound.len() {
                break;
            }
            if at == 1853 {
                eq.set_curve(curve.clone());
            }
            let next = (at + size).min(sound.len()).min(if at < 1853 { 1853 } else { usize::MAX });
            p.process(&mut frames[at * channels..next * channels]);
            at = next;
        }
        let first = first.get_or_insert_with(|| frames.clone());
        for (frame, want) in frames.chunks(channels).zip(first.iter()) {
            assert!(frame.iter().all(|x| x == want), "{channels} channels");
        }
    }
}

/// What a sine leaves beside itself, in dB below it, when it goes through a
/// curve whose bands are moved every 17 ms, as a screen draws.
fn beside(hz: f64, linear: bool, mut moved: impl FnMut(usize) -> Curve) -> f64 {
    let rate = 48_000.0;
    let eq = SuperEq::new();
    eq.set_linear_phase(linear);
    eq.set_curve(moved(0));
    let mut p = eq.processor();
    p.prepare(rate, 1);
    let mut lp = LinearPhaseEq::new();
    lp.prepare(48_000, 1);
    let sine: Vec<f64> = (0..96_000).map(|i| (2.0 * PI * hz * i as f64 / rate).sin()).collect();
    let mut out = Vec::new();
    for (i, block) in sine.chunks(800).enumerate() {
        eq.set_curve(moved(i));
        if linear {
            lp.update(true, &eq);
            lp.remember(block);
            lp.process(block);
            out.extend_from_slice(lp.filtered());
        } else {
            let mut block = block.to_vec();
            p.process(&mut block);
            out.extend(block);
        }
    }
    // Everything an octave and a half above it, through a steep window.
    let part = &out[24_000..24_000 + 32_768];
    let window = |i: usize| {
        let t = 2.0 * PI * i as f64 / part.len() as f64;
        0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos()
    };
    let windowed: Vec<f64> = part.iter().enumerate().map(|(i, x)| x * window(i)).collect();
    let mut fft = sonkore_fft::RealFft::new(part.len());
    let mut spectrum = vec![sonkore_fft::Complex::default(); part.len() / 2 + 1];
    fft.forward(&mut windowed.clone(), &mut spectrum);
    let power = |b: &sonkore_fft::Complex| b.re * b.re + b.im * b.im;
    let from = (hz * 3.0 / rate * part.len() as f64) as usize;
    let all: f64 = spectrum.iter().map(power).sum();
    10.0 * (spectrum[from..].iter().map(power).sum::<f64>() / all).log10()
}

#[test]
fn moving_the_curve_is_not_heard_as_clicks() {
    // A slider dragged up and down between -6 and 6 dB, once a second.
    let drag = |i: usize| (i % 60).abs_diff(30) as f64 * 0.4 - 6.0;
    for (hz, most) in [(60.0, -74.0), (300.0, -105.0), (1000.0, -115.0), (5000.0, -120.0)] {
        for linear in [false, true] {
            let level = beside(hz, linear, |i| Curve { bands: vec![band(Peaking, hz, drag(i), 1.41)], preamp_db: 0.0 });
            println!("{hz} Hz, linear {linear}: {level:.1} dB");
            assert!(level < most, "{hz} Hz, linear {linear}: {level:.1} dB");
        }
    }
}

#[test]
fn the_curve_shown_is_the_one_that_sounds() {
    let dir = std::env::temp_dir().join(format!("sonkore-eq-curves-{}", std::process::id()));
    let settings = Settings::open(dir.join("none.conf"));
    let eq = SuperEq::new();
    let mut c = EqController::new(eq.clone(), &settings, &dir);
    for (name, gains) in BUILTIN_PROFILES {
        c.load_profile(name);
        let engine = eq.curve();
        for point in c.response() {
            assert!((point.db - curve_db(&engine, point.f)).abs() < 1e-9, "{name} at {} Hz", point.f);
        }
        for (hz, gain) in GRAPHIC_CENTERS.iter().zip(gains) {
            assert!((c.response_at(*hz) - c.preamp() - gain).abs() < 0.01, "{name}: the slider at {hz} Hz");
        }
        let peak = c.response().iter().map(|p| p.db).fold(f64::MIN, f64::max);
        assert!(peak <= 0.001 && (peak > -0.12 || gains.iter().all(|g| *g <= 0.0)), "{name}: its peak at {peak} dB");
        assert!((c.peak_gain() - eq.peak_gain_db()).abs() < 1e-9 || eq.is_neutral());
    }
    // Every type, and back to the sliders: they take the curve there is.
    c.set_mode(Mode::Parametric);
    while !c.bands().is_empty() {
        c.remove_band(0);
    }
    for (i, b) in curves()[1].bands.iter().enumerate() {
        c.add_band();
        let name = ["PK", "LSC", "HSC", "LPQ", "HPQ", "NO", "PK"][i];
        c.set_band(i, name, b.freq_hz, b.gain_db, b.q, b.enabled);
    }
    c.set_preamp(-2.0);
    let engine = eq.curve();
    for point in c.response() {
        let want = curve_db(&engine, point.f);
        assert!((point.db - want).abs() < 1e-9, "{} dB for {want} at {} Hz", point.db, point.f);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
