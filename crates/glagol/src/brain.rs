//! The loop: ask the model, run the tools it asks for, repeat until it is done.

use std::fmt::Write;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::history::{Author, Line};
use crate::llm::{Client, Endpoint, Message, NoTools, Reply, Request};
use crate::tools::Tools;

const MAX_STEPS: usize = 24;
/// Old tool results longer than this are cut: they cost the limit and are out of date.
const OLD_RESULT: usize = 500;
/// About 15 thousand tokens. Older turns are forgotten, they stay in the saved dialog.
const MEMORY: usize = 48_000;

/// Where the brain gets the model to talk to. Asked before every step: a token can expire.
pub trait Access {
    async fn endpoint(&mut self) -> Result<Endpoint>;
}

/// What happens during a turn, for the window and the voice.
#[derive(Debug, PartialEq)]
pub enum Event<'a> {
    Text(&'a str),
    /// The assistant starts doing something: a short line for the user.
    Step(String),
    /// The last step is over: it worked, or it failed or was refused.
    StepEnd(bool),
    /// The model cannot use tools and will only talk.
    TalkOnly,
    /// The model has answered, or could not.
    Thought {
        model: &'a str,
        took: Duration,
        worked: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Stopped,
}

pub struct Brain<T> {
    client: Client,
    pub tools: T,
    pub name: String,
    /// What the user wants from the assistant, in their own words.
    pub rules: String,
    history: Vec<Message>,
    /// The model that refused tools.
    talk_only: Option<String>,
    /// The model that refused pictures.
    blind: Option<String>,
}

impl<T: Tools> Brain<T> {
    pub fn new(tools: T, name: &str) -> Result<Self> {
        Ok(Self {
            client: Client::new()?,
            tools,
            name: name.into(),
            rules: String::new(),
            history: Vec::new(),
            talk_only: None,
            blind: None,
        })
    }

    /// The same connections, for getting ready while the user is still talking.
    pub fn client(&self) -> Client {
        self.client.clone()
    }

    pub fn forget(&mut self) {
        self.history.clear();
    }

    /// Continues a saved dialog.
    pub fn recall(&mut self, lines: &[Line]) {
        self.history = lines
            .iter()
            .map(|line| match line.author {
                Author::User => Message::User(line.text.clone()),
                Author::Assistant => Message::Assistant(Reply::from_text(&line.text)),
            })
            .collect();
    }

    /// Remembers what was done without the model, so that the next request can speak about it.
    pub fn note(&mut self, request: &str, answer: &str) {
        self.history.push(Message::User(request.into()));
        self.history.push(Message::Assistant(Reply::from_text(answer)));
    }

    /// Handles one user request. A failed request leaves the history as it was,
    /// a stopped one stays there with the part that was already said.
    pub async fn turn(
        &mut self,
        access: &mut impl Access,
        request: &str,
        stop: &CancellationToken,
        mut on_event: impl FnMut(Event),
    ) -> Result<Outcome> {
        self.tidy();
        let before = self.history.len();
        self.history.push(Message::User(request.into()));
        let mut said = String::new();
        let mut on_event = |event: Event| {
            match &event {
                Event::Text(text) => said.push_str(text),
                Event::Step(_) if !said.is_empty() => said.push(' '),
                _ => {}
            }
            on_event(event);
        };
        let result = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            result = self.steps(access, &mut on_event) => Some(result),
        };
        match result {
            Some(Ok(())) => Ok(Outcome::Done),
            Some(Err(error)) => {
                self.history.truncate(before);
                Err(error)
            }
            None => {
                self.history.truncate(before);
                self.history.push(Message::User(request.into()));
                let said = format!("{} (пользователь прервал)", said.trim());
                self.history.push(Message::Assistant(Reply::from_text(said.trim())));
                Ok(Outcome::Stopped)
            }
        }
    }

    /// A picture is heavy, and only the newest one is true.
    fn drop_pictures(&mut self) -> bool {
        let mut dropped = false;
        for message in &mut self.history {
            if let Message::Tool { picture, .. } = message {
                dropped |= picture.take().is_some();
            }
        }
        dropped
    }

    fn tidy(&mut self) {
        self.drop_pictures();
        for message in &mut self.history {
            if let Message::Tool { output, .. } = message
                && output.chars().count() > OLD_RESULT
            {
                let start: String = output.chars().take(OLD_RESULT - 50).collect();
                *output = format!("{start}… (устарело и сокращено)");
            }
        }
        let size = |message: &Message| match message {
            Message::User(text) => text.chars().count(),
            Message::Assistant(reply) => reply.text.chars().count(),
            Message::Tool { output, .. } => output.chars().count(),
        };
        while self.history.iter().map(size).sum::<usize>() > MEMORY {
            // A turn goes away as a whole: a tool result without its call is an error.
            let next = self.history.iter().skip(1).position(|m| matches!(m, Message::User(_)));
            self.history.drain(..next.map_or(self.history.len(), |next| next + 1));
        }
    }

    fn instructions(&self, around: Option<&str>) -> String {
        let now = chrono::Local::now().format("%d.%m.%Y %H:%M").to_string();
        crate::prompt::full(&self.name, &self.rules, around, &now)
    }

    async fn steps(&mut self, access: &mut impl Access, on_event: &mut impl FnMut(Event)) -> Result<()> {
        // Once for the whole turn: later the tools tell what has changed.
        let around = self.tools.around().unwrap_or_default();
        for _ in 0..MAX_STEPS {
            let to = access.endpoint().await?;
            let model = format!("{} {}", to.base, to.model);
            let specs = if self.talk_only.as_ref() == Some(&model) { &[] } else { self.tools.specs() };
            let instructions = self.instructions((!specs.is_empty()).then_some(around.as_str()));
            let request = Request { instructions: &instructions, history: &self.history, tools: specs };
            let start = Instant::now();
            let reply = self.client.respond(&to, &request, &mut |text| on_event(Event::Text(text))).await;
            on_event(Event::Thought { model: &to.model, took: start.elapsed(), worked: reply.is_ok() });
            let reply = match reply {
                Err(error) if error.is::<NoTools>() && !specs.is_empty() => {
                    self.talk_only = Some(model.clone());
                    on_event(Event::TalkOnly);
                    continue;
                }
                // Many models see no pictures and say so in different words. One try without them shows the cause.
                Err(_) if self.drop_pictures() => {
                    self.blind = Some(model);
                    if let Some(Message::Tool { output, .. }) = self.history.last_mut() {
                        output.push_str("\nКартинку модель не принимает, действуй по тексту окон.");
                    }
                    continue;
                }
                reply => reply?,
            };
            let calls = reply.calls.clone();
            self.history.push(Message::Assistant(reply));
            if calls.is_empty() {
                return Ok(());
            }
            let mut stopped = false;
            for call in calls {
                if stopped {
                    self.history.push(Message::Tool {
                        call: call.id,
                        output: "Пропущено после остановки цепочки".into(),
                        picture: None,
                    });
                    continue;
                }
                let result =
                    match serde_json::from_str::<Value>(&call.arguments).context("arguments are not valid JSON") {
                        Ok(arguments) => {
                            on_event(Event::Step(self.tools.label(&call.name, &arguments)));
                            let result = self.tools.call(&call.name, &arguments).await;
                            on_event(Event::StepEnd(result.is_ok()));
                            result
                        }
                        Err(error) => Err(error),
                    };
                stopped = call.name == "sequence" && result.is_err();
                let output = result.unwrap_or_else(|error| format!("error: {error:#}").into());
                if output.picture.is_some() {
                    self.drop_pictures();
                }
                let picture = output.picture.filter(|_| self.blind.as_ref() != Some(&model));
                self.history.push(Message::Tool { call: call.id, output: output.text, picture });
            }
            // One look after all the actions: a question about it would cost the model a whole step.
            if let Some(view) = self.tools.look().await {
                if view.picture.is_some() {
                    self.drop_pictures();
                }
                if let Some(Message::Tool { output, picture, .. }) = self.history.last_mut() {
                    let _ = write!(output, "\n\n{}", view.text);
                    *picture = view.picture.filter(|_| self.blind.as_ref() != Some(&model)).or(picture.take());
                }
            }
        }
        bail!("Слишком много шагов, остановился")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::testing::{endpoint, events, serve};
    use crate::llm::{Protocol, ToolSpec};
    use crate::tools::Output;
    use serde_json::json;

    struct Fixed(Endpoint);
    impl Access for Fixed {
        async fn endpoint(&mut self) -> Result<Endpoint> {
            Ok(self.0.clone())
        }
    }

    struct FakeTools {
        specs: Vec<ToolSpec>,
        called: Vec<(String, Value)>,
        hangs: bool,
        view: Option<Output>,
    }
    impl Tools for FakeTools {
        fn specs(&self) -> &[ToolSpec] {
            &self.specs
        }
        fn label(&self, name: &str, _: &Value) -> String {
            name.into()
        }
        async fn call(&mut self, name: &str, arguments: &Value) -> Result<Output> {
            self.called.push((name.into(), arguments.clone()));
            if self.hangs {
                std::future::pending::<()>().await;
            }
            Ok("done".to_owned().into())
        }
        async fn look(&mut self) -> Option<Output> {
            self.view.take()
        }
    }

    fn brain() -> Brain<FakeTools> {
        let specs = vec![ToolSpec { name: "open_app", description: "", parameters: json!({"type":"object"}) }];
        Brain::new(FakeTools { specs, called: Vec::new(), hangs: false, view: None }, "Говорун").unwrap()
    }

    fn says(text: &str) -> (u16, String) {
        let delta = json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]});
        (200, events(&[delta]))
    }

    fn calls(arguments: &str) -> (u16, String) {
        let call = json!({"index":0,"id":"c1","function":{"name":"open_app","arguments":arguments}});
        (200, events(&[json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]})]))
    }

    async fn ask(brain: &mut Brain<FakeTools>, base: &str, text: &str) -> (Result<Outcome>, String) {
        let mut access = Fixed(endpoint(Protocol::Chat, base));
        let mut log = String::new();
        let result = brain
            .turn(&mut access, text, &CancellationToken::new(), |event| match event {
                Event::Text(text) => log.push_str(text),
                Event::Step(step) => log += &format!("[{step}]"),
                Event::StepEnd(worked) => log.push(if worked { '+' } else { '-' }),
                Event::TalkOnly => log.push_str("[talk]"),
                Event::Thought { .. } => {}
            })
            .await;
        (result, log)
    }

    #[tokio::test]
    async fn runs_a_tool_and_then_answers() {
        let (base, server) = serve(vec![calls("{\"app\":\"notepad\"}"), says("Готово")]).await;
        let mut brain = brain();
        let (result, log) = ask(&mut brain, &base, "открой блокнот").await;
        assert_eq!((result.unwrap(), log.as_str()), (Outcome::Done, "[open_app]+Готово"));
        assert_eq!(brain.tools.called, [("open_app".to_string(), json!({"app": "notepad"}))]);
        let sent = &server.await.unwrap()[1].1["messages"];
        assert_eq!(sent[3], json!({"role":"tool","tool_call_id":"c1","content":"done"}));
    }

    #[tokio::test]
    async fn four_named_steps_take_two_responses() {
        let steps = ["one", "two", "three", "four"]
            .map(|name| json!({"action":"press","name":name,"kind":"кнопка","position":"unique","value":""}));
        let arguments = json!({"window": 1, "steps": steps});
        let call = json!({"index":0,"id":"chain","function":{"name":"sequence","arguments":arguments.to_string()}});
        let delta = json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]});
        let (base, server) = serve(vec![(200, events(&[delta])), says("Готово")]).await;
        let mut brain = brain();
        brain.tools.specs[0].name = "sequence";
        brain.tools.view = Some("окно после действий".to_owned().into());
        ask(&mut brain, &base, "нажми четыре кнопки").await.0.unwrap();
        assert_eq!(brain.tools.called, [("sequence".to_owned(), arguments)]);
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].1["messages"][3]["content"], "done\n\nокно после действий");
    }

    #[tokio::test]
    async fn the_model_sees_the_result_without_asking() {
        let (base, server) = serve(vec![calls("{}"), says("Готово")]).await;
        let mut brain = brain();
        brain.tools.view = Some("1: кнопка «Семь»".to_owned().into());
        ask(&mut brain, &base, "открой калькулятор").await.0.unwrap();
        assert_eq!(server.await.unwrap()[1].1["messages"][3]["content"], "done\n\n1: кнопка «Семь»");
    }

    #[tokio::test]
    async fn a_model_without_eyes_goes_on_by_text() {
        let refused = json!({"error":{"message":"image_url is not supported"}}).to_string();
        let (base, server) = serve(vec![calls("{}"), (400, refused), says("Готово")]).await;
        let mut brain = brain();
        brain.tools.view = Some(Output { text: "окно".into(), picture: Some("data:image/jpeg;base64,AA".into()) });
        assert_eq!(ask(&mut brain, &base, "посмотри").await.1, "[open_app]+Готово");
        let seen = server.await.unwrap();
        assert_eq!(seen[1].1["messages"][4]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,AA");
        assert!(seen[2].1["messages"].as_array().unwrap().len() == 4);
        assert!(seen[2].1["messages"][3]["content"].as_str().unwrap().contains("не принимает"));
    }

    #[tokio::test]
    async fn an_error_keeps_the_history_clean() {
        let (base, _server) = serve(vec![(500, "{}".into())]).await;
        let mut brain = brain();
        assert!(ask(&mut brain, &base, "привет").await.0.is_err());
        assert!(brain.history.is_empty());
    }

    #[tokio::test]
    async fn talks_without_tools_if_the_model_cannot_use_them() {
        let refused = json!({"error":{"message":"x does not support tools"}}).to_string();
        let (base, server) = serve(vec![(400, refused), says("Привет"), says("Ещё")]).await;
        let mut brain = brain();
        assert_eq!(ask(&mut brain, &base, "привет").await.1, "[talk]Привет");
        assert_eq!(ask(&mut brain, &base, "ещё").await.1, "Ещё");
        assert!(server.await.unwrap()[1..].iter().all(|(_, sent)| sent.get("tools").is_none()));
    }

    #[tokio::test]
    async fn a_stop_interrupts_even_a_hanging_tool() {
        let (base, _server) = serve(vec![calls("{}")]).await;
        let mut brain = brain();
        brain.tools.hangs = true;
        let stop = CancellationToken::new();
        let mut access = Fixed(endpoint(Protocol::Chat, &base));
        let trigger = stop.clone();
        let result = brain
            .turn(&mut access, "открой", &stop, |event| {
                if matches!(event, Event::Step(_)) {
                    trigger.cancel();
                }
            })
            .await;
        assert_eq!(result.unwrap(), Outcome::Stopped);
        assert_eq!(brain.history[0], Message::User("открой".into()));
        assert_eq!(brain.history[1], Message::Assistant(Reply::from_text("(пользователь прервал)")));
    }

    #[tokio::test]
    async fn stops_an_endless_tool_loop() {
        let (base, _server) = serve(vec![calls("{}"); MAX_STEPS]).await;
        let mut brain = brain();
        assert!(ask(&mut brain, &base, "открой").await.0.is_err());
        assert_eq!(brain.tools.called.len(), MAX_STEPS);
    }

    #[test]
    fn forgets_old_turns_as_a_whole() {
        let mut brain = brain();
        let tool = |output: String| Message::Tool { call: "a".into(), output, picture: None };
        brain.history = vec![Message::User("я".repeat(MEMORY)), tool("x".into()), Message::User("новое".into())];
        brain.tidy();
        assert_eq!(brain.history, [Message::User("новое".into())]);

        brain.history = vec![tool("я".repeat(OLD_RESULT + 1)), tool("коротко".into())];
        brain.tidy();
        let once = brain.history.clone();
        assert!(matches!(&once[0], Message::Tool { output, .. } if output.ends_with("(устарело и сокращено)")));
        assert_eq!(once[1], tool("коротко".into()));
        brain.tidy();
        assert_eq!(brain.history, once);
    }
}
