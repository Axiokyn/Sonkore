//! How clean the pitch and tempo are, on made-up music whose right answer is
//! known:
//! `cargo run --profile fast -p sonkore-stretch --example quality [ENGINE [WHAT]]`.
//!
//! With `REFERENCE=COMMAND` there is a column more for another program, that
//! is run as `COMMAND IN.f64 OUT.f64 CHANNELS RATE TIME PITCH live`: raw
//! samples, how many times longer the sound gets and its new pitch.
//!
//! - **tones:** how far everything that is not the tones is below them (dB).
//! - **voice:** the same for a voice that is steady, slides or has vibrato
//!   (16 partials), once each partial is followed along its way.
//! - **hits:** what comes more than 3 ms before a hit (its pre-echo), or
//!   more than 12 ms after it, below the hit (dB).
//! - **far from hits:** the same from 10 ms before it: closer, the hit
//!   itself hides it from the ear.
//! - **notes, beat:** how far the loudness of each band of the ear, every 6 ms, is
//!   from that of the same piece played at the new pitch or tempo (dB of
//!   difference, on average: the lower the better), and the same for the
//!   attacks alone. With `MUSIC=FILE:FILE` (raw mono samples, f64, 44.1 kHz)
//!   the same for real music, changed and changed back.

use std::f64::consts::TAU;
use std::time::Instant;

use sonkore_fft::RealFft;
use sonkore_stretch::Shifter;
use sonkore_stretch::vocoder::Vocoder;

const RATE: f64 = 44100.0;

struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

/// The piece: bass, plucked chords, a voice with vibrato, a kick and a hat,
/// at `tempo` and with the notes (not the drums) moved by `pitch`.
fn piece(seconds: f64, pitch: f64, tempo: f64, drums: f64) -> Vec<f64> {
    let n = (seconds / tempo * RATE) as usize;
    let mut out = vec![0.0; n];
    let mut note = |at: f64, len: f64, hz: f64, level: f64, partials: usize, decay: f64, vibrato: f64| {
        let from = (at / tempo * RATE).ceil() as usize;
        let count = (len / tempo * RATE) as usize;
        for p in 1..=partials {
            let f = hz * pitch * p as f64;
            if f > 19_000.0 {
                break;
            }
            let mut phase = p as f64 * 0.7;
            for i in 0..count {
                let Some(o) = out.get_mut(from + i) else { break };
                // Time inside the note, in the piece's own time.
                let t = i as f64 / RATE * tempo;
                let attack = (t / 0.004).min(1.0);
                let release = ((len - t) / 0.02).clamp(0.0, 1.0);
                *o += level / p as f64 * attack * release * (-t * decay * (1.0 + 0.3 * p as f64)).exp() * phase.sin();
                phase += TAU * f * (1.0 + vibrato * (TAU * 5.5 * t).sin()) / RATE;
            }
        }
    };
    let chords = [[220.0, 261.63, 329.63], [174.61, 220.0, 261.63], [196.0, 246.94, 293.66], [164.81, 207.65, 246.94]];
    let mut at = 0.25;
    let mut bar = 0;
    while at < seconds - 0.5 {
        let chord = chords[bar % 4];
        note(at, 1.9, chord[0] / 4.0, 0.22, 6, 0.4, 0.0);
        for (i, hz) in chord.iter().enumerate() {
            note(at + 0.02 * i as f64, 0.95, *hz, 0.10, 14, 1.6, 0.0);
            note(at + 1.0 + 0.02 * i as f64, 0.95, hz * 2.0, 0.07, 10, 2.2, 0.0);
        }
        note(at + 0.5, 1.4, chord[2] * 2.0, 0.09, 12, 0.2, 0.006);
        at += 2.0;
        bar += 1;
    }
    // Drums keep their sound: only when they fall changes.
    let mut random = Random(7);
    let mut beat = 0;
    while (0.25 + beat as f64 * 0.5) < seconds - 0.3 {
        let from = ((0.25 + beat as f64 * 0.5) / tempo * RATE) as usize;
        for i in 0..(0.25 * RATE) as usize {
            let t = i as f64 / RATE;
            let kick = (TAU * (50.0 * t + 6.0 * (1.0 - (-t * 30.0).exp()) / 1.0)).sin() * (-t * 14.0).exp();
            let hat = random.next() * (-t * 90.0).exp();
            let x = if beat % 2 == 0 { 0.5 * kick + 0.1 * hat } else { 0.25 * hat };
            if let Some(o) = out.get_mut(from + i) {
                *o += drums * x;
            }
        }
        beat += 1;
    }
    out
}

