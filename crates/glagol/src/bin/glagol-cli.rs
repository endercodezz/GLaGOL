//! GLaGOL in the console: the same settings and keys as in the window, but no voice.

use std::io::{BufRead, IsTerminal, Write};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use tokio_util::sync::CancellationToken;

use glagol::auth::{Login, SIGN_OUT_NOT_CONFIRMED};
use glagol::brain::{Access, Brain, Event};
use glagol::engine::{default_model, endpoint_of};
use glagol::journal::{self, By, Journal, Record};
use glagol::llm::{Client, Endpoint};
use glagol::settings::{Engine, Kind, Settings, Voice};
use glagol::storage;
use glagol::tools::Hands;
use glagol::voice::parts::{Part, Parts};
use glagol::voice::speak::Synthesizer;

const HELP: &str = "\
GLaGOL: сказано — сделано.

  glagol-cli                 поговорить текстом
  glagol-cli ask <просьба>   выполнить одну просьбу
  glagol-cli models          показать модели выбранного сервиса
  glagol-cli voice           скачать распознавание речи и живой голос
  glagol-cli login           войти через ChatGPT
  glagol-cli logout          выйти из ChatGPT
  glagol-cli windows         показать открытые окна
  glagol-cli read <номер>    показать, что помощник видит в окне

Сервис, модель и ключ выбираются в окне программы GLaGOL.";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => chat(None).await,
        Some("ask") if args.len() > 1 => chat(Some(args[1..].join(" "))).await,
        Some("models") => models().await,
        Some("voice") => voice().await,
        Some("login") => {
            println!("Открываю браузер. Войди в ChatGPT и разреши доступ, потом вернись сюда.");
            let mut login = Login::locate()?;
            login.sign_in().await?;
            let model = use_chatgpt(login).await?;
            println!("Готово, вход выполнен. Отвечает {model}.");
            Ok(())
        }
        Some("logout") => {
            let confirmed = Login::locate()?.sign_out().await?;
            println!("{}", if confirmed { "Вышел." } else { SIGN_OUT_NOT_CONFIRMED });
            Ok(())
        }
        #[cfg(windows)]
        Some("windows") => {
            println!("{}", glagol::tools::windows::list(&glagol::desktop::windows()));
            Ok(())
        }
        #[cfg(windows)]
        Some("read") if args.len() == 2 => {
            let window = args[1].parse().context("Номер окна покажет команда glagol-cli windows")?;
            println!("{}", glagol::desktop::Desktop::new()?.read(window)?);
            Ok(())
        }
        Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("{HELP}"),
    }
}

/// The provider chosen in the settings.
struct Chosen {
    settings: Settings,
    login: Option<Login>,
}

impl Chosen {
    fn load() -> Result<Self> {
        let (settings, notice) = Settings::load(&storage::data_dir()?);
        if let Some(notice) = notice {
            eprintln!("{notice}");
        }
        Ok(Self { settings, login: None })
    }

    async fn find(&mut self) -> Result<Endpoint> {
        let provider = self.settings.current().context("Сначала подключи модель в окне GLaGOL")?;
        endpoint_of(provider, &mut self.login).await
    }
}

impl Access for Chosen {
    async fn endpoint(&mut self) -> Result<Endpoint> {
        let endpoint = self.find().await?;
        if endpoint.model.is_empty() {
            bail!("Сначала выбери модель в окне GLaGOL");
        }
        Ok(endpoint)
    }
}

/// After the sign-in ChatGPT answers at once, without a visit to the window.
async fn use_chatgpt(login: Login) -> Result<String> {
    let mut chosen = Chosen::load()?;
    chosen.login = Some(login);
    chosen.settings.use_chatgpt();
    let endpoint = chosen.find().await?;
    let provider = chosen.settings.providers.iter_mut().find(|p| p.kind == Kind::ChatGpt).context("no provider")?;
    if provider.model.is_empty() {
        provider.model = default_model(Kind::ChatGpt, &Client::new()?.models(&endpoint).await?);
    }
    let model = provider.model.clone();
    chosen.settings.save(&storage::data_dir()?)?;
    Ok(model)
}

