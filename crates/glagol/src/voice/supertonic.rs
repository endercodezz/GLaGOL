//! Text to speech with Supertonic 3.
//!
//! The order of the steps and the text rules follow `rust/src/helper.rs` from
//! https://github.com/supertone-inc/supertonic, commit .
//! MIT License, Copyright (c) 2025 Supertone Inc., see `LICENSES/supertonic-MIT.txt`.

use anyhow::{Context, Result, anyhow, bail};
use ort::session::Session;
use ort::value::TensorRef;
use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use super::parts::{Part, Parts, STYLES};
use super::{Sound, onnx};

const RATE: u32 = 44_100;
/// Samples in one step of the latent sound.
const CHUNK: usize = 512 * 6;
const LATENT: usize = 24 * 6;
/// More steps sound cleaner and take longer.
const STEPS: usize = 8;

pub struct Supertonic {
    letters: Vec<i64>,
    duration: Session,
    encoder: Session,
    estimator: Session,
    vocoder: Session,
    style: Style,
    parts: Parts,
}

struct Style {
    name: String,
    sound: Vec<f32>,
    pace: Vec<f32>,
}

const SOUND_SHAPE: [usize; 3] = [1, 50, 256];
const PACE_SHAPE: [usize; 3] = [1, 8, 16];

impl Style {
    fn open(parts: &Parts, name: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Values {
            data: Vec<Vec<Vec<f32>>>,
        }
        #[derive(Deserialize)]
        struct File {
            style_ttl: Values,
            style_dp: Values,
        }
        // The name comes from the settings file and must not lead to another folder.
        let name = STYLES.into_iter().find(|known| *known == name).unwrap_or("M1");
        let path = parts.folder(Part::Voice).join(format!("{name}.json"));
        let file: File = crate::storage::read_json(&path)?.context("Нет файла голоса")?;
        let flat = |values: Values| values.data.into_iter().flatten().flatten().collect::<Vec<_>>();
        let style = Self { name: name.into(), sound: flat(file.style_ttl), pace: flat(file.style_dp) };
        let fits = |values: &[f32], shape: [usize; 3]| values.len() == shape.iter().product::<usize>();
        if !fits(&style.sound, SOUND_SHAPE) || !fits(&style.pace, PACE_SHAPE) {
            bail!("Файл голоса повреждён");
        }
        Ok(style)
    }
}

impl Supertonic {
    pub fn open(parts: &Parts, style: &str) -> Result<Self> {
        if !parts.has(Part::Voice) {
            bail!("Нейронный голос ещё не скачан");
        }
        let folder = parts.folder(Part::Voice);
        let open = |name: &str| onnx::open(parts, &folder.join(name));
        Ok(Self {
            letters: crate::storage::read_json(&folder.join("unicode_indexer.json"))?.context("Нет таблицы букв")?,
            duration: open("duration_predictor.onnx")?,
            encoder: open("text_encoder.onnx")?,
            estimator: open("vector_estimator.onnx")?,
            vocoder: open("vocoder.onnx")?,
            style: Style::open(parts, style)?,
            parts: parts.clone(),
        })
    }

    pub fn say(&mut self, text: &str, style: &str, speed: f32) -> Result<Sound> {
        if self.style.name != style && STYLES.contains(&style) {
            self.style = Style::open(&self.parts, style)?;
        }
        let letters: Vec<i64> =
            prepare(text).chars().map(|c| self.letters.get(c as usize).copied().unwrap_or(-1)).collect();
        let samples = self.synthesize(&letters, speed).map_err(|error| anyhow!("Голос не сработал: {error}"))?;
        Ok(Sound { samples, rate: RATE })
    }

