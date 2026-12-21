//! Speech models are too big for the installer. They are downloaded once,
//! when the user asks, and checked against known sums.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// GigaAM v4: Russian and English speech to text.
    Ears,
    /// Supertonic 3: text to speech.
    Voice,
}

struct File {
    name: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
    /// The file is an archive, and this is the only entry that is needed.
    entry: Option<&'static str>,
}

macro_rules! file {
    ($base:expr, $path:literal, $name:literal, $size:literal, $sum:literal) => {
        File { name: $name, url: concat!($base, $path), size: $size, sha256: $sum, entry: None }
    };
}

macro_rules! gigaam {
    () => {
        "https://huggingface.co/istupakov/gigaam-v4-onnx/resolve/ca06ac6f19de8e321a12e6a7804fc0975a04d293/"
    };
}

macro_rules! supertonic {
    () => {
        "https://huggingface.co/Supertone/supertonic-3/resolve/3cadd1ee6394adea1bd021217a0e650ede09a323/"
    };
}

/// ONNX Runtime by Microsoft, MIT. The archive is the official package from PyPI.
#[cfg(all(windows, target_arch = "x86_64"))]
const RUNTIME: Option<File> = Some(File {
    name: "onnxruntime-1.32.0.dll",
    url: "https://files.pythonhosted.org/packages/6f/ee/a776ccc71ba54de3739c20c7c815d9695c55db1d08e2b3c621452676c23f/onnxruntime-1.32.0-cp313-cp313-win_amd64.whl",
    size: 16_697_937,
    sha256: "c7f9aa98036ba2a47aa041a4a8c6d0a1f7bfe1bde44c131dcd15ce334f2f148d",
    entry: Some("onnxruntime/capi/onnxruntime.dll"),
});
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const RUNTIME: Option<File> = Some(File {
    name: "libonnxruntime-1.32.0.so",
    url: "https://files.pythonhosted.org/packages/92/74/1f7c51522822e93aa91f633ebcd75688e2deebeca5901b2e6da8a8c5ad7c/onnxruntime-1.32.0-cp313-cp313-manylinux_2_28_x86_64.whl",
    size: 27_780_404,
    sha256: "02ea12a28c069ea8510093d95a7f6ff8126bfd9fc5c0d3381c03b80fb2b424ba",
    entry: Some("onnxruntime/capi/libonnxruntime.so.1.32.0"),
});
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const RUNTIME: Option<File> = Some(File {
    name: "libonnxruntime-1.32.0.dylib",
    url: "https://files.pythonhosted.org/packages/f1/0c/97eb4ac42266545d7630e8231f8cc969f5c3f144d2ee6cb568ef45f81360/onnxruntime-1.32.0-cp313-cp313-macosx_14_0_arm64.whl",
    size: 22_518_865,
    sha256: "27bf5dad46355a8a435c9c4e1556464d99ca834ea44e0f452909712068b8821b",
    entry: Some("onnxruntime/capi/libonnxruntime.1.32.0.dylib"),
});
#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
const RUNTIME: Option<File> = None;

const EARS: &[File] = &[
    file!(
        gigaam!(),
        "v4_ctc_e2e_vocab.txt",
        "vocab.txt",
        843,
        "c6a37fab667d53c37e66835c90083808daa116c3993c5e93ce518b5a3896de6e"
    ),
    file!(
        gigaam!(),
        "v4_ctc.int8.onnx",
        "model.onnx",
        250_327_515,
        "a04c2a07281a90761390fba587c53770ceb8b0888fce43b3f0e1e4ddfe800190"
    ),
];

