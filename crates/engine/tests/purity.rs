//! The whole chain, from the file to the device: a tone goes in, and all that
//! comes out besides the tone has to be the noise of a 24-bit device's dither.

use std::f64::consts::TAU;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sonkore_engine::Engine;
use sonkore_engine::dsp::Dsp;
use sonkore_engine::output::{DeviceFormat, MemoryOutput, Output, Render, Request};
use sonkore_eq::super_eq::Band;

/// A mono tone with its peaks at half of full scale, in 32-bit integers.
fn tone(name: &str, hz: f64, rate: u32) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let samples = (0..rate as usize * 5 / 2)
        .flat_map(|i| ((0.5 * (TAU * hz * i as f64 / rate as f64).sin() * 2f64.powi(31)).round() as i32).to_le_bytes());
    let data: Vec<u8> = samples.collect();
    let mut w = b"RIFF".to_vec();
    w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 4).to_le_bytes());
    w.extend_from_slice(b"\x04\0\x20\0data");
    w.extend_from_slice(&(data.len() as u32).to_le_bytes());
    w.extend_from_slice(&data);
    std::fs::write(&path, w).unwrap();
    path
}

/// What the device gets, from -1 to 1.
fn play(name: &str, hz: f64, device_rate: u32, bits: u32, set: &dyn Fn(&Dsp)) -> Vec<f64> {
    let captured: Arc<Mutex<Option<Arc<Mutex<Vec<i32>>>>>> = Arc::default();
    let slot = captured.clone();
    let mut engine = Engine::with_outputs(Box::new(move |_key: &str, req: Request, render: Arc<dyn Render>| {
        let format = DeviceFormat {
            rate: device_rate,
            channels: req.channels,
            bits,
            float: false,
            mono_to_stereo: false,
            exclusive: true,
            period_frames: 1024,
            buffer_frames: 3072,
            dsd: None,
        };
        // (Twice as fast as playing: a slow machine has to keep up.)
        let out = MemoryOutput::open(format, render, 2.0, usize::MAX);
        *slot.lock().unwrap() = Some(out.captured());
        Ok(Box::new(out) as Box<dyn Output>)
    }));
    set(engine.dsp());
    engine.load(&tone(name, hz, 44_100), 0.0).unwrap();
    engine.play();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !engine.finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(engine.finished(), "{name} did not end");
    assert_eq!(engine.underruns(), 0, "{name}");
    let played = captured.lock().unwrap().clone().unwrap().lock().unwrap().clone();
    let first = played.iter().position(|&s| s != 0).unwrap();
    let last = played.iter().rposition(|&s| s != 0).unwrap();
    played[first..last].iter().map(|&s| s as f64 / 2f64.powi(31)).collect()
}

/// How far below full scale (dB, RMS) is all that is not a tone of `hz`
/// (cycles per sample), and how loud the tone is.
fn besides(y: &[f64], hz: f64) -> (f64, f64) {
    // The fades and the filters' ends are left out. The rest, in pieces: the
    // sine that fits each one best is taken away. Were it not steady, or not
    // at its frequency, something of it would stay.
    let middle = &y[y.len() / 5..y.len() * 4 / 5];
    let (w, n) = (TAU * hz, middle.len() as f64);
    let sums = middle.iter().enumerate().fold([0.0; 5], |a, (i, v)| {
        let (s, c) = (w * i as f64).sin_cos();
        [a[0] + v * s, a[1] + v * c, a[2] + s * s, a[3] + c * c, a[4] + s * c]
    });
    let [ys, yc, ss, cc, sc] = sums;
    let det = ss * cc - sc * sc;
    let (a, b) = ((ys * cc - yc * sc) / det, (yc * ss - ys * sc) / det);
    let rest = middle.iter().enumerate().map(|(i, v)| {
        let (s, c) = (w * i as f64).sin_cos();
        (v - a * s - b * c).powi(2)
    });
    (10.0 * (rest.sum::<f64>() / n).log10(), 20.0 * (a.hypot(b)).log10())
}

/// Triangular dither with the rounding: half a step, RMS.
fn dither(bits: i32) -> f64 {
    20.0 * 2f64.powi(-bits).log10()
}

#[test]
fn nothing_but_the_dither_is_added() {
    let equalize = |d: &Dsp| {
        let band = |freq_hz, gain_db| Band { freq_hz, gain_db, q: 1.0, enabled: true, ..Default::default() };
        d.eq.set_bands(vec![band(60.0, -4.0), band(1000.0, -3.0), band(9000.0, 5.0)]);
        d.eq.set_enabled(true);
    };
    let rate = |d: &Dsp, by: f64| {
        d.stretch.set_enabled(true);
        d.stretch.set_rate(by);
    };
    let pitch = |d: &Dsp| {
        d.stretch.set_enabled(true);
        d.stretch.set_pitch_semitones(-0.317666);
    };
    let limit = |d: &Dsp| d.update(|s| s.limiter = true);
    let none = |_: &Dsp| {};
    let a432 = 432.0 / 440.0;
    // The setting, the device's rate and depth, how much the tone moves and
    // what may be added to the dither (dB).
    type Case<'a> = (&'a str, u32, u32, f64, f64, &'a (dyn Fn(&Dsp) + Sync));
    let cases: [Case; 9] = [
        ("volume", 44_100, 24, 1.0, 0.2, &|d| d.update(|s| s.headroom_db = -3.0)),
        ("16 bits", 44_100, 16, 1.0, 0.2, &|d| d.update(|s| s.headroom_db = -3.0)),
        ("equalizer", 44_100, 24, 1.0, 0.2, &equalize),
        ("limiter", 44_100, 24, 1.0, 0.2, &limit),
        ("converted to 48 kHz", 48_000, 24, 1.0, 0.2, &none),
        ("converted to 192 kHz", 192_000, 24, 1.0, 0.2, &none),
        ("rate, 432 Hz", 44_100, 24, a432, 0.2, &|d| rate(d, a432)),
        ("pitch, 432 Hz", 44_100, 24, (-0.317666f64 / 12.0).exp2(), 0.5, &pitch),
        ("all of it", 96_000, 24, a432, 0.2, &|d| {
            equalize(d);
            limit(d);
            rate(d, a432);
        }),
    ];
    // Two at a time: they play against the clock, and a small machine that
    // falls behind would leave gaps.
    for two in cases.chunks(2) {
        std::thread::scope(|s| {
            for &(name, device, bits, moved, more, set) in two {
                s.spawn(move || {
                    let hz = 6000.0;
                    let y = play(&format!("purity {name}.wav"), hz, device, bits, set);
                    let (rest, level) = besides(&y, hz * moved / device as f64);
                    println!("{name}: {rest:.2} dB (dither {:.2}), tone at {level:.2} dB", dither(bits as i32));
                    assert!((rest - dither(bits as i32)).abs() < more, "{name}: {rest:.2} dB");
                });
            }
        });
    }
}