    fn synthesize(&mut self, letters: &[i64], speed: f32) -> ort::Result<Vec<f32>> {
        let count = letters.len();
        let text_mask = vec![1.0_f32; count];
        // Never clone a tensor: `ort` copies it with a hidden model, and two copies at once lock each other.
        let text_ids = TensorRef::from_array_view(([1, count], letters))?;
        let text_mask = TensorRef::from_array_view(([1, 1, count], &*text_mask))?;
        let sound_style = TensorRef::from_array_view((SOUND_SHAPE, &*self.style.sound))?;
        let pace_style = TensorRef::from_array_view((PACE_SHAPE, &*self.style.pace))?;

        let seconds = {
            let outputs = self.duration.run(ort::inputs! {
                "text_ids" => &*text_ids, "style_dp" => &*pace_style, "text_mask" => &*text_mask
            })?;
            let (_, duration) = outputs["duration"].try_extract_tensor::<f32>()?;
            // A damaged model must not ask for hours of sound.
            (duration.first().copied().unwrap_or(0.0) / speed).clamp(0.1, 60.0)
        };
        let outputs = self.encoder.run(ort::inputs! {
            "text_ids" => &*text_ids, "style_ttl" => &*sound_style, "text_mask" => &*text_mask
        })?;
        let (shape, meaning) = outputs["text_emb"].try_extract_tensor::<f32>()?;
        let meaning_shape = [shape[0] as usize, shape[1] as usize, shape[2] as usize];

        let length = (seconds * RATE as f32) as usize;
        let steps = length.div_ceil(CHUNK);
        let latent_mask = vec![1.0_f32; steps];
        let total = [STEPS as f32];
        let mut latent: Vec<f32> = (0..LATENT * steps).map(|_| normal()).collect();
        for step in 0..STEPS {
            let current = [step as f32];
            let outputs = self.estimator.run(ort::inputs! {
                "noisy_latent" => TensorRef::from_array_view(([1, LATENT, steps], &*latent))?,
                "text_emb" => TensorRef::from_array_view((meaning_shape, meaning))?,
                "style_ttl" => &*sound_style,
                "latent_mask" => TensorRef::from_array_view(([1, 1, steps], &*latent_mask))?,
                "text_mask" => &*text_mask,
                "current_step" => TensorRef::from_array_view(([1], &current[..]))?,
                "total_step" => TensorRef::from_array_view(([1], &total[..]))?
            })?;
            let cleaner = outputs["denoised_latent"].try_extract_tensor::<f32>()?.1.to_vec();
            drop(outputs);
            latent = cleaner;
        }
        let outputs = self.vocoder.run(ort::inputs! {
            "latent" => TensorRef::from_array_view(([1, LATENT, steps], &*latent))?
        })?;
        let mut samples = outputs["wav_tts"].try_extract_tensor::<f32>()?.1.to_vec();
        samples.truncate(length);
        Ok(samples)
    }
}

/// A random number from the normal distribution.
fn normal() -> f32 {
    let radius = (-2.0 * (1.0 - fastrand::f64()).ln()).sqrt();
    (radius * (std::f64::consts::TAU * fastrand::f64()).cos()) as f32
}

fn prepare(text: &str) -> String {
    let is_russian = text.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'));
    let language = if is_russian { "ru" } else { "en" };
    let mut line = String::new();
    for c in text.nfkd() {
        let c = match c {
            '–' | '—' | '‑' => '-',
            '«' | '»' | '“' | '”' | '„' => '"',
            '‘' | '’' | '´' | '`' => '\'',
            '[' | ']' | '|' | '/' | '#' | '_' | '\\' => ' ',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if matches!(c, ',' | '.' | '!' | '?' | ';' | ':') && line.ends_with(' ') {
            line.pop();
        }
        if c != ' ' || !line.ends_with(' ') {
            line.push(c);
        }
    }
    let line = line.trim();
    let end = if line.ends_with(['.', '!', '?', ';', ':', ',', '"', '\'', ')', '…']) { "" } else { "." };
    format!("<{language}>{line}{end}</{language}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_text_as_the_model_expects() {
        assert_eq!(prepare("«Да» — сказал  он !"), "<ru>\"Да\" - сказал он!</ru>");
        assert_eq!(prepare("Hello/world"), "<en>Hello world.</en>");
        assert!(prepare("й").contains('\u{306}'));
    }

    #[test]
    fn noise_is_normal() {
        let values: Vec<f32> = (0..20_000).map(|_| normal()).collect();
        let mean = values.iter().sum::<f32>() / 20_000.0;
        let spread = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 20_000.0;
        assert!(mean.abs() < 0.05 && (spread - 1.0).abs() < 0.05, "{mean} {spread}");
    }
}