const VOICE: &[File] = &[
    file!(
        supertonic!(),
        "LICENSE",
        "LICENSE.txt",
        15_007,
        "0d944a9110fed9a9602d60e0423a272903e7bd21ab060490774efc77c2275e9f"
    ),
    file!(
        supertonic!(),
        "onnx/unicode_indexer.json",
        "unicode_indexer.json",
        277_676,
        "9bf7346e43883a81f8645c81224f786d43c5b57f3641f6e7671a7d6c493cb24f"
    ),
    file!(
        supertonic!(),
        "onnx/duration_predictor.onnx",
        "duration_predictor.onnx",
        3_700_147,
        "c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db"
    ),
    file!(
        supertonic!(),
        "onnx/text_encoder.onnx",
        "text_encoder.onnx",
        36_416_150,
        "c7befd5ea8c3119769e8a6c1486c4edc6a3bc8365c67621c881bbb774b9902ff"
    ),
    file!(
        supertonic!(),
        "onnx/vector_estimator.onnx",
        "vector_estimator.onnx",
        256_534_781,
        "883ac868ea0275ef0e991524dc64f16b3c0376efd7c320af6b53f5b780d7c61c"
    ),
    file!(
        supertonic!(),
        "onnx/vocoder.onnx",
        "vocoder.onnx",
        101_424_195,
        "085de76dd8e8d5836d6ca66826601f615939218f90e519f70ee8a36ed2a4c4ba"
    ),
    file!(
        supertonic!(),
        "voice_styles/F1.json",
        "F1.json",
        292_046,
        "bbdec6ee00231c2c742ad05483df5334cab3b52fda3ba38e6a07059c4563dbc2"
    ),
    file!(
        supertonic!(),
        "voice_styles/F2.json",
        "F2.json",
        292_423,
        "7c722c6a72707b1a77f035d67f0d1351ba187738e06f7683e8c72b1df3477fc6"
    ),
    file!(
        supertonic!(),
        "voice_styles/F3.json",
        "F3.json",
        290_794,
        "12f6ef2573baa2defa1128069cb59f203e3ab67c92af77b42df8a0e3a2f7c6ab"
    ),
    file!(
        supertonic!(),
        "voice_styles/F4.json",
        "F4.json",
        291_808,
        "c2fa764c1225a76dfc3e2c73e8aa4f70d9ee48793860eb34c295fff01c2e032b"
    ),
    file!(
        supertonic!(),
        "voice_styles/F5.json",
        "F5.json",
        291_479,
        "45966e73316415626cf41a7d1c6f3b4c70dbc1ba2bee5c1978ef0ce33244fc8d"
    ),
    file!(
        supertonic!(),
        "voice_styles/M1.json",
        "M1.json",
        291_748,
        "e35604687f5d23694b8e91593a93eec0e4eca6c0b02bb8ed69139ab2ea6b0a5b"
    ),
    file!(
        supertonic!(),
        "voice_styles/M2.json",
        "M2.json",
        292_055,
        "b76cbf62bac707c710cf0ae5aba5e31eea1a6339a9734bfae33ab98499534a50"
    ),
    file!(
        supertonic!(),
        "voice_styles/M3.json",
        "M3.json",
        290_198,
        "ea1ac35ccb91b0d7ecad533a2fbd0eec10c91513d8951e3b25fbba99954e159b"
    ),
    file!(
        supertonic!(),
        "voice_styles/M4.json",
        "M4.json",
        291_522,
        "ca8eefad4fcd989c9379032ff3e50738adc547eeb5e221b82593a6d7b3bac303"
    ),
    file!(
        supertonic!(),
        "voice_styles/M5.json",
        "M5.json",
        291_469,
        "dd22b92740314321f8ae11c5e87f8dd60d060f15dd3a632b5adf77f471f77af2"
    ),
];

pub const STYLES: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "M1", "M2", "M3", "M4", "M5"];

impl Part {
    fn files(self) -> impl Iterator<Item = &'static File> {
        let own = match self {
            Self::Ears => EARS,
            Self::Voice => VOICE,
        };
        const LIBRARY: &Option<File> = &RUNTIME;
        LIBRARY.iter().chain(own)
    }

    fn folder(self) -> &'static str {
        match self {
            Self::Ears => "gigaam-v4",
            Self::Voice => "supertonic-3",
        }
    }
}

/// The folder with downloaded parts.
#[derive(Clone)]
pub struct Parts(PathBuf);

impl Parts {
    pub fn new(data: &Path) -> Self {
        Self(data.join("models"))
    }

    pub fn folder(&self, part: Part) -> PathBuf {
        self.0.join(part.folder())
    }

    pub fn runtime(&self) -> Result<PathBuf> {
        let file = RUNTIME.as_ref().context("Для этого компьютера нет движка речи")?;
        Ok(self.0.join(file.name))
    }

    fn place(&self, part: Part, file: &File) -> PathBuf {
        if file.entry.is_some() { self.0.join(file.name) } else { self.folder(part).join(file.name) }
    }

    fn is_ready(&self, part: Part, file: &File) -> bool {
        // An unpacked file appears only after its archive was checked.
        std::fs::metadata(self.place(part, file)).is_ok_and(|m| file.entry.is_some() || m.len() == file.size)
    }

    pub fn has(&self, part: Part) -> bool {
        RUNTIME.is_some() && part.files().all(|file| self.is_ready(part, file))
    }

    /// How much the whole part weighs, in bytes.
    pub fn size(part: Part) -> u64 {
        part.files().map(|file| file.size).sum()
    }

    /// Bytes that are still to be downloaded.
    pub fn missing(&self, part: Part) -> u64 {
        part.files().filter(|file| !self.is_ready(part, file)).map(|file| file.size).sum()
    }

