//! The whole way of speech with real models: text → sound → text.
//! Downloads about 700 MB on the first run: `cargo test --release --test speech -- --ignored`.

use std::time::Instant;

use glagol::settings::{Engine, Voice};
use glagol::storage::data_dir;
use glagol::voice::parts::{Part, Parts};
use glagol::voice::recognize::Recognizer;
use glagol::voice::speak::Synthesizer;
use tokio_util::sync::CancellationToken;

fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace('ё', "е");
    text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

#[tokio::test]
#[ignore = "downloads speech models"]
async fn hears_what_it_says() {
    let parts = Parts::new(&data_dir().unwrap());
    for part in [Part::Ears, Part::Voice] {
        parts.download(part, &CancellationToken::new(), |_| {}).await.unwrap();
        assert!(parts.has(part));
    }
    let start = Instant::now();
    let mut recognizer = Recognizer::open(&parts).unwrap();
    println!("ears are ready in {:.1?}", start.elapsed());
    let mut synthesizer = Synthesizer::new(parts);
    let mut voices = vec![(Engine::Neural, "M1"), (Engine::Neural, "F1")];
    if cfg!(windows) {
        voices.push((Engine::System, ""));
    }
    for (engine, style) in voices {
        let voice = Voice { engine, style: style.into(), ..Voice::default() };
        for text in [
            "Привет! Я твой голосовой помощник.",
            "Открываю браузер и ищу видео про чёрные дыры.",
            "Готово, письмо отправлено, а музыка играет дальше.",
        ] {
            let start = Instant::now();
            let sound = synthesizer.say(text, &voice).unwrap();
            let (length, spoken) = (sound.seconds(), start.elapsed());
            let start = Instant::now();
            let heard = recognizer.text(sound).unwrap();
            println!(
                "{engine:?} {style}: {length:.1} s of sound in {spoken:.1?}, heard in {:.1?}: {heard}",
                start.elapsed()
            );
            let (said, heard) = (words(text), words(&heard));
            let right = said.iter().filter(|word| heard.contains(word)).count();
            assert!(right * 10 >= said.len() * 8, "said {said:?}, heard {heard:?}");
        }
    }
}