async fn models() -> Result<()> {
    let endpoint = Chosen::load()?.find().await?;
    for model in Client::new()?.models(&endpoint).await? {
        println!("{} {}", if model.id == endpoint.model { "*" } else { " " }, model.id);
    }
    Ok(())
}

/// Downloads what is missing and continues after a break.
async fn voice() -> Result<()> {
    let parts = Parts::new(&storage::data_dir()?);
    for (part, name) in [(Part::Ears, "Распознавание речи"), (Part::Voice, "Живой голос")] {
        let mut shown = None;
        parts
            .download(part, &CancellationToken::new(), |done| {
                let percent = (done * 100.0) as u32;
                if shown.replace(percent) != Some(percent) {
                    print!("\r{name}: {percent} %");
                    let _ = std::io::stdout().flush();
                }
            })
            .await?;
        println!("\r{name}: готово");
    }
    let voice = Voice { engine: Engine::Neural, ..Voice::default() };
    let mut synthesizer = Synthesizer::new(parts);
    synthesizer.prepare(&voice)?;
    let start = Instant::now();
    let sound = synthesizer.say("Готово, теперь я говорю живым голосом.", &voice)?;
    println!("Проверка: {:.1} с речи за {:.1} с", sound.seconds(), start.elapsed().as_secs_f32());
    Ok(())
}

async fn chat(single: Option<String>) -> Result<()> {
    let mut chosen = Chosen::load()?;
    let endpoint = chosen.endpoint().await?;
    let name = chosen.settings.name.clone();
    let mut brain = Brain::new(Hands::new(Box::new(confirm)), &name)?;
    if let Some(request) = single {
        return say(&mut brain, &mut chosen, &request).await;
    }
    println!("{name} на связи, модель {}. Пиши просьбу, «выход» — закончить.", endpoint.model);
    let stdin = std::io::stdin();
    loop {
        print!("\n> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            return Ok(());
        }
        match line.trim() {
            "" => {}
            "выход" | "exit" => return Ok(()),
            request => {
                if let Err(error) = say(&mut brain, &mut chosen, request).await {
                    eprintln!("{error:#}");
                }
            }
        }
    }
}

/// Without a person at the keyboard every risky action is refused.
fn confirm(question: &str, _: &CancellationToken) -> bool {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return false;
    }
    print!("\n{question} (да/нет) ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    stdin.lock().read_line(&mut answer).is_ok() && ["да", "yes"].contains(&answer.trim().to_lowercase().as_str())
}

async fn say(brain: &mut Brain<Hands>, chosen: &mut Chosen, request: &str) -> Result<()> {
    let (now, start) = (brain.tools.journal.clone(), Instant::now());
    now.begin(chosen.settings.journal.then(|| Record::new(request, By::Typing)));
    let result = brain
        .turn(chosen, request, &CancellationToken::new(), |event| {
            match event {
                Event::Text(text) => print!("{text}"),
                Event::Step(step) => println!("\n[{step}]"),
                Event::StepEnd(true) => {}
                Event::Thought { model, took, worked } => now.thought(model, took, worked),
                Event::StepEnd(false) => println!("[не получилось]"),
                Event::TalkOnly => println!("[Эта модель не умеет пользоваться инструментами и будет только говорить]"),
            }
            let _ = std::io::stdout().flush();
        })
        .await;
    println!();
    if let Some(record) = now.end() {
        let why = result.as_ref().err().map(journal::reason);
        let end = if why.is_some() { "failed" } else { "done" };
        Journal::new(&storage::data_dir()?).write(&Record { ms: journal::ms(start.elapsed()), end, why, ..record })?;
    }
    result.map(|_| ())
}
