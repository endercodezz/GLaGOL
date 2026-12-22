//! Ears and voice. Everything works on the user's computer, sound never leaves it.

pub mod listen;
mod onnx;
pub mod parts;
pub mod phrases;
pub mod recognize;
pub mod speak;
mod supertonic;
#[cfg(windows)]
mod system;

/// One channel of sound.
#[derive(Clone, Debug, Default)]
pub struct Sound {
    pub samples: Vec<f32>,
    pub rate: u32,
}

impl Sound {
    /// Changes the sample rate with a windowed sinc filter.
    pub fn resampled(self, rate: u32) -> Self {
        if self.rate == rate || self.samples.is_empty() {
            return Self { rate, ..self };
        }
        const LOBES: f64 = 16.0;
        let step = f64::from(self.rate) / f64::from(rate);
        // Going down, everything above the new limit must be removed first.
        let cutoff = (1.0 / step).min(1.0) * 0.95;
        let reach = LOBES / cutoff;
        let length = (self.samples.len() as f64 / step) as usize;
        let samples = (0..length).map(|i| {
            let center = i as f64 * step;
            let first = (center - reach).ceil().max(0.0) as usize;
            let last = ((center + reach) as usize).min(self.samples.len() - 1);
            let mut sum = 0.0;
            for (j, sample) in self.samples[first..=last].iter().enumerate() {
                let distance = (first + j) as f64 - center;
                let x = std::f64::consts::PI * distance * cutoff;
                let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * distance / reach).cos();
                sum += f64::from(*sample) * sinc * window;
            }
            (sum * cutoff) as f32
        });
        Self { samples: samples.collect(), rate }
    }

    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / self.rate.max(1) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f32, rate: u32) -> Sound {
        let sample = |i| (std::f32::consts::TAU * frequency * i as f32 / rate as f32).sin();
        Sound { samples: (0..rate).map(sample).collect(), rate }
    }

    #[test]
    fn resampling_keeps_speech_and_removes_what_does_not_fit() {
        for (from, to) in [(48_000, 16_000), (44_100, 16_000), (16_000, 48_000)] {
            let result = tone(440.0, from).resampled(to);
            let expected = tone(440.0, to);
            assert_eq!(result.samples.len(), to as usize);
            let middle = to as usize / 4..to as usize / 2;
            let error =
                result.samples[middle.clone()].iter().zip(&expected.samples[middle]).map(|(a, b)| (a - b).abs());
            assert!(error.fold(0.0, f32::max) < 0.01, "{from} to {to}");
        }
        let hiss = tone(12_000.0, 48_000).resampled(16_000);
        assert!(hiss.samples[1000..15_000].iter().all(|sample| sample.abs() < 0.01));
    }
}
