//! What the assistant can do, as the model sees it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::journal::{self, Step};
use crate::llm::ToolSpec;

#[cfg(windows)]
pub mod windows;

/// The result of a tool for the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub text: String,
    /// `data:image/jpeg;base64,…`
    pub picture: Option<String>,
}

impl From<String> for Output {
    fn from(text: String) -> Self {
        Self { text, picture: None }
    }
}

pub trait Tools {
    fn specs(&self) -> &[ToolSpec];
    /// What the assistant is about to do, for the user.
    fn label(&self, name: &str, arguments: &Value) -> String;
    /// Runs a tool and returns a short result for the model.
    async fn call(&mut self, name: &str, arguments: &Value) -> Result<Output>;
    /// What the last actions changed on the screen. `None` if nothing was done since the last look.
    async fn look(&mut self) -> Option<Output>;
    /// What the model should know about the computer before it starts.
    fn around(&self) -> Option<String> {
        None
    }
}

/// Shows a question to the user and returns true only for a "yes". The token
/// is cancelled when the user stops the assistant and the answer is not needed.
pub type Confirm = Box<dyn FnMut(&str, &CancellationToken) -> bool + Send>;

/// What was done, for the model and for the journal.
struct Done {
    result: Result<Output>,
    about: About,
    /// How long the user thought about the permission.
    asked: Duration,
}

/// The program and the kind of thing an action touches.
#[derive(Default)]
pub(crate) struct About {
    pub app: String,
    pub thing: String,
}

enum Job {
    // Nobody takes the jobs on other systems yet.
    #[cfg_attr(not(windows), allow(dead_code))]
    Call {
        name: String,
        arguments: Value,
        by_user: bool,
        stop: CancellationToken,
        reply: oneshot::Sender<Done>,
    },
    #[cfg_attr(not(windows), allow(dead_code))]
    Look(oneshot::Sender<Option<Output>>),
    NewDialog,
}

/// Tools wait for windows and for the user, so they live in a thread of their own.
pub struct Hands {
    specs: Vec<ToolSpec>,
    jobs: mpsc::Sender<Job>,
    pub journal: journal::Now,
    /// What was done to windows without the model. It has not seen this.
    done: Arc<Mutex<VecDeque<String>>>,
}

impl Hands {
    pub fn new(confirm: Confirm) -> Self {
        let (jobs, queue) = mpsc::channel();
        #[cfg(windows)]
        {
            std::thread::spawn(move || work(&queue, confirm));
            Self { specs: windows::specs(), jobs, journal: Default::default(), done: Default::default() }
        }
        // Other systems have no hands yet: the assistant only talks there.
        #[cfg(not(windows))]
        {
            drop((queue, confirm));
            Self { specs: Vec::new(), jobs, journal: Default::default(), done: Default::default() }
        }
    }

    pub fn new_dialog(&self) {
        let _ = self.jobs.send(Job::NewDialog);
    }
}

#[cfg(windows)]
fn work(queue: &mpsc::Receiver<Job>, mut confirm: Confirm) {
    let mut tools = windows::WindowsTools::default();
    for job in queue {
        match job {
            Job::NewDialog => tools.new_dialog(),
            // The user stopped the assistant: nobody waits for the answer.
            Job::Look(reply) if reply.is_closed() => {}
            Job::Look(reply) => {
                let _ = reply.send(tools.look());
            }
            Job::Call { name, arguments, by_user, stop, reply } => {
                if !stop.is_cancelled() {
                    let mut asked = Duration::ZERO;
                    let mut ask = |question: &str| {
                        let start = Instant::now();
                        let yes = confirm(question, &stop) && !stop.is_cancelled();
                        asked += start.elapsed();
                        yes
                    };
                    // Before the action: after it the button can be gone.
                    let about = tools.about(&name, &arguments);
                    let result = if name == "sequence" {
                        tools.named_step(&arguments, &stop, &mut ask).map(Output::from)
                    } else if by_user {
                        tools.call_for_user(&name, &arguments, &mut ask).map(Output::from)
                    } else {
                        tools.call(&name, &arguments, &mut ask)
                    };
                    let _ = reply.send(Done { result, about, asked });
                }
            }
        }
    }
}

