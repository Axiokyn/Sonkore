//! What the pitch, tempo and rate do to the sound, on signals whose right
//! answer is known.

use std::f64::consts::TAU;

use sonkore_fft::RealFft;
use sonkore_stretch::Shifter;
use sonkore_stretch::resample::Resample;

const RATE: u32 = 44100;

fn tones(hz: &[f64], frames: usize) -> Vec<f64> {
    (0..frames)
        .map(|i| hz.iter().map(|f| (TAU * f * i as f64 / RATE as f64).sin()).sum::<f64>() * 0.5 / hz.len() as f64)
        .collect()
}

fn noise(frames: usize) -> Vec<f64> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    (0..frames)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            ((x >> 11) as f64 / (1u64 << 52) as f64 - 1.0) * 0.25
        })
        .collect()
}

fn take(s: &mut Shifter, channels: usize, out: &mut Vec<f64>) {
    let from = out.len();
    out.resize(from + s.available() * channels, 0.0);
    s.receive(&mut out[from..]);
}

fn run(x: &[f64], channels: usize, pitch: f64, tempo: f64, rate: f64) -> Vec<f64> {
    let mut s = Shifter::new(RATE, channels);
    s.set(pitch, tempo, rate);
    let mut out = Vec::new();
    for b in x.chunks(1024 * channels) {
        s.put(b);
        take(&mut s, channels, &mut out);
    }
    s.finish();
    take(&mut s, channels, &mut out);
    out
}

/// The power at `hz` over all the rest in the middle of `y` (dB).
fn clean(y: &[f64], hz: &[f64]) -> f64 {
    let n = 32768;
    let from = (y.len() - n) / 2;
    let mut fft = RealFft::new(n);
    // Kaiser's window for 170 dB: any that lets more through hides the answer.
    let i0 = |x: f64| {
        let term = |last: &mut f64, k: i32| {
            *last *= (x / 2.0 / k as f64).powi(2);
            Some(*last)
        };
        1.0 + (1..80).scan(1.0, term).sum::<f64>()
    };
    let window = |i: usize| i0(22.0 * (1.0 - (2.0 * i as f64 / n as f64 - 1.0).powi(2)).sqrt());
    let t: Vec<f64> = y[from..from + n].iter().enumerate().map(|(i, v)| v * window(i)).collect();
    let mut s = fft.spectrum();
    fft.forward(&t, &mut s);
    let (mut tone, mut rest) = (0.0, 0.0);
    for (k, z) in s.iter().enumerate().skip(8) {
        let f = k as f64 * RATE as f64 / n as f64;
        if hz.iter().any(|c| (f - c).abs() < 10.0) { tone += z.norm_sqr() } else { rest += z.norm_sqr() }
    }
    10.0 * (tone / rest).log10()
}

fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

/// The largest bend between three frames: a click is a large one.
fn bend(x: &[f64]) -> f64 {
    x.windows(3).map(|w| (w[0] - 2.0 * w[1] + w[2]).abs()).fold(0.0, f64::max)
}

#[test]
fn a_tone_stays_a_tone() {
    for (semitones, tempo) in
        [(-0.3177f64, 1.0), (2.0, 1.0), (-5.0, 1.0), (12.0, 1.0), (0.0, 1.1), (0.0, 0.7), (3.0, 1.4)]
    {
        let pitch = (semitones / 12.0).exp2();
        for (hz, least) in [
            (vec![997.0], 125.0),
            (vec![110.0, 523.25, 2093.0, 6271.9], 80.0),
            // Low notes close together, as a left hand plays them.
            (vec![82.41, 110.0, 138.59, 164.81], 40.0),
            // Notes next to each other, where the windows are shorter.
            (vec![466.16, 523.25, 587.33, 659.26], 48.0),
        ] {
            let y = run(&tones(&hz, 200_000), 1, pitch, tempo, 1.0);
            let want: Vec<f64> = hz.iter().map(|f| f * pitch).collect();
            let got = clean(&y, &want);
            assert!(got > least, "{hz:?} by {semitones} semitones, tempo {tempo}: {got:.1} dB");
        }
    }
}

