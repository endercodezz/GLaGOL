//! GLaGOL: sign in with ChatGPT and act on text requests in Windows programs.

mod apps;
mod auth;
mod brain;
mod desktop;
mod safety;
mod sse;
mod tools;

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result, bail};

use auth::{Login, Tokens};
use brain::{Api, Brain, pick_model};
use tools::WindowsTools;

const DEFAULT_NAME: &str = "Говорун";
const HELP: &str = "\
GLaGOL: сказано — сделано.

  glagol                 поговорить текстом
  glagol ask <просьба>   выполнить одну просьбу
  glagol login           войти через ChatGPT
  glagol models          показать доступные модели
  glagol logout          выйти
  glagol windows         показать открытые окна
  glagol read <номер>    показать, что помощник видит в окне

Модель можно выбрать переменной GLAGOL_MODEL, имя помощника — GLAGOL_NAME.";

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
        Some("login") => sign_in(&mut Login::locate()?).await,
        Some("models") => {
            let token = Login::locate()?.token().await?;
            let models = Api::new()?.models(&token).await?;
            let chosen = pick_model(&models, wanted_model().as_deref())?;
            for model in &models {
                let mark = if model.slug == chosen.slug { "*" } else { " " };
                println!("{mark} {}  ({})", model.name, model.slug);
            }
            Ok(())
        }
        Some("logout") => {
            Login::locate()?.sign_out().await?;
            println!("Вышел.");
            Ok(())
        }
        Some("windows") => {
            println!("{}", tools::list(&desktop::windows()));
            Ok(())
        }
        Some("read") if args.len() == 2 => {
            let window = args[1].parse().context("Номер окна покажет команда glagol windows")?;
            println!("{}", WindowsTools::new(confirm).read(window)?);
            Ok(())
        }
        Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("{HELP}"),
    }
}

fn wanted_model() -> Option<String> {
    std::env::var("GLAGOL_MODEL").ok().filter(|m| !m.is_empty())
}

async fn sign_in(login: &mut Login) -> Result<()> {
    println!("Открываю браузер. Войди в ChatGPT и разреши доступ, потом вернись сюда.");
    login.sign_in().await?;
    println!("Готово, вход выполнен.");
    Ok(())
}

async fn chat(single: Option<String>) -> Result<()> {
    let mut login = Login::locate()?;
    if !login.is_ready().await? {
        sign_in(&mut login).await?;
    }
    let api = Api::new()?;
    let models = api.models(&login.token().await?).await?;
    let model = pick_model(&models, wanted_model().as_deref())?.slug.clone();
    let name = std::env::var("GLAGOL_NAME").ok().filter(|n| !n.is_empty()).unwrap_or(DEFAULT_NAME.into());
    let mut brain = Brain { api, tokens: login, tools: WindowsTools::new(confirm), model, name, history: Vec::new() };

    if let Some(request) = single {
        return say(&mut brain, &request).await;
    }
    println!("{} на связи, модель {}. Пиши просьбу, «выход» — закончить.", brain.name, brain.model);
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
                if let Err(error) = say(&mut brain, request).await {
                    eprintln!("{error:#}");
                }
            }
        }
    }
}

/// Without a person at the keyboard every risky action is refused.
fn confirm(question: &str) -> bool {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return false;
    }
    print!("\n{question} (да/нет) ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    stdin.lock().read_line(&mut answer).is_ok() && ["да", "yes"].contains(&answer.trim().to_lowercase().as_str())
}

async fn say(brain: &mut Brain<Login, WindowsTools>, request: &str) -> Result<()> {
    let result = brain
        .turn(request, |text| {
            print!("{text}");
            let _ = std::io::stdout().flush();
        })
        .await;
    println!();
    result
}
