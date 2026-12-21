//! Speech to text with GigaAM v4 (MIT, SaluteDevices). Russian and English.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use ort::session::Session;
use ort::value::TensorRef;

use super::parts::{Part, Parts};
use super::{Sound, onnx};

const RATE: u32 = 16_000;
const WINDOW: usize = 320;
const HOP: usize = 160;
const BINS: usize = WINDOW / 2 + 1;
const MELS: usize = 64;

pub struct Recognizer {
    session: Session,
    letters: Vec<String>,
    blank: usize,
    features: Features,
}

impl Recognizer {
    pub fn open(parts: &Parts) -> Result<Self> {
        if !parts.has(Part::Ears) {
            bail!("Модель распознавания речи ещё не скачана");
        }
        let folder = parts.folder(Part::Ears);
        let letters = read_letters(&folder.join("vocab.txt"))?;
        let blank = letters.iter().position(|letter| letter == "<blk>").context("no blank in the vocabulary")?;
        Ok(Self { session: onnx::open(parts, &folder.join("model.onnx"))?, letters, blank, features: Features::new() })
    }

    pub fn text(&mut self, sound: Sound) -> Result<String> {
        let sound = sound.resampled(RATE);
        if sound.samples.len() < WINDOW {
            return Ok(String::new());
        }
        let (features, frames) = self.features.of(&sound.samples);
        let lengths = [frames as i64];
        let mut run = || {
            let features = TensorRef::from_array_view(([1, MELS, frames], &*features))?;
            let lengths = TensorRef::from_array_view(([1], &lengths[..]))?;
            let outputs = self.session.run(ort::inputs! { "features" => features, "feature_lengths" => lengths })?;
            let (shape, scores) = outputs["e2e_log_probs"].try_extract_tensor::<f32>()?;
            Ok((shape[2] as usize, scores.to_vec()))
        };
        let (classes, scores) = run().map_err(|error: ort::Error| anyhow!("Речь не распозналась: {error}"))?;
        let best = scores.chunks_exact(classes).map(|step| {
            step.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(self.blank, |(index, _)| index)
        });
        let mut text = String::new();
        let mut previous = self.blank;
        for index in best {
            if index != previous && index != self.blank {
                text.push_str(self.letters.get(index).map_or("", String::as_str));
            }
            previous = index;
        }
        Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

/// Lines look like "а 110"; "▁" is a space.
fn read_letters(path: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(path)?;
    let letter = |line: &str| Some(line.rsplit_once(' ')?.0.replace('▁', " "));
    text.lines().map(|line| letter(line).context("the vocabulary is damaged")).collect()
}

/// How loud the sound is at every moment in 64 bands, as the ear hears them.
struct Features {
    window: Vec<f32>,
    cos: Vec<f32>,
    sin: Vec<f32>,
    /// For every band: the first bin and the weights.
    bands: Vec<(usize, Vec<f32>)>,
}

impl Features {
    fn new() -> Self {
        let turn = |i: usize| std::f64::consts::TAU * i as f64 / WINDOW as f64;
        let hertz = |bin: usize| f64::from(RATE) / 2.0 * bin as f64 / (BINS - 1) as f64;
        let to_mel = |hertz: f64| 2595.0 * (1.0 + hertz / 700.0).log10();
        let to_hertz = |mel: f64| 700.0 * (10_f64.powf(mel / 2595.0) - 1.0);
        let top = to_mel(f64::from(RATE) / 2.0);
        let edge = |i: usize| to_hertz(top * i as f64 / (MELS + 1) as f64);
        let bands = (0..MELS).map(|band| {
            let (left, center, right) = (edge(band), edge(band + 1), edge(band + 2));
            let weight = |bin| ((hertz(bin) - left) / (center - left)).min((right - hertz(bin)) / (right - center));
            let first = (0..BINS).find(|bin| weight(*bin) > 0.0).unwrap_or(0);
            let weights = (first..BINS).map(weight).take_while(|weight| *weight > 0.0).map(|w| w as f32);
            (first, weights.collect())
        });
        Self {
            window: (0..WINDOW).map(|i| (0.5 - 0.5 * turn(i).cos()) as f32).collect(),
            cos: (0..WINDOW).map(|i| turn(i).cos() as f32).collect(),
            sin: (0..WINDOW).map(|i| turn(i).sin() as f32).collect(),
            bands: bands.collect(),
        }
    }

    /// Returns bands × frames.
    fn of(&self, samples: &[f32]) -> (Vec<f32>, usize) {
        let frames = (samples.len() - WINDOW) / HOP + 1;
        let mut features = vec![0.0; MELS * frames];
        let mut power = [0.0_f32; BINS];
        let mut frame = [0.0_f32; WINDOW];
        for index in 0..frames {
            let start = index * HOP;
            for (i, value) in frame.iter_mut().enumerate() {
                *value = samples[start + i] * self.window[i];
            }
            for (bin, power) in power.iter_mut().enumerate() {
                let (mut re, mut im, mut angle) = (0.0, 0.0, 0);
                for value in frame {
                    re += value * self.cos[angle];
                    im -= value * self.sin[angle];
                    angle += bin;
                    if angle >= WINDOW {
                        angle -= WINDOW;
                    }
                }
                *power = re * re + im * im;
            }
            for (band, (first, weights)) in self.bands.iter().enumerate() {
                let energy: f32 = weights.iter().zip(&power[*first..]).map(|(w, p)| w * p).sum();
                features[band * frames + index] = energy.clamp(1e-9, 1e9).ln();
            }
        }
        (features, frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_loudest_in_its_own_band() {
        let tone: Vec<f32> =
            (0..RATE).map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin()).collect();
        let features = Features::new();
        let (values, frames) = features.of(&tone);
        assert_eq!(frames, 99);
        let loudest = (0..MELS).max_by(|a, b| values[a * frames].total_cmp(&values[b * frames])).unwrap();
        let (first, weights) = &features.bands[loudest];
        assert!((*first..first + weights.len()).contains(&(1000 * WINDOW / RATE as usize)));
    }

    #[test]
    fn silence_is_not_an_infinity() {
        assert!(Features::new().of(&[0.0; 800]).0.iter().all(|value| value.is_finite()));
    }
}
