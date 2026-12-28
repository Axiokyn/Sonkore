//! Resampling by a ratio that may change at any moment: a Kaiser-windowed
//! sinc read at fractional positions, in f64.
//!
//! The kernel is ~200 dB down from the lower Nyquist on and flat to 0.93
//! of it ([`Resample::new`] keeps the transition's width in hertz at higher
//! rates, so it is shorter there). Going up in speed stretches the kernel, so what
//! would fold back is gone before it can.
//!
//! The kernel is tabulated once, [`FINE`] points per zero crossing. For the
//! ratio in use, a table of rows (one per fraction of a sample, [`PHASES`]
//! of them) is read from it; each output frame blends six rows with a quintic
//! (more than 250 dB down). Speeds up to 1 share the same table: only faster ones
//! rebuild it.

/// Points of the kernel per zero crossing.
const FINE: usize = 512;
/// Rows per input frame while the kernel is not stretched.
const PHASES: usize = 256;
/// Side lobes (dB) of the Kaiser window.
const ATTENUATION: f64 = 200.0;
/// Frames already read that are kept: a longer kernel (a sudden higher
/// speed) looks further back.
const KEPT: usize = 4096;
/// Frames dropped at once.
const SLACK: usize = 8192;

pub struct Resample {
    /// Zero crossings at each side of the kernel.
    half: usize,
    /// h(u) for u = 0 to `half`, plus what the quintic reads past the end.
    kernel: Vec<f64>,
    step: f64,
    /// The table: `rows + 5` rows of `taps` (the first one is the row -2).
    table: Vec<f64>,
    taps: usize,
    rows: usize,
    /// How far the table's kernel is stretched.
    stretch: f64,
    input: Vec<Vec<f64>>,
    /// The next output frame, in frames of `input`: the whole ones and the
    /// part (apart, so that no rounding adds up).
    at: usize,
    part: f64,
    row: Vec<f64>,
    /// `input` starts with this many frames from before the stream, made up
    /// when its first ones are here.
    lead: usize,
}