/// How far below the voice is all that is not its partials (dB), when the
/// first one's phase, in turns, is `phase` at each frame.
fn besides(y: &[f64], phase: &dyn Fn(f64) -> f64, partials: usize) -> f64 {
    const N: usize = 4096;
    const HOP: usize = 256;
    let window: Vec<f64> = (0..N).map(|i| (1.0 - (TAU * i as f64 / N as f64).cos()) * 2.0 / N as f64).collect();
    let turns: Vec<f64> = (0..y.len()).map(|i| phase(i as f64)).collect();
    let mut rest = y.to_vec();
    for p in 1..=partials {
        let wave: Vec<(f64, f64)> = turns.iter().map(|t| (TAU * (t * p as f64).fract()).sin_cos()).collect();
        // How loud it is, and how late, every so often; in between, a line.
        let found: Vec<(f64, f64)> = (0..y.len() - N)
            .step_by(HOP)
            .map(|from| {
                let part = y[from..from + N].iter().zip(&window).zip(&wave[from..]);
                part.fold((0.0, 0.0), |(a, b), ((y, w), (s, c))| (a + y * w * s, b + y * w * c))
            })
            .collect();
        for (f, two) in found.windows(2).enumerate() {
            for i in 0..HOP {
                let t = i as f64 / HOP as f64;
                let at = f * HOP + N / 2 + i;
                let between = |a: f64, b: f64| a + (b - a) * t;
                rest[at] -= between(two[0].0, two[1].0) * wave[at].0 + between(two[0].1, two[1].1) * wave[at].1;
            }
        }
    }
    let middle = 2 * N..y.len() - 2 * N;
    20.0 * (rms(&y[middle.clone()]) / rms(&rest[middle])).log10()
}

/// Voices are never still: a note that slides, through where one window
/// gives way to the next, and one with vibrato.
#[test]
fn a_voice_that_moves_stays_whole() {
    let rate = RATE as f64;
    let slide = |i: f64| 150.0 * i / rate + 40.0 * (i / rate).powi(2);
    let vibrato = |i: f64| 220.0 * i / rate - 220.0 * 0.02 / (TAU * 5.5) * (TAU * 5.5 * i / rate).cos();
    let voices: [(&str, &dyn Fn(f64) -> f64, [f64; 2]); 2] =
        [("slide", &slide, [66.0, 59.0]), ("vibrato", &vibrato, [56.0, 40.0])];
    for (name, phase, least) in voices {
        let x: Vec<f64> = (0..90_000)
            .map(|i| {
                let turns = phase(i as f64);
                (1..=16)
                    .map(|p| 0.1 / (p as f64).sqrt() * (TAU * (turns * p as f64 + 0.13 * (p * p) as f64)).sin())
                    .sum()
            })
            .collect();
        for (semitones, least) in [-0.3177f64, 2.0].into_iter().zip(least) {
            let pitch = (semitones / 12.0).exp2();
            // (The first half window goes at its own pace.)
            let late = 3072.0 * (1.0 - 1.0 / pitch);
            let got = besides(&run(&x, 1, pitch, 1.0, 1.0), &|i| phase(i + late) * pitch, 16);
            assert!(got > least, "{name} by {semitones} semitones: {got:.1} dB");
        }
    }
}

/// The rate alone is a resampling: the exact sine, to 195 dB.
#[test]
fn the_rate_only_resamples() {
    for (rate, hz) in [(1.0595, 997.0), (0.9, 12_345.0), (1.7, 9000.0), (0.982, 19_500.0), (3.2, 4000.0)] {
        let y = run(&tones(&[hz], 60_000), 1, 1.0, 1.0, rate);
        let worst = y[2000..y.len() - 2000]
            .iter()
            .enumerate()
            .map(|(i, v)| (v - 0.5 * (TAU * hz * (i + 2000) as f64 * rate / RATE as f64).sin()).abs())
            .fold(0.0, f64::max);
        assert!(20.0 * (worst / 0.5).log10() < -195.0, "rate {rate}, {hz} Hz: {:.1} dB", 20.0 * (worst / 0.5).log10());
    }
    // What does not fit under the new Nyquist does not fold back.
    let y = run(&tones(&[18_000.0], 60_000), 1, 1.0, 1.0, 1.3);
    assert!(rms(&y[2000..y.len() - 2000]) < 1e-7, "{}", rms(&y[2000..y.len() - 2000]));
}

/// A stage that is on but has come back to no change gives the input: where
/// one window gives way to the next, to a thousandth of a dB.
#[test]
fn no_change_gives_the_input() {
    let x = noise(60_000);
    let mut s = Shifter::new(RATE, 1);
    s.set(1.2, 1.2, 1.0 / 1.2);
    s.set(1.0, 1.1, 1.0);
    s.set(1.0, 1.0, 1.0);
    let mut out = Vec::new();
    s.put(&x);
    s.finish();
    take(&mut s, 1, &mut out);
    assert_eq!(out.len(), x.len());
    let worst = x.iter().zip(&out).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
    assert!(worst < 3e-4, "{worst}");
}