/// A drummer: a hit every eighth of a second, all different, some hardly
/// there, some with a second one 40 ms behind, over a held bass note.
fn beat(seconds: f64, tempo: f64) -> Vec<f64> {
    let n = (seconds / tempo * RATE) as usize;
    let mut out: Vec<f64> = (0..n).map(|i| 0.05 * (TAU * 98.0 * i as f64 / RATE).sin()).collect();
    let mut random = Random(11);
    for k in 0..((seconds - 0.6) * 8.0) as usize {
        let mut hit = |at: f64, kind: usize, level: f64| {
            let from = (at / tempo * RATE) as usize;
            let mut low = 0.0;
            for i in 0..(0.2 * RATE) as usize {
                let t = i as f64 / RATE;
                let noise = random.next();
                low += 0.25 * (noise - low);
                let x = match kind {
                    0 => (TAU * (55.0 * t + 1.5 * (1.0 - (-t * 40.0).exp()))).sin() * (-t * 22.0).exp(),
                    1 => 0.6 * low * (-t * 30.0).exp() + 0.5 * (TAU * 190.0 * t).sin() * (-t * 45.0).exp(),
                    _ => 0.5 * (noise - low) * (-t * 80.0).exp(),
                };
                if let Some(o) = out.get_mut(from + i) {
                    *o += level * x;
                }
            }
        };
        let at = 0.25 + k as f64 / 8.0;
        hit(at, 2, [0.5, 0.12, 0.3, 0.2, 0.4][k % 5]);
        match k % 8 {
            0 | 5 => hit(at, 0, 0.8),
            4 => hit(at, 1, 0.7),
            7 => hit(at + 0.04, 1, 0.15),
            _ => {}
        }
    }
    out
}

fn tones(hz: &[f64], seconds: f64) -> Vec<f64> {
    (0..(seconds * RATE) as usize)
        .map(|i| hz.iter().map(|f| (TAU * f * i as f64 / RATE).sin()).sum::<f64>() * 0.5 / hz.len() as f64)
        .collect()
}