/// The modified Bessel function I0.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    let q = x * x / 4.0;
    while term > sum * 1e-18 {
        term *= q / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

/// The frame on the other side of `edge` from `inside` (the same number of
/// frames away), going on through it.
fn beyond(edge: f64, inside: Option<&f64>) -> f64 {
    inside.map_or(0.0, |x| 2.0 * edge - x)
}

/// The quintic through six points at -2 to 3.
fn quintic(t: f64) -> [f64; 6] {
    let [a, b, c, d, e] = [t + 2.0, t + 1.0, t - 1.0, t - 2.0, t - 3.0];
    [
        -b * t * c * d * e / 120.0,
        a * t * c * d * e / 24.0,
        -a * b * c * d * e / 12.0,
        a * b * t * d * e / 12.0,
        -a * b * t * c * e / 24.0,
        a * b * t * c * d / 120.0,
    ]
}

impl Resample {
    pub fn new(rate: u32, channels: usize) -> Resample {
        // 192 crossings at 44.1 and 48 kHz, half at twice the rate…
        let half = if rate <= 50_000 {
            192
        } else if rate <= 100_000 {
            96
        } else {
            48
        };
        let beta = 0.1102 * (ATTENUATION - 8.7);
        // Its transition ends at Nyquist.
        let width = (ATTENUATION - 8.0) / (2.285 * std::f64::consts::PI * 2.0 * half as f64);
        let cut = 1.0 - width / 2.0;
        let i0 = bessel(beta);
        let kernel = (0..half * FINE + 6)
            .map(|i| {
                let u = i as f64 / FINE as f64;
                let w = (1.0 - (u / half as f64).powi(2)).max(0.0).sqrt();
                let x = std::f64::consts::PI * u * cut;
                let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
                if u >= half as f64 { 0.0 } else { cut * sinc * bessel(beta * w) / i0 }
            })
            .collect();
        let mut this = Resample {
            half,
            kernel,
            step: 1.0,
            table: Vec::new(),
            taps: 0,
            rows: 0,
            stretch: 0.0,
            input: vec![Vec::new(); channels],
            at: 0,
            part: 0.0,
            row: Vec::new(),
            lead: 0,
        };
        this.build(1.0);
        this.clear();
        this
    }

    /// Input frames per output frame.
    pub fn set_step(&mut self, step: f64) {
        if step != self.step {
            self.step = step;
            let stretch = step.max(1.0);
            if stretch != self.stretch {
                self.build(stretch);
            }
        }
    }

    pub fn step(&self) -> f64 {
        self.step
    }

    fn at_kernel(&self, u: f64) -> f64 {
        let x = u.abs() * FINE as f64;
        let i = x as usize;
        if i + 3 >= self.kernel.len() {
            return 0.0;
        }
        // Even around 0.
        let near = |k: usize| self.kernel[(i + k).abs_diff(2)];
        quintic(x - i as f64).iter().enumerate().map(|(k, w)| w * near(k)).sum()
    }

    fn build(&mut self, stretch: f64) {
        self.stretch = stretch;
        self.taps = 2 * (self.half as f64 * stretch).ceil() as usize;
        self.rows = ((PHASES as f64 / stretch).ceil() as usize).max(8);
        let mut table = std::mem::take(&mut self.table);
        table.clear();
        for r in 0..self.rows + 5 {
            let f = (r as f64 - 2.0) / self.rows as f64;
            let start = table.len();
            let mut sum = 0.0;
            for i in 0..self.taps {
                let h = self.at_kernel((f + self.taps as f64 / 2.0 - 1.0 - i as f64) / stretch);
                sum += h;
                table.push(h);
            }
            table[start..].iter_mut().for_each(|h| *h /= sum);
        }
        self.table = table;
        self.row.resize(self.taps, 0.0);
        // More frames before the current one than there are.
        let need = self.taps / 2;
        let have = self.at;
        if need > have {
            for c in &mut self.input {
                c.splice(0..0, std::iter::repeat_n(0.0, need - have));
            }
            self.at += need - have;
            if self.lead > 0 {
                self.lead += need - have;
            }
        }
    }

    /// What comes before the first frame goes on from it, turned around it:
    /// a stream that begins in the middle of the music (the stage was just
    /// switched on) would ring if there were silence.
    fn make_up_the_start(&mut self) {
        for c in &mut self.input {
            for i in 1..=self.lead {
                c[self.lead - i] = beyond(c[self.lead], c.get(self.lead + i));
            }
        }
        self.lead = 0;
    }

    pub fn clear(&mut self) {
        self.lead = self.taps / 2;
        for c in &mut self.input {
            c.clear();
            c.resize(self.lead, 0.0);
        }
        self.at = self.lead;
        self.part = 0.0;
    }

    /// One channel's new frames (every channel gets the same number).
    pub fn put(&mut self, channel: usize, frames: &[f64]) {
        self.input[channel].extend_from_slice(frames);
    }

    /// Frames taken in that no output frame has reached.
    pub fn held(&self) -> f64 {
        (self.input[0].len() as f64 - self.at as f64 - self.part).max(0.0)
    }

    /// Appends every frame the input allows to `out`, interleaved.
    pub fn run(&mut self, out: &mut Vec<f64>) {
        let end = self.input[0].len();
        if self.lead > 0 {
            if end <= self.at + self.lead.max(self.taps / 2) {
                return;
            }
            self.make_up_the_start();
        }
        if self.step == 1.0 && self.part == 0.0 {
            // As it is, but no further than the filter would go, so it may
            // start at any moment.
            let end = end.saturating_sub(self.taps / 2).max(self.at);
            for i in self.at..end {
                out.extend(self.input.iter().map(|c| c[i]));
            }
            self.at = end;
        } else {
            while self.at + self.taps / 2 < end {
                self.frame(out);
            }
        }
        self.forget();
    }

    /// The end of the stream: the last frame goes out. What would follow is
    /// made up as the start is.
    pub fn finish(&mut self, out: &mut Vec<f64>) {
        let end = self.input[0].len();
        if self.lead < end {
            let lead = self.lead;
            self.make_up_the_start();
            for c in &mut self.input {
                let last = c[end - 1];
                for i in 1..=self.taps / 2 + 1 {
                    let before = end.checked_sub(1 + i).filter(|b| *b >= lead).map(|b| c[b]);
                    c.push(beyond(last, before.as_ref()));
                }
            }
        }
        // An output frame that would fall on the end by a rounding is not one.
        while (self.at as f64 + self.part) < end as f64 - 1e-6 {
            if self.step == 1.0 && self.part == 0.0 {
                out.extend(self.input.iter().map(|c| c[self.at]));
                self.at += 1;
            } else {
                self.frame(out);
            }
        }
        self.clear();
    }

    fn frame(&mut self, out: &mut Vec<f64>) {
        let x = self.part * self.rows as f64;
        let r = (x as usize).min(self.rows - 1);
        let w = quintic(x - r as f64);
        let n = self.taps;
        blend(&mut self.row, &self.table[r * n..(r + 6) * n], w);
        let first = self.at + 1 - n / 2;
        for input in &self.input {
            let mut sum = 0.0;
            dot(&mut sum, &self.row, &input[first..first + n]);
            out.push(sum);
        }
        self.part += self.step;
        let whole = self.part as usize;
        self.at += whole;
        self.part -= whole as f64;
    }

    /// Drops the input no frame will read again, now and then.
    fn forget(&mut self) {
        let gone = self.at.min(self.input[0].len()).saturating_sub(self.taps / 2 + KEPT);
        if gone >= SLACK {
            for c in &mut self.input {
                c.drain(..gone);
            }
            self.at -= gone;
        }
    }
}

vectorised! {
    /// `out` = six rows of its length, one after the other, weighed.
    pub fn blend(out: &mut [f64], rows: &[f64], w: [f64; 6]) {
        let n = out.len();
        let (a, rest) = rows.split_at(n);
        let (b, rest) = rest.split_at(n);
        let (c, rest) = rest.split_at(n);
        let (d, rest) = rest.split_at(n);
        let (e, f) = rest.split_at(n);
        for ((((((o, a), b), c), d), e), f) in out.iter_mut().zip(a).zip(b).zip(c).zip(d).zip(e).zip(f) {
            *o = w[0] * a + w[1] * b + w[2] * c + w[3] * d + w[4] * e + w[5] * f;
        }
    }
}

vectorised! {
    /// The sum of the products, into `out`.
    pub fn dot(out: &mut f64, a: &[f64], b: &[f64]) {
        let mut sum = [0.0; 16];
        let (x, y) = (a.chunks_exact(16), b.chunks_exact(16));
        let rest: f64 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| a * b).sum();
        for (a, b) in x.zip(y) {
            for i in 0..16 {
                sum[i] += a[i] * b[i];
            }
        }
        *out = rest + sum.iter().sum::<f64>();
    }
}
