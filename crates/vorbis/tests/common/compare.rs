/// How far one sound is from another.
#[derive(Clone, Copy, Debug)]
pub struct Difference {
    /// Root of the mean of the squares, in full scales.
    pub rms: f64,
    pub peak: f64,
    /// Of the expected sound.
    pub level: f64,
}

impl Difference {
    pub fn new(found: &[f64], expected: &[f64]) -> Difference {
        let n = found.len().min(expected.len()).max(1) as f64;
        let mean = |values: &mut dyn Iterator<Item = f64>| (values.map(|x| x * x).sum::<f64>() / n).sqrt();
        let pairs = || found.iter().zip(expected).map(|(a, b)| a - b);
        Difference {
            rms: mean(&mut pairs()),
            peak: pairs().fold(0.0, |peak: f64, x| peak.max(x.abs())),
            level: mean(&mut expected.iter().copied()),
        }
    }

    /// Of the difference below full scale.
    pub fn db(&self) -> f64 {
        decibels(self.rms)
    }
}

pub fn decibels(x: f64) -> f64 {
    20.0 * x.max(1e-20).log10()
}