#[derive(Clone, Copy)]
enum Engine {
    Ours,
    /// The longest window, the hop, whether attacks are kept and where each
    /// half begins (Hz).
    Bands(usize, usize, bool, &'static [(f64, f64)]),
    Reference,
}

fn reference(x: &[f64], semitones: f64, tempo: f64) -> Vec<f64> {
    static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = |what| std::env::temp_dir().join(format!("sonkore-quality-{}-{number}-{what}.f64", std::process::id()));
    let (from, to) = (file("in"), file("out"));
    std::fs::write(&from, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let ratios = [1.0 / tempo, (semitones / 12.0).exp2()].map(|r| r.to_string());
    let command = std::env::var("REFERENCE").unwrap();
    let done = std::process::Command::new(command)
        .args([&from, &to])
        .args(["1", "44100", &ratios[0], &ratios[1], "live"])
        .status();
    assert!(done.unwrap().success());
    let out = std::fs::read(&to).unwrap();
    let _ = (std::fs::remove_file(from), std::fs::remove_file(to));
    out.as_chunks().0.iter().map(|&b| f64::from_le_bytes(b)).collect()
}

/// Runs a mono signal; the seconds it took, too.
fn run(engine: Engine, x: &[f64], semitones: f64, tempo: f64) -> (Vec<f64>, f64) {
    let start = Instant::now();
    let mut s = match engine {
        Engine::Ours => Shifter::new(RATE as u32, 1),
        Engine::Bands(len, hop, attacks, limits) => {
            let limits: Vec<_> = limits.iter().map(|(a, b)| (a / RATE, b / RATE)).collect();
            let mut v = Vocoder::with_bands(1, len, hop, &limits);
            if !attacks {
                v.onsets = None;
            }
            Shifter::with_vocoder(RATE as u32, 1, v)
        }
        Engine::Reference => {
            let out = reference(x, semitones, tempo);
            return (out, start.elapsed().as_secs_f64());
        }
    };
    s.set((semitones / 12.0).exp2(), tempo, 1.0);
    let mut out = Vec::new();
    let mut buf = vec![0.0; 1 << 16];
    let mut take = |s: &mut Shifter| {
        while s.available() > 0 {
            let n = s.receive(&mut buf);
            out.extend_from_slice(&buf[..n]);
        }
    };
    for b in x.chunks(1024) {
        s.put(b);
        take(&mut s);
    }
    s.finish();
    take(&mut s);
    (out, start.elapsed().as_secs_f64())
}

fn power(x: &[f64], window: &dyn Fn(f64) -> f64) -> Vec<f64> {
    let n = x.len();
    let mut fft = RealFft::new(n);
    let t: Vec<f64> = x.iter().enumerate().map(|(i, v)| v * window(TAU * i as f64 / n as f64)).collect();
    let mut s = fft.spectrum();
    fft.forward(&t, &mut s);
    s.iter().map(|z| z.norm_sqr()).collect()
}

/// The tones' power over all the rest, in dB.
fn clean(y: &[f64], hz: &[f64]) -> f64 {
    let n = 65536;
    if y.len() < n + RATE as usize {
        return f64::NAN;
    }
    let from = (y.len() - n) / 2;
    // Kaiser's window for 170 dB: any that lets more through hides the answer.
    let i0 = |x: f64| {
        (1..80)
            .fold((1.0, 1.0), |(sum, term), k| {
                let term = term * (x / 2.0 / k as f64).powi(2);
                (sum + term, term)
            })
            .0
    };
    let s = power(&y[from..from + n], &|t| i0(22.0 * (1.0 - (t / std::f64::consts::PI - 1.0).powi(2)).max(0.0).sqrt()));
    let (mut tone, mut rest) = (0.0, 0.0);
    for (k, p) in s.iter().enumerate().skip(15) {
        let f = k as f64 * RATE / n as f64;
        if hz.iter().any(|c| (f - c).abs() < 5.0) { tone += p } else { rest += p }
    }
    10.0 * (tone / rest.max(1e-300)).log10()
}

/// The turns of a voice's first partial, at a time in seconds.
type Turns = fn(f64) -> f64;

const PARTIALS: usize = 16;

fn voice(turns: Turns, seconds: f64) -> Vec<f64> {
    (0..(seconds * RATE) as usize)
        .map(|i| {
            let t = turns(i as f64 / RATE);
            let partial = |p: f64| 0.1 / p.sqrt() * (TAU * (t * p + 0.13 * p * p)).sin();
            (1..=PARTIALS).map(|p| partial(p as f64)).sum()
        })
        .collect()
}

/// All that is not the voice's partials, below them (dB).
fn voice_clean(y: &[f64], turns: Turns, pitch: f64, tempo: f64) -> f64 {
    const N: usize = 4096;
    const HOP: usize = 256;
    // The first half window goes at its own pace.
    let late = 3072.0 * (1.0 - tempo / pitch) / tempo;
    let turns: Vec<f64> = (0..y.len()).map(|i| turns((i as f64 + late) / RATE * tempo) * pitch / tempo).collect();
    let window: Vec<f64> = (0..N).map(|i| (1.0 - (TAU * i as f64 / N as f64).cos()) * 2.0 / N as f64).collect();
    let mut rest = y.to_vec();
    for p in 1..=PARTIALS {
        let wave: Vec<(f64, f64)> = turns.iter().map(|t| (TAU * (t * p as f64).fract()).sin_cos()).collect();
        // How loud it is, and how late, every so often; in between, a line.
        let found: Vec<(f64, f64)> = (0..y.len().saturating_sub(N))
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
    let power = |x: &[f64]| x[middle.clone()].iter().map(|v| v * v).sum::<f64>();
    10.0 * (power(y) / power(&rest)).log10()
}

/// What is far from where the hits fall (from `before` them to `after`, in
/// seconds), below the hits themselves (dB).
fn pre_echo(y: &[f64], every: f64, count: usize, before: f64, after: f64) -> f64 {
    let (mut early, mut all) = (0.0, 0.0);
    for c in 1..count {
        let at = c as f64 * every * RATE;
        let (a, b) = ((at - 0.1 * RATE) as usize, ((at + 0.1 * RATE) as usize).min(y.len()));
        if a >= b {
            break;
        }
        let peak = (a..b).max_by(|i, j| y[*i].abs().total_cmp(&y[*j].abs())).unwrap_or(a);
        for (i, v) in y.iter().enumerate().take(b).skip(a) {
            if (i as f64) < peak as f64 - before * RATE || i as f64 > peak as f64 + after * RATE {
                early += v * v;
            }
            all += v * v;
        }
    }
    10.0 * (all / early.max(all * 1e-20)).log10()
}

/// The level (dB) of each of the ear's bands every 256 frames.
fn bands(x: &[f64]) -> Vec<Vec<f64>> {
    let n = 1024;
    let mut fft = RealFft::new(n);
    let w: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()).collect();
    let mut s = fft.spectrum();
    // Equivalent rectangular bandwidths (Glasberg and Moore).
    let band = |hz: f64| 21.4 * (0.00437 * hz + 1.0).log10();
    let count = band(18_000.0) as usize;
    (0..x.len().saturating_sub(n) / 256)
        .map(|f| {
            let t: Vec<f64> = x[f * 256..][..n].iter().zip(&w).map(|(a, b)| a * b).collect();
            fft.forward(&t, &mut s);
            let mut out = vec![1e-12; count];
            for (k, z) in s.iter().enumerate().skip(1) {
                if let Some(o) = out.get_mut(band(k as f64 * RATE / n as f64) as usize) {
                    *o += z.norm_sqr();
                }
            }
            out.iter().map(|p| 10.0 * p.log10()).collect()
        })
        .collect()
}

/// The average difference (dB) between the bands, at the best shift within
/// 60 ms: over all the sound, or over the attacks alone.
fn unlike(y: &[f64], ideal: &[f64], attacks: bool) -> f64 {
    let want = bands(ideal);
    let top = want.iter().flatten().fold(f64::MIN, |a, b| a.max(*b));
    let counts = |f: usize| {
        !attacks
            || (f > 1
                && want[f].iter().zip(&want[f - 2]).filter(|(a, b)| **a > *b + 6.0 && **a > top - 50.0).count() > 8)
    };
    let at = |shift: i64| {
        let y = if shift >= 0 {
            y[(shift as usize).min(y.len())..].to_vec()
        } else {
            let mut v = vec![0.0; -shift as usize];
            v.extend_from_slice(y);
            v
        };
        let (mut d, mut n) = (0.0, 0.0);
        for (f, (a, b)) in bands(&y).iter().zip(&want).enumerate() {
            if !counts(f) {
                continue;
            }
            for (a, b) in a.iter().zip(b) {
                // What is 50 dB under the loudest is not heard.
                if *b > top - 50.0 || *a > top - 50.0 {
                    d += (a.max(top - 60.0) - b.max(top - 60.0)).abs();
                    n += 1.0;
                }
            }
        }
        d / n
    };
    let mut best = (f64::MAX, 0);
    for step in [220, 44, 11] {
        let middle = best.1;
        for k in if step == 220 { -12..=12 } else { -4..=4 } {
            let shift = middle + k * step;
            best = if best.0 == f64::MAX || at(shift) < best.0 { (at(shift), shift) } else { best };
        }
    }
    best.0
}

/// What is measured, and how.
type Row<'a> = (String, Box<dyn Fn(Engine) -> f64 + Sync + 'a>);

/// Measures everything with every engine, on all processors but two.
fn table(engines: &[(&str, Engine)], rows: &[Row]) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let got: Vec<std::sync::OnceLock<f64>> = (0..rows.len() * engines.len()).map(|_| Default::default()).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2).max(1));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(cell) = got.get(i) else { break };
                    let _ = cell.set(rows[i / engines.len()].1(engines[i % engines.len()].1));
                }
            });
        }
    });
    for ((name, _), got) in rows.iter().zip(got.chunks(engines.len())) {
        print!("{name:<44}");
        got.iter().for_each(|v| print!("{:>13.1}", v.get().unwrap()));
        println!();
    }
}