    /// Downloads what is missing and continues after a break. `progress` gets a share from 0 to 1.
    pub async fn download(&self, part: Part, stop: &CancellationToken, mut progress: impl FnMut(f32)) -> Result<()> {
        if RUNTIME.is_none() {
            bail!("Для этого компьютера нет движка речи");
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        let total = self.missing(part).max(1) as f32;
        let mut done = 0;
        for file in part.files().filter(|file| !self.is_ready(part, file)) {
            let place = self.place(part, file);
            std::fs::create_dir_all(place.parent().context("no parent folder")?)?;
            let mut report = |bytes: u64| progress((done + bytes) as f32 / total);
            tokio::select! {
                () = stop.cancelled() => bail!("Загрузка остановлена"),
                result = fetch(&http, file, &place, &mut report) => result?,
            }
            done += file.size;
        }
        Ok(())
    }
}

async fn fetch(http: &reqwest::Client, file: &File, place: &Path, report: &mut impl FnMut(u64)) -> Result<()> {
    let draft = place.with_extension("part");
    let mut have = std::fs::metadata(&draft).map_or(0, |m| m.len());
    if have > file.size {
        std::fs::remove_file(&draft)?;
        have = 0;
    }
    if have < file.size {
        let failed = || format!("Не удалось скачать {}. Проверь интернет и попробуй ещё раз", file.name);
        let mut request = http.get(file.url);
        if have > 0 {
            request = request.header("range", format!("bytes={have}-"));
        }
        let mut response = request.send().await.and_then(|r| r.error_for_status()).with_context(failed)?;
        let continues = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut output =
            std::fs::OpenOptions::new().create(true).append(continues).write(true).truncate(!continues).open(&draft)?;
        if !continues {
            have = 0;
        }
        while let Some(chunk) = response.chunk().await.with_context(failed)? {
            output.write_all(&chunk).context("Не удалось записать файл. Хватает ли места на диске?")?;
            have += chunk.len() as u64;
            if have > file.size {
                break;
            }
            report(have);
        }
    }
    let (sum, name, path) = (file.sha256, file.name, draft.clone());
    let matches = tokio::task::spawn_blocking(move || sha256(&path)).await??.eq_ignore_ascii_case(sum);
    if !matches {
        let _ = std::fs::remove_file(&draft);
        bail!("Файл {name} скачался с ошибкой, попробуй ещё раз");
    }
    if let Some(entry) = file.entry {
        let unpacked = place.with_extension("unpacked");
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&draft)?)?;
        std::io::copy(&mut archive.by_name(entry)?, &mut std::fs::File::create(&unpacked)?)?;
        std::fs::rename(&unpacked, place)?;
        drop(archive);
        std::fs::remove_file(&draft)?;
    } else {
        std::fs::rename(&draft, place)?;
    }
    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect());
        }
        hasher.update(&buffer[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::Folder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SUM: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"; // "hello"

    /// Gives "hello" and understands a request for its end.
    async fn server(body: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                let head = String::from_utf8_lossy(&buffer[..n]).to_lowercase();
                let from = head.lines().find_map(|l| l.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse().ok());
                let status = if from.is_some() { "206 Partial" } else { "200 OK" };
                let rest = &body[from.unwrap_or(0)..];
                let reply =
                    format!("HTTP/1.1 {status}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{rest}", rest.len());
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        format!("http://{address}/")
    }

    #[tokio::test]
    async fn continues_after_a_break_and_refuses_a_wrong_file() {
        let folder = Folder::new();
        let place = folder.0.join("file.bin");
        let http = reqwest::Client::new();
        let url = |url: String| &*Box::leak(url.into_boxed_str());
        let good = File { name: "f", url: url(server("hello").await), size: 5, sha256: SUM, entry: None };
        std::fs::write(folder.0.join("file.part"), "he").unwrap();
        fetch(&http, &good, &place, &mut |_| {}).await.unwrap();
        assert_eq!(std::fs::read_to_string(&place).unwrap(), "hello");

        std::fs::remove_file(&place).unwrap();
        let bad = File { url: url(server("hallo").await), ..good };
        assert!(fetch(&http, &bad, &place, &mut |_| {}).await.is_err());
        assert!(!place.exists() && !folder.0.join("file.part").exists());
    }

    #[test]
    fn nothing_is_there_at_first() {
        let folder = Folder::new();
        let parts = Parts::new(&folder.0);
        assert!(!parts.has(Part::Ears));
        assert!(parts.missing(Part::Ears) > 250_000_000);
    }
}
