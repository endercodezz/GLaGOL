//! The voice that comes with Windows.

use anyhow::{Context, Result, bail};
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::DataReader;
use windows::core::HSTRING;

use super::Sound;

pub struct System(SpeechSynthesizer);

impl System {
    pub fn open() -> Result<Self> {
        let voices = SpeechSynthesizer::AllVoices().context("Голоса Windows недоступны")?;
        let russian =
            voices.into_iter().find(|voice| voice.Language().is_ok_and(|l| l.to_string_lossy().starts_with("ru")));
        let Some(voice) = russian else {
            bail!("В Windows нет русского голоса. Скачай нейронный голос в настройках");
        };
        let synthesizer = SpeechSynthesizer::new()?;
        synthesizer.SetVoice(&voice)?;
        Ok(Self(synthesizer))
    }

    pub fn say(&self, text: &str, speed: f32) -> Result<Sound> {
        self.0.Options()?.SetSpeakingRate(f64::from(speed))?;
        let stream = self.0.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut bytes = vec![0; size as usize];
        reader.ReadBytes(&mut bytes)?;
        read_wav(&bytes).context("Windows вернула непонятный звук")
    }
}

/// 16-bit sound with any number of channels.
fn read_wav(bytes: &[u8]) -> Option<Sound> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut format) = (12, None);
    loop {
        let size = u32_at(at + 4)? as usize;
        let start = at + 8;
        match bytes.get(at..at + 4)? {
            b"fmt " => format = Some((u16_at(start + 2)?, u32_at(start + 4)?, u16_at(start + 14)?)),
            b"data" => {
                let (channels, rate, bits) = format?;
                if bits != 16 || channels == 0 {
                    return None;
                }
                let data = &bytes[start..start.saturating_add(size).min(bytes.len())];
                let samples: Vec<f32> =
                    data.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
                let channels = usize::from(channels);
                let mono = samples.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32);
                return Some(Sound { samples: mono.collect(), rate });
            }
            _ => {}
        }
        at = start + size + size % 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_whole_files() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
        wav.extend(16_000_u32.to_le_bytes());
        wav.extend([0, 0, 0, 0, 4, 0, 16, 0]);
        wav.extend(b"data\x04\0\0\0\0\x40\0\0");
        let sound = read_wav(&wav).unwrap();
        assert_eq!((sound.rate, sound.samples), (16_000, vec![0.25]));
        for length in 0..36 {
            assert!(read_wav(&wav[..length]).is_none());
        }
    }
}