fn main() {
    let filter = std::env::args().nth(1).unwrap_or_default();
    let mut engines = vec![("ours", Engine::Ours), ("one window", Engine::Bands(4096, 512, false, &[]))];
    if std::env::var("REFERENCE").is_ok() {
        engines.push(("reference", Engine::Reference));
    }
    let engines: Vec<_> = engines
        .into_iter()
        .filter(|(n, _)| if filter.starts_with('=') { *n == &filter[1..] } else { n.contains(&filter) })
        .collect();
    if filter == "speed" {
        for (what, semi, tempo) in [("pitch", 2.0, 1.0), ("tempo", 0.0, 1.1)] {
            let x = piece(20.0, 1.0, 1.0, 1.0);
            let t = run(Engine::Ours, &x, semi, tempo).1;
            println!("{what}: {:.0} times faster than playing, one channel", 20.0 / t);
        }
        let x = piece(20.0, 1.0, 1.0, 1.0);
        for rate in [44100, 96000, 192000, 384000] {
            let x: Vec<f64> = x.iter().flat_map(|v| [*v, -*v]).collect();
            for (what, pitch, by) in [("rate alone", 1.0, 1.06), ("pitch", 1.06, 1.0)] {
                let mut s = Shifter::new(rate, 2);
                s.set(pitch, 1.0, by);
                let mut buf = vec![0.0; 1 << 16];
                let start = Instant::now();
                for b in x.chunks(2048) {
                    s.put(b);
                    while s.receive(&mut buf) > 0 {}
                }
                let played = x.len() as f64 / 2.0 / rate as f64;
                println!(
                    "{rate} Hz, stereo, {what}: {:.1} % of a processor",
                    100.0 * start.elapsed().as_secs_f64() / played
                );
            }
        }
        return;
    }
    let cases = [(-0.32, 1.0), (1.0, 1.0), (-2.0, 1.0), (4.0, 1.0), (0.0, 1.1), (0.0, 0.8), (0.0, 1.5)];
    print!("{:<44}", "");
    engines.iter().for_each(|(n, _)| print!("{n:>13}"));
    println!();
    let mut rows: Vec<Row> = Vec::new();
    for (name, hz) in [
        ("one tone", vec![997.0]),
        ("chord", vec![220.0, 277.18, 329.63, 440.0]),
        ("wide chord", vec![55.0, 110.0, 523.25, 2093.0, 6271.9]),
        ("low chord", vec![82.41, 110.0, 138.59, 164.81]),
        ("close chord", vec![466.16, 523.25, 587.33, 659.26]),
        ("high close chord", vec![1975.5, 2093.0, 2349.3, 2637.0]),
    ] {
        let x = tones(&hz, 5.0);
        for (semi, tempo) in cases {
            let want: Vec<f64> = hz.iter().map(|f| f * (semi / 12.0f64).exp2()).collect();
            let x = x.clone();
            let measure = move |e| clean(&run(e, &x, semi, tempo).0, &want);
            rows.push((format!("{name}: pitch {semi} tempo {tempo}"), Box::new(measure)));
        }
    }
    let voices: [(&str, Turns); 5] = [
        ("steady", |t| 220.0 * t),
        ("slide", |t| 150.0 * t + 20.0 * t * t),
        ("vibrato", |t| 220.0 * t - 220.0 * 0.02 / (TAU * 5.5) * (TAU * 5.5 * t).cos()),
        ("deep vibrato", |t| 330.0 * t - 330.0 * 0.04 / (TAU * 6.0) * (TAU * 6.0 * t).cos()),
        ("low", |t| 98.0 * t - 98.0 * 0.01 / (TAU * 5.0) * (TAU * 5.0 * t).cos()),
    ];
    for (name, turns) in voices {
        for (semi, tempo) in cases {
            let measure =
                move |e| voice_clean(&run(e, &voice(turns, 4.0), semi, tempo).0, turns, (semi / 12.0f64).exp2(), tempo);
            rows.push((format!("{name} voice: pitch {semi} tempo {tempo}"), Box::new(measure)));
        }
    }
    // A wood block, gone in 4 ms, and a drum, in 50.
    for (name, hz, attack, decay, before, after) in
        [("hits", 3000.0, 0.0003, 700.0, 0.003, 0.012), ("drum", 90.0, 0.003, 45.0, 0.010, 0.250)]
    {
        let mut hits = vec![0.0; (6.0 * RATE) as usize];
        for c in 1..12 {
            for i in 0..11_000 {
                let t = i as f64 / RATE;
                hits[(c as f64 * 0.5 * RATE) as usize + i] =
                    0.8 * (t / attack).min(1.0) * (-t * decay).exp() * (TAU * hz * t).sin();
            }
        }
        for (semi, tempo) in cases {
            for (far, times) in [("", 1.0), ("far from ", 10.0 / 3.0)] {
                let hits = hits.clone();
                let measure = move |e| pre_echo(&run(e, &hits, semi, tempo).0, 0.5 / tempo, 12, before * times, after);
                rows.push((format!("{far}{name}: pitch {semi} tempo {tempo}"), Box::new(measure)));
            }
        }
    }
    for (drums, name) in [(0.0, "notes"), (1.0, "notes and drums")] {
        let x = piece(9.0, 1.0, 1.0, drums);
        for (semi, tempo) in cases {
            // Drums do change with the pitch: that piece has no right answer.
            if drums > 0.0 && semi != 0.0 {
                continue;
            }
            let ideal = piece(9.0, (semi / 12.0f64).exp2(), tempo, drums);
            for (attacks, what) in [(false, ""), (true, ", attacks")] {
                let (x, ideal) = (x.clone(), ideal.clone());
                let measure = move |e| unlike(&run(e, &x, semi, tempo).0, &ideal, attacks);
                rows.push((format!("{name}: pitch {semi} tempo {tempo}{what}"), Box::new(measure)));
            }
        }
    }
    for tempo in [0.7, 0.8, 0.9, 0.97, 1.03, 1.1, 1.25, 1.5] {
        let (x, ideal) = (beat(9.0, 1.0), beat(9.0, tempo));
        for (attacks, what) in [(false, ""), (true, ", attacks")] {
            let (x, ideal) = (x.clone(), ideal.clone());
            let measure = move |e| unlike(&run(e, &x, 0.0, tempo).0, &ideal, attacks);
            rows.push((format!("beat: tempo {tempo}{what}"), Box::new(measure)));
        }
    }
    // Real music has no right answer, but there and back is the music again.
    for file in std::env::var("MUSIC").iter().flat_map(|files| files.split(':')) {
        let x: Vec<f64> = std::fs::read(file).unwrap().as_chunks().0.iter().map(|&b| f64::from_le_bytes(b)).collect();
        let name = std::path::Path::new(file).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        for (semi, tempo) in [(-0.32, 1.0), (2.0, 1.0), (0.0, 1.1), (0.0, 0.8), (0.0, 1.3)] {
            for (attacks, what) in [(false, ""), (true, ", attacks")] {
                let x = x.clone();
                let measure = move |e| {
                    let there = run(e, &x, semi, tempo).0;
                    unlike(&run(e, &there, -semi, 1.0 / tempo).0, &x, attacks)
                };
                rows.push((format!("{name}: pitch {semi} tempo {tempo}{what}"), Box::new(measure)));
            }
        }
    }
    let only = std::env::args().nth(2).unwrap_or_default();
    rows.retain(|(name, _)| name.contains(&only));
    table(&engines, &rows);
    let x = piece(20.0, 1.0, 1.0, 1.0);
    print!("{:<44}", "times faster than playing");
    engines.iter().for_each(|(_, e)| print!("{:>13.0}", 20.0 / run(*e, &x, 2.0, 1.0).1));
    println!();
}