impl Tools for Hands {
    fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    fn label(&self, name: &str, arguments: &Value) -> String {
        let text = |key: &str| crate::safety::clean(arguments[key].as_str().unwrap_or_default(), 60);
        match name {
            "open_app" => format!("Открываю «{}»", text("app")),
            "open_link" => format!("Открываю {}", text("url")),
            "list_windows" => "Смотрю, что открыто".into(),
            "read_window" => "Читаю окно".into(),
            "find_in_window" => format!("Ищу «{}»", text("text")),
            "sequence" => "Выполняю шаги в окне".into(),
            "press" => "Нажимаю".into(),
            "click" => format!("Нажимаю «{}»", text("what")),
            "look_at_window" => "Смотрю на окно".into(),
            "arrange_window" => "Двигаю окно".into(),
            "scroll" => "Прокручиваю".into(),
            "shortcut" => format!("Нажимаю {}", text("keys")),
            "wait" => "Жду".into(),
            "set_text" => format!("Пишу «{}»", text("text")),
            "press_key" => format!("Нажимаю клавишу {}", text("key")),
            "media" | "set_volume" => "Управляю звуком".into(),
            "now_playing" => "Смотрю, что играет".into(),
            "close_app" => format!("Закрываю «{}»", text("app")),
            _ => "Работаю".into(),
        }
    }

    async fn call(&mut self, name: &str, arguments: &Value) -> Result<Output> {
        if name != "sequence" {
            return self.send(name, arguments, false).await;
        }
        let steps = arguments["steps"].as_array().context("нет шагов")?;
        anyhow::ensure!((1..=12).contains(&steps.len()), "нужно от 1 до 12 шагов");
        // Each job has its own stop token, confirmation and journal entry. Brain takes one look at the end.
        for (index, step) in steps.iter().enumerate() {
            let args = serde_json::json!({"window": arguments["window"], "step": step});
            self.send(name, &args, false)
                .await
                .with_context(|| format!("выполнено {index} из {}, остановка на шаге {}", steps.len(), index + 1))?;
        }
        Ok(format!("Выполнено шагов: {}", steps.len()).into())
    }

    fn around(&self) -> Option<String> {
        #[cfg(windows)]
        {
            let done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
            let done: Vec<&str> = done.iter().map(String::as_str).collect();
            let done = if done.is_empty() {
                String::new()
            } else {
                format!(". Недавно сделано: {}", done.join("; "))
            };
            windows::around().map(|around| around + &done)
        }
        #[cfg(not(windows))]
        None
    }

    async fn look(&mut self) -> Option<Output> {
        if self.specs.is_empty() {
            return None;
        }
        let start = Instant::now();
        let (reply, view) = oneshot::channel();
        self.jobs.send(Job::Look(reply)).ok()?;
        let view = view.await.ok()?;
        if view.is_some() {
            let ms = journal::ms(start.elapsed());
            self.journal.step(Step { tool: "look".into(), ms, worked: true, ..Step::default() });
        }
        view
    }
}

impl Hands {
    /// The user asked for exactly this in their own words, without the model between them.
    pub async fn call_for_user(&self, name: &str, arguments: &Value) -> Result<String> {
        let done = self.send(name, arguments, true).await?.text;
        // Only what the program itself says about windows: nothing written by strangers.
        if name == "arrange_app" {
            let app = arguments["app"].as_str().unwrap_or("то же окно");
            let mut list = self.done.lock().unwrap_or_else(PoisonError::into_inner);
            list.push_back(format!("{app} — {done}"));
            if list.len() > 5 {
                list.pop_front();
            }
        }
        Ok(done)
    }

    async fn send(&self, name: &str, arguments: &Value, by_user: bool) -> Result<Output> {
        let stop = CancellationToken::new();
        // If the user stops the assistant, this call is dropped and cancels its job.
        let _guard = stop.clone().drop_guard();
        let start = Instant::now();
        let (reply, answer) = oneshot::channel();
        let job = Job::Call { name: name.into(), arguments: arguments.clone(), by_user, stop, reply };
        self.jobs.send(job).ok().context("tools are not available")?;
        let Done { result, about, asked } = answer.await.context("the tool failed")?;
        self.journal.step(Step {
            tool: name.into(),
            app: about.app,
            about: about.thing,
            ms: journal::ms(start.elapsed()),
            asked_ms: journal::ms(asked),
            worked: result.is_ok(),
            why: result.as_ref().err().map(journal::reason),
            ..Step::default()
        });
        result
    }
}