#[test]
fn the_length_follows_the_speed() {
    for (pitch, tempo, rate) in
        [(1.0, 1.25, 1.0), (1.3, 1.0, 1.0), (0.8, 0.9, 1.1), (1.0, 1.0, 1.7), (1.0, 0.1, 1.0), (2.0, 4.0, 0.5)]
    {
        let y = run(&noise(100_000), 1, pitch, tempo, rate);
        // The first half window goes at its own pace.
        let start = 3072.0 / (pitch * rate) - 3072.0 / (tempo * rate);
        let want = 100_000.0 / (tempo * rate) + start;
        assert!(
            (y.len() as f64 - want).abs() < 520.0 * (1.0 + pitch / tempo),
            "{pitch} {tempo} {rate}: {} for {want}",
            y.len()
        );
    }
}

/// Hits stay sharp, high or low, and keep their time: nothing before them,
/// no second one, as far from each other as they should be.
#[test]
fn a_hit_stays_a_hit() {
    for (hz, attack, decay, after, least) in [(3000.0, 0.0003, 700.0, 530, 60.0), (90.0, 0.003, 45.0, usize::MAX, 55.0)]
    {
        let mut x = vec![0.0; 200_000];
        for at in (20_000..190_000).step_by(20_000) {
            for i in 0..10_000 {
                let t = i as f64 / RATE as f64;
                x[at + i] = 0.8 * (t / attack).min(1.0) * (-t * decay).exp() * (TAU * hz * t).sin();
            }
        }
        for (pitch, tempo) in [(1.12, 1.0), (0.9, 1.0), (1.0, 1.25), (1.0, 0.8), (1.0, 1.5)] {
            let y = run(&x, 1, pitch, tempo, 1.0);
            let (mut away, mut all, mut last) = (0.0, 0.0, 0);
            for hit in 1..=8 {
                let at = (hit as f64 * 20_000.0 / tempo) as usize;
                let window = at - 6000..(at + 6000).min(y.len());
                let peak = window.clone().max_by(|a, b| y[*a].abs().total_cmp(&y[*b].abs())).unwrap();
                assert!(peak.abs_diff(at) < 2100, "a hit at {peak} instead of {at}");
                let apart = (20_000.0 / tempo) as usize;
                assert!(hit == 1 || (peak - last).abs_diff(apart) < 50, "{} apart, not {apart}", peak - last);
                last = peak;
                for i in window {
                    all += y[i] * y[i];
                    if i + 441 < peak || i > peak.saturating_add(after) {
                        away += y[i] * y[i];
                    }
                }
            }
            let db = 10.0 * (all / away).log10();
            assert!(db > least, "{hz} Hz, pitch {pitch} tempo {tempo}: {db:.1} dB");
        }
    }
}

/// What is between the speakers stays there.
#[test]
fn the_channels_stay_together() {
    let x = noise(80_000);
    let stereo: Vec<f64> = x.iter().flat_map(|v| [*v, -0.5 * v]).collect();
    let y = run(&stereo, 2, 1.1, 0.9, 1.0);
    let worst = y.chunks(2).map(|f| (f[0] * 0.5 + f[1]).abs()).fold(0.0, f64::max);
    assert!(worst < 1e-12, "{worst}");
    // And a mono file with a silent side.
    let left: Vec<f64> = x.iter().flat_map(|v| [*v, 0.0]).collect();
    let y = run(&left, 2, 1.1, 0.9, 1.0);
    assert!(y.chunks(2).all(|f| f[1] == 0.0));
}

#[test]
fn the_level_stays() {
    let x = noise(200_000);
    for (pitch, tempo) in [(0.98, 1.0), (0.8, 1.0), (1.0, 1.3), (1.0, 0.7)] {
        let y = run(&x, 1, pitch, tempo, 1.0);
        let db = 20.0 * (rms(&y[4000..y.len() - 4000]) / rms(&x)).log10();
        assert!(db.abs() < 1.2, "pitch {pitch} tempo {tempo}: {db:.2} dB");
    }
}

/// Going into it, moving the settings and going back make no clicks.
#[test]
fn no_clicks_when_the_settings_move() {
    let x = tones(&[220.0, 330.5], 260_000);
    let plain = bend(&x);
    for settings in [
        vec![(1.1, 1.0, 1.0)],
        vec![(1.0, 1.2, 1.0)],
        vec![(1.0, 1.0, 1.05)],
        (0..60).map(|i| (1.0 + i as f64 * 0.002, 1.0 - i as f64 * 0.003, 1.0)).collect(),
    ] {
        let mut s = Shifter::new(RATE, 1);
        let mut out: Vec<f64> = x[..51_200].to_vec();
        let mut blocks = x[51_200..204_800].chunks(1024);
        for set in &settings {
            s.set(set.0, set.1, set.2);
            for b in blocks.by_ref().take(150 / settings.len()) {
                s.put(b);
                take(&mut s, 1, &mut out);
            }
        }
        let fed = 260_000 - 51_200 - blocks.map(<[f64]>::len).sum::<usize>() - (260_000 - 204_800);
        s.finish_plain();
        take(&mut s, 1, &mut out);
        out.extend_from_slice(&x[51_200 + fed..]);
        let got = bend(&out);
        // A change of speed is a small bend by itself; a click, a hundred times it.
        assert!(got < plain * 3.0, "{:?}…: {got} against {plain}", settings[0]);
    }
}

/// `held` says where in the source the output is.
#[test]
fn the_position_is_known() {
    // The level goes up steadily with the time.
    let n = 300_000;
    let x: Vec<f64> = tones(&[1000.0], n).iter().enumerate().map(|(i, v)| v * i as f64 / n as f64).collect();
    for (pitch, tempo, rate) in [(1.2, 1.0, 1.0), (1.0, 1.5, 1.0), (0.9, 0.7, 1.1), (1.0, 1.0, 1.3)] {
        let mut s = Shifter::new(RATE, 1);
        s.set(pitch, tempo, rate);
        let mut out = Vec::new();
        let mut taken = 0;
        for b in x.chunks(1024).take(200) {
            s.put(b);
            taken += b.len();
            take(&mut s, 1, &mut out);
        }
        let last = &out[out.len() - 2000..];
        let level = rms(last) * 2f64.sqrt() / 0.5 * n as f64;
        let said = taken as f64 - s.held() - 1000.0 * tempo * rate;
        assert!((level - said).abs() < 600.0, "{pitch} {tempo} {rate}: at {level:.0}, says {said:.0}");
    }
}

/// The resampler's filter at the rates of high-resolution files.
#[test]
fn every_rate_has_its_filter() {
    for rate in [22050, 48000, 96000, 192_000, 384_000] {
        let mut r = Resample::new(rate, 1);
        r.set_step(1.0312);
        let hz = 0.6 * rate as f64 / 2.0;
        r.put(0, &(0..20_000).map(|i| (TAU * hz * i as f64 / rate as f64).sin()).collect::<Vec<_>>());
        let mut y = Vec::new();
        r.run(&mut y);
        let worst = (1000..y.len())
            .map(|i| (y[i] - (TAU * hz * i as f64 * 1.0312 / rate as f64).sin()).abs())
            .fold(0.0, f64::max);
        assert!(worst < 3e-8, "{rate}: {worst}");
    }
}

/// A knock out of pure silence: with no frame before to follow, its first
/// pieces used to come out up to 40 ms early.
#[test]
fn a_knock_after_silence_has_no_echo_before_it() {
    let mut x = vec![0.0; 60_000];
    for (i, v) in x[30_000..32_000].iter_mut().enumerate() {
        let t = i as f64 / 44_100.0;
        *v = 0.8 * (t / 0.0003).min(1.0) * (-t * 700.0).exp() * (TAU * 3000.0 * t).sin();
    }
    for (pitch, tempo) in [(1.2599, 1.0), (1.0, 0.8), (1.0, 1.5)] {
        let mut s = Shifter::new(44_100, 1);
        s.set(pitch, tempo, 1.0);
        let mut out = Vec::new();
        for b in x.chunks(1024) {
            s.put(b);
            take(&mut s, 1, &mut out);
        }
        s.finish();
        take(&mut s, 1, &mut out);
        let peak = (0..out.len()).max_by(|a, b| out[*a].abs().total_cmp(&out[*b].abs())).unwrap();
        // (Give or take the half window it takes to reach the tempo.)
        assert!((peak as f64 - 30_000.0 / tempo).abs() < 2048.0, "{pitch} {tempo}: at {peak}");
        let power = |x: &[f64]| x.iter().map(|v| v * v).sum::<f64>();
        let early = 10.0 * (power(&out[..peak - 441]) / power(&out)).log10();
        assert!(early < -60.0, "{pitch} {tempo}: {early:.1} dB before it");
    }
}
