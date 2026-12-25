//! Everything behind the window: runs requests, listens, speaks and keeps the state.
//!
//! The window sends a `Command` and draws the `View`. It never waits for the engine.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc as queue};
use tokio::task::spawn_local;
use tokio_util::sync::CancellationToken;

use crate::auth::{Login, SIGN_OUT_NOT_CONFIRMED};
use crate::brain::{Access, Brain, Event, Outcome};
use crate::history::{Author, Chat, Entry, History};
use crate::journal::{self, By, Journal, Record};
use crate::llm::{Client, Endpoint, Model, Protocol, clean_base};
use crate::reflex::{self, Media, Situation, Target, Wish};
use crate::secrets;
use crate::settings::{Engine as VoiceEngine, Kind, Provider, Settings};
use crate::tools::Hands;
use crate::voice::Sound;
use crate::voice::listen::{Level, Listening, listen};
use crate::voice::parts::{Part, Parts};
use crate::voice::phrases::Phrases;
use crate::voice::recognize::Recognizer;
use crate::voice::speak::Speaker;
use crate::voice::wake::{self, Wake, Wanted};

const CHATGPT_API: &str = "https://api.openai.com/v1";
/// The speech model takes about 300 MB, so it goes away when nobody talks.
const KEEP_EARS: Duration = Duration::from_secs(180);
/// Questions in a row that can be answered without the name. A film in the room must not talk to the model for hours.
const LISTEN_ON: u8 = 3;
/// A key held longer than this works as "talk while pressed".
const HOLD: Duration = Duration::from_millis(400);

pub enum Command {
    Ask(String),
    Retry,
    Stop,
    /// The talk key went down or up.
    Talk(bool),
    /// The microphone button: start, or finish what is being recorded.
    ToggleTalk,
    /// The answer to the question about a risky action.
    Answer(bool),
    NewChat,
    OpenChat(String),
    DeleteChat(String),
    SetKey {
        provider: String,
        key: String,
    },
    RemoveProvider(String),
    /// Checks the connection and gets the list of models.
    Connect(String),
    SignIn,
    SignOut,
    Download(Part),
    StopDownload(Part),
    TryVoice,
    /// Puts the journal into one file for the user to look through and send.
    CollectJournal,
    ClearJournal,
    #[doc(hidden)]
    Heard(u64, Result<Option<Sound>>),
    /// Somebody said the name.
    #[doc(hidden)]
    Called(Listening),
    #[doc(hidden)]
    Said(Listening, String),
    /// The assistant asked something, so the answer needs no name.
    #[doc(hidden)]
    ListenOn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Listening,
    Recognizing,
    Thinking,
    Speaking,
}

#[derive(Clone, Debug)]
pub enum Connection {
    Checking,
    Ready(Vec<Model>),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct Download {
    /// From 0 to 1.
    pub done: f32,
    pub error: Option<String>,
}

/// Something the assistant did, and whether it worked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    pub worked: bool,
}

/// What the window shows.
#[derive(Default)]
pub struct View {
    pub settings: Settings,
    pub chat: Chat,
    /// The answer that is being written now.
    pub draft: String,
    /// The words of the user while they are still speaking.
    pub heard: String,
    /// What the assistant is doing now.
    pub step: Option<String>,
    /// What it has already done for the last request.
    pub steps: Vec<Step>,
    /// The last answer came at once, without the model.
    pub by_reflex: bool,
    /// A timer went off: the window must come and tell.
    pub summon: bool,
    pub phase: Phase,
    pub question: Option<String>,
    pub error: Option<String>,
    pub can_retry: bool,
    pub notice: Option<String>,
    pub chats: Vec<Entry>,
    pub connections: HashMap<String, Connection>,
    pub keys: HashMap<String, bool>,
    pub signing_in: bool,
    pub downloads: HashMap<Part, Download>,
    pub ready: Vec<Part>,
    /// The voice settings must be shown: a part is missing.
    pub needs_voice_setup: bool,
    /// The user called by name: the window must come as after the talk key.
    pub called: bool,
    /// The last request was said, not written.
    pub by_voice: bool,
    /// Why the name is not heard.
    pub wake_problem: Option<String>,
    /// What came out of the last wish about the journal, and whether it worked.
    pub journal: Option<(String, bool)>,
}

struct Shared {
    view: Mutex<View>,
    /// Where the tools wait for the answer of the user.
    answer: Mutex<Option<mpsc::Sender<bool>>>,
    folder: PathBuf,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn view(&self) -> MutexGuard<'_, View> {
        self.view.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut View)) {
        change(&mut self.view());
        (self.wake)();
    }

    fn fail(&self, error: &anyhow::Error) {
        self.change(|view| view.error = Some(format!("{error:#}")));
    }

    /// Returns false if no question was waiting.
    fn answer(&self, yes: bool) -> bool {
        let sender = self.answer.lock().unwrap_or_else(PoisonError::into_inner).take();
        sender.is_some_and(|sender| sender.send(yes).is_ok())
    }

    /// Shows the question and waits, in the thread of the tools.
    fn ask(&self, question: &str, stop: &CancellationToken) -> bool {
        let (sender, answer) = mpsc::channel();
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        self.change(|view| view.question = Some(question.into()));
        let yes = loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(yes) => break yes,
                Err(mpsc::RecvTimeoutError::Timeout) if !stop.is_cancelled() => {}
                Err(_) => break false,
            }
        };
        self.answer.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.change(|view| view.question = None);
        yes
    }
}

/// The handle for the window. Dropping it stops the engine.
pub struct Engine {
    shared: Arc<Shared>,
    commands: queue::UnboundedSender<Command>,
    level: Level,
}

impl Engine {
    /// `wake` is called from other threads every time the view changes.
    pub fn start(folder: &Path, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let (settings, notice) = Settings::load(folder);
        let notice = notice.or(reflex::load(folder).err().map(|error| format!("{error:#}")));
        let keys = settings.providers.iter().map(|p| (p.id.clone(), has_key(p))).collect();
        let view = View { settings, notice, keys, ..View::default() };
        let shared = Arc::new(Shared {
            view: Mutex::new(view),
            answer: Mutex::default(),
            folder: folder.into(),
            wake: Box::new(wake),
        });
        let (commands, inbox) = queue::unbounded_channel();
        let level = Level::default();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (state, sender, loudness) = (shared.clone(), commands.downgrade(), level.clone());
        std::thread::Builder::new().name("engine".into()).spawn(move || {
            let tasks = tokio::task::LocalSet::new();
            tasks.block_on(&runtime, async {
                match Worker::new(state.clone(), sender, loudness) {
                    Ok(worker) => worker.work(inbox).await,
                    Err(error) => state.fail(&error),
                }
            });
        })?;
        Ok(Self { shared, commands, level })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn view(&self) -> MutexGuard<'_, View> {
        self.shared.view()
    }

    /// How loud the user or the assistant is now.
    pub fn loudness(&self) -> f32 {
        self.level.get()
    }

    /// Applies new settings at once and writes them to the disk.
    pub fn change_settings(&self, settings: Settings) {
        let result = settings.save(&self.shared.folder);
        self.shared.view().settings = settings;
        if let Err(error) = result {
            self.shared.fail(&error);
        }
    }
}

fn has_key(provider: &Provider) -> bool {
    provider.kind == Kind::Compatible && secrets::get(&provider.id).is_ok_and(|key| key.is_some())
}

/// Finds the address, the key and the model from the settings.
struct Link {
    shared: Arc<Shared>,
    login: Rc<AsyncMutex<Option<Login>>>,
}

impl Link {
    async fn to(&self, provider: &Provider) -> Result<Endpoint> {
        endpoint_of(provider, &mut *self.login.lock().await).await
    }
}

/// Where the requests for this provider go. The ChatGPT login is found when it is needed.
pub async fn endpoint_of(provider: &Provider, login: &mut Option<Login>) -> Result<Endpoint> {
    let model = provider.model.clone();
    match provider.kind {
        Kind::ChatGpt => {
            if login.is_none() {
                *login = Some(Login::locate()?);
            }
            let key = Some(login.as_mut().context("no login")?.token().await?);
            Ok(Endpoint { protocol: Protocol::Responses, base: CHATGPT_API.into(), key, model })
        }
        Kind::Compatible => {
            let (base, key) = (clean_base(&provider.base_url)?, secrets::get(&provider.id)?);
            Ok(Endpoint { protocol: Protocol::Chat, base, key, model })
        }
    }
}

impl Access for Link {
    async fn endpoint(&mut self) -> Result<Endpoint> {
        let provider = self.shared.view().settings.current().cloned();
        let provider = provider.context("Сам я этого не умею, тут нужна модель. Подключи её в настройках")?;
        if provider.model.is_empty() {
            bail!("Выбери модель для «{}» в настройках", provider.name);
        }
        self.to(&provider).await
    }
}

struct Worker {
    shared: Arc<Shared>,
    commands: queue::WeakUnboundedSender<Command>,
    brain: Rc<AsyncMutex<Brain<Hands>>>,
    client: Client,
    login: Rc<AsyncMutex<Option<Login>>>,
    history: History,
    speaker: Arc<Speaker>,
    parts: Parts,
    ears: Arc<Mutex<Option<Recognizer>>>,
    ears_used: Rc<RefCell<Instant>>,
    level: Level,
    /// Stops the current request.
    turn: CancellationToken,
    listening: Option<(Listening, Instant)>,
    listening_id: u64,
    /// The talk key or a question opened the microphone, so the name is not needed.
    key_listens: Arc<AtomicBool>,
    /// Nobody asked to speak now, so silence is not a mistake.
    listens_on: bool,
    listened_on: u8,
    /// How the next request came and how long its words were being recognized.
    came: (By, Option<Duration>),
    signing_in: CancellationToken,
    downloads: HashMap<Part, CancellationToken>,
    /// The names in the Start menu.
    apps: Arc<Mutex<Vec<String>>>,
    timers: Rc<RefCell<CancellationToken>>,
}

impl Worker {
    fn new(shared: Arc<Shared>, commands: queue::WeakUnboundedSender<Command>, level: Level) -> Result<Self> {
        let parts = Parts::new(&shared.folder);
        let (changed, failed, silent) = (shared.clone(), shared.clone(), commands.clone());
        let speaker = Speaker::new(
            parts.clone(),
            level.clone(),
            move || {
                let mut asked = false;
                changed.change(|view| {
                    if view.phase == Phase::Speaking {
                        view.phase = Phase::Idle;
                        asked = view.by_voice
                            && view.settings.answers_to_name
                            && view.chat.lines.last().is_some_and(|line| line.text.trim_end().ends_with('?'));
                    }
                });
                if asked && let Some(commands) = silent.upgrade() {
                    let _ = commands.send(Command::ListenOn);
                }
            },
            move |error| failed.fail(&error),
        );
        let speaker = Arc::new(speaker);
        let (asking, voice) = (shared.clone(), speaker.clone());
        let hands = Hands::new(Box::new(move |question, stop| {
            let settings = asking.view().settings.voice.clone();
            if settings.speak {
                voice.say(question.into(), &settings);
            }
            asking.ask(question, stop)
        }));
        let name = shared.view().settings.name.clone();
        let history = History::new(&shared.folder);
        let ready = [Part::Ears, Part::Voice].into_iter().filter(|part| parts.has(*part)).collect();
        let chats = history.list();
        shared.change(|view| {
            view.ready = ready;
            view.chats = chats;
        });
        let brain = Brain::new(hands, &name)?;
        Ok(Self {
            client: brain.client(),
            brain: Rc::new(AsyncMutex::new(brain)),
            shared,
            commands,
            login: Rc::default(),
            history,
            speaker,
            parts,
            ears: Arc::default(),
            ears_used: Rc::new(RefCell::new(Instant::now())),
            level,
            turn: CancellationToken::new(),
            listening: None,
            listening_id: 0,
            key_listens: Arc::default(),
            listens_on: false,
            listened_on: 0,
            came: Default::default(),
            signing_in: CancellationToken::new(),
            downloads: HashMap::new(),
            apps: Arc::default(),
            timers: Rc::default(),
        })
    }

    /// Programs come and go, so the list is read again from time to time, away from the work.
    fn read_apps(&self) {
        #[cfg(windows)]
        {
            let apps = self.apps.clone();
            tokio::task::spawn_blocking(move || {
                if let Ok(found) = crate::apps::installed() {
                    *apps.lock().unwrap_or_else(PoisonError::into_inner) =
                        found.into_iter().map(|app| app.name).collect();
                }
            });
        }
    }

    async fn work(mut self, mut inbox: queue::UnboundedReceiver<Command>) {
        self.read_apps();
        self.wait_for_name();
        self.prepare_model();
        Journal::new(&self.shared.folder).forget_old();
        while let Some(command) = inbox.recv().await {
            if let Err(error) = self.obey(command).await {
                self.shared.fail(&error);
            }
        }
        self.stop();
    }

    async fn obey(&mut self, command: Command) -> Result<()> {
        match command {
            Command::Ask(text) => {
                self.shared.view().by_voice = false;
                self.ask(text.trim());
            }
            Command::Retry => {
                let last = {
                    let mut view = self.shared.view();
                    let failed = view.can_retry && view.chat.lines.last().is_some_and(|l| l.author == Author::User);
                    if failed { view.chat.lines.pop() } else { None }
                };
                if let Some(line) = last {
                    self.ask(&line.text);
                }
            }
            Command::Stop => self.stop(),
            Command::Talk(true) => {
                (self.listens_on, self.listened_on) = (false, 0);
                self.start_listening();
            }
            Command::Talk(false) => {
                if let Some((listening, start)) = &self.listening {
                    if start.elapsed() > HOLD { listening.finish() } else { listening.hands_free() }
                }
            }
            Command::ToggleTalk => {
                (self.listens_on, self.listened_on) = (false, 0);
                self.start_listening();
                if let Some((listening, _)) = &self.listening {
                    listening.hands_free();
                }
            }
            Command::Heard(id, sound) => {
                if id == self.listening_id {
                    self.listening = None;
                    self.key_listens.store(false, Ordering::SeqCst);
                    self.heard(sound).await?;
                }
            }
            Command::Called(listening) => self.called(listening),
            Command::Said(listening, text) => {
                if self.listening.as_ref().is_some_and(|(now, _)| now.is(&listening)) {
                    self.listening = None;
                    let waiting = self.shared.view().question.is_some();
                    self.shared.change(|view| {
                        view.phase = if waiting { Phase::Thinking } else { Phase::Idle };
                        view.heard.clear();
                    });
                    if listening.cancelled() || !self.shared.view().settings.answers_to_name {
                        return Ok(());
                    }
                    if text.is_empty() {
                        // Somebody only mentioned the name, or it was misheard: worth knowing how often.
                        if self.shared.view().settings.journal {
                            let record = Record { end: "nobody", ..Record::new("", By::Name) };
                            let _ = Journal::new(&self.shared.folder).write(&record);
                        }
                    } else {
                        self.came = (By::Name, None);
                        self.spoken(&text);
                    }
                }
            }
            Command::ListenOn => {
                let is_free = self.listening.is_none() && self.shared.view().phase == Phase::Idle;
                if is_free && self.listened_on < LISTEN_ON {
                    self.listens_on = true;
                    self.listened_on += 1;
                    self.start_listening();
                    if let Some((listening, _)) = &self.listening {
                        listening.hands_free();
                    }
                }
            }
            Command::Answer(yes) => {
                self.speaker.stop();
                self.shared.answer(yes);
            }
            Command::NewChat => {
                self.stop();
                let mut brain = self.brain.lock().await;
                brain.forget();
                brain.tools.new_dialog();
                self.shared.change(|view| {
                    view.chat = Chat::new();
                    view.steps.clear();
                    (view.error, view.can_retry, view.notice) = (None, false, None);
                });
            }
            Command::OpenChat(id) => {
                self.stop();
                let chat = self.history.load(&id)?;
                let mut brain = self.brain.lock().await;
                brain.recall(&chat.lines);
                brain.tools.new_dialog();
                self.shared.change(|view| {
                    view.chat = chat;
                    view.steps.clear();
                    (view.error, view.can_retry, view.notice) = (None, false, None);
                });
            }
            Command::DeleteChat(id) => {
                self.history.remove(&id)?;
                let is_open = self.shared.view().chat.id == id;
                let chats = self.history.list();
                self.shared.change(|view| view.chats = chats);
                if is_open {
                    Box::pin(self.obey(Command::NewChat)).await?;
                }
            }
            Command::SetKey { provider, key } => {
                secrets::set(&provider, &key)?;
                self.shared.change(|view| {
                    view.keys.insert(provider.clone(), !key.trim().is_empty());
                });
                self.connect(&provider);
            }
            Command::RemoveProvider(id) => {
                secrets::set(&id, "")?;
                let is_chatgpt =
                    self.shared.view().settings.providers.iter().any(|p| p.id == id && p.kind == Kind::ChatGpt);
                self.settings(|settings| settings.remove(&id))?;
                self.shared.change(|view| {
                    view.connections.remove(&id);
                    view.keys.remove(&id);
                });
                // Without this the next sign-in could not choose another account.
                if is_chatgpt {
                    self.sign_out().await?;
                }
            }
            Command::Connect(id) => self.connect(&id),
            Command::SignIn => self.sign_in(),
            Command::SignOut => self.sign_out().await?,
            Command::Download(part) => self.download(part),
            Command::StopDownload(part) => {
                if let Some(stop) = self.downloads.remove(&part) {
                    stop.cancel();
                }
            }
            Command::CollectJournal => {
                let folder = dirs::download_dir().or_else(dirs::desktop_dir).unwrap_or(self.shared.folder.clone());
                let result = Journal::new(&self.shared.folder).collect(&folder);
                #[cfg(windows)]
                if let Ok(place) = &result {
                    use std::os::windows::process::CommandExt;
                    let show = format!("/select,\"{}\"", place.display());
                    let _ = std::process::Command::new("explorer").raw_arg(show).spawn();
                }
                self.shared.change(|view| {
                    view.journal = Some(match result {
                        Ok(place) => (format!("Готово: {}", place.display()), true),
                        Err(error) => (format!("{error:#}"), false),
                    });
                });
            }
            Command::ClearJournal => {
                let result = Journal::new(&self.shared.folder).clear();
                self.shared.change(|view| {
                    view.journal = Some(match result {
                        Ok(()) => ("Журнал удалён".into(), true),
                        Err(error) => (format!("{error:#}"), false),
                    });
                });
            }
            Command::TryVoice => {
                self.speaker.stop();
                let (name, voice) = {
                    let view = self.shared.view();
                    (view.settings.name.clone(), view.settings.voice.clone())
                };
                self.speaker.say(format!("Привет! Меня зовут {name}. Вот так я звучу."), &voice);
            }
        }
        Ok(())
    }

    fn settings(&self, change: impl FnOnce(&mut Settings)) -> Result<()> {
        change_settings(&self.shared, change)
    }

    /// Silence at once: the microphone, the model, the tools and the voice.
    fn stop(&mut self) {
        self.turn.cancel();
        self.speaker.stop();
        self.stop_listening();
        self.shared.change(|view| {
            view.phase = Phase::Idle;
            view.heard.clear();
        });
    }

    fn stop_listening(&mut self) {
        if let Some((listening, _)) = self.listening.take() {
            listening.cancel();
            self.listening_id += 1;
            self.key_listens.store(false, Ordering::SeqCst);
        }
    }

    fn ask(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.stop();
        if is_stop(text) {
            return;
        }
        let (by, hearing) = std::mem::take(&mut self.came);
        let begun = Instant::now();
        let wishes = self.understand(text);
        self.read_apps();
        if wishes.as_deref() == Some(&[Wish::NewChat]) {
            if let Some(commands) = self.commands.upgrade() {
                let _ = commands.send(Command::NewChat);
            }
            return;
        }
        let stop = CancellationToken::new();
        self.turn = stop.clone();
        self.shared.change(|view| {
            view.chat.push(Author::User, text);
            view.phase = Phase::Thinking;
            view.steps.clear();
            view.heard.clear();
            view.by_reflex = wishes.is_some();
            (view.error, view.can_retry, view.notice) = (None, false, None);
        });
        self.prepare_voice();
        let (shared, speaker, brain) = (self.shared.clone(), self.speaker.clone(), self.brain.clone());
        let mut link = Link { shared: self.shared.clone(), login: self.login.clone() };
        let history = History::new(&self.shared.folder);
        let timers = self.timers.clone();
        let text = text.to_owned();
        spawn_local(async move {
            // The stopped request leaves first, so the answers never mix.
            let mut brain = brain.lock().await;
            shared.change(|view| {
                view.draft.clear();
                view.step = None;
            });
            {
                let view = shared.view();
                brain.name.clone_from(&view.settings.name);
                brain.rules.clone_from(&view.settings.rules);
            }
            let journal = brain.tools.journal.clone();
            journal.begin(shared.view().settings.journal.then(|| {
                let hearing_ms = hearing.map(journal::ms);
                Record { hearing_ms, ..Record::new(&text, by) }
            }));
            let close = |end: &'static str, why: Option<String>| {
                if let Some(record) = journal.end() {
                    let record = Record { end, why, ms: journal::ms(begun.elapsed()), ..record };
                    write_record(record, begun, &shared, &speaker);
                }
            };
            let mut phrases = Phrases::default();
            let say = |phrase: String| {
                let voice = shared.view().settings.voice.clone();
                if voice.speak {
                    speaker.say(phrase, &voice);
                }
            };
            if let Some(wishes) = wishes {
                let answer = tokio::select! {
                    biased;
                    () = stop.cancelled() => return close("stopped", None),
                    answer = fulfil(wishes, &brain.tools, &timers, &shared, &speaker) => answer,
                };
                if let Some(answer) = answer {
                    brain.note(&text, &answer);
                    shared.change(|view| {
                        view.chat.push(Author::Assistant, &answer);
                        view.phase = Phase::Idle;
                    });
                    say(answer);
                    let chat = {
                        let mut view = shared.view();
                        if speaker.is_speaking() {
                            view.phase = Phase::Speaking;
                        }
                        view.chat.clone()
                    };
                    save(&shared, &history, &chat);
                    close("done", None);
                    return;
                }
                shared.change(|view| view.by_reflex = false);
            }
            let result = brain
                .turn(&mut link, &text, &stop, |event| match event {
                    Event::Text(piece) => {
                        shared.change(|view| {
                            view.draft.push_str(piece);
                        });
                        phrases.push(piece).into_iter().for_each(say);
                    }
                    Event::Step(step) => {
                        phrases.finish().into_iter().for_each(say);
                        shared.change(|view| {
                            if !view.draft.is_empty() && !view.draft.ends_with('\n') {
                                view.draft.push('\n');
                            }
                            view.step = Some(step);
                        });
                    }
                    Event::StepEnd(worked) => shared.change(|view| {
                        view.steps.extend(view.step.take().map(|text| Step { text, worked }));
                    }),
                    Event::Thought { model, took, worked } => journal.thought(model, took, worked),
                    Event::TalkOnly => shared.change(|view| {
                        view.notice =
                            Some("Эта модель умеет только разговаривать, управлять программами она не сможет".into());
                    }),
                })
                .await;
            if matches!(result, Ok(Outcome::Done)) {
                phrases.finish().into_iter().for_each(say);
            }
            match &result {
                Ok(Outcome::Done) => close("done", None),
                Ok(Outcome::Stopped) => close("stopped", None),
                Err(error) => close("failed", Some(journal::reason(error))),
            }
            let is_current = !stop.is_cancelled();
            let chat = {
                let mut view = shared.view();
                let draft = std::mem::take(&mut view.draft);
                let unfinished = view.step.take().map(|text| Step { text, worked: false });
                view.steps.extend(unfinished);
                if !draft.trim().is_empty() {
                    // A new question may already be there: the old answer goes above it.
                    let place =
                        view.chat.lines.iter().rposition(|line| line.author == Author::User && line.text == text);
                    let cut = if result.is_ok() && is_current { "" } else { " …" };
                    let line =
                        crate::history::Line { author: Author::Assistant, text: format!("{}{cut}", draft.trim()) };
                    let place = place.map_or(view.chat.lines.len(), |place| place + 1);
                    view.chat.lines.insert(place, line);
                }
                if is_current {
                    view.phase = if speaker.is_speaking() { Phase::Speaking } else { Phase::Idle };
                }
                if let Err(error) = &result {
                    view.error = Some(format!("{error:#}"));
                    view.can_retry = view.chat.lines.last().is_some_and(|line| line.author == Author::User);
                }
                view.chat.clone()
            };
            save(&shared, &history, &chat);
        });
    }

    /// What can be done without the model, if the user allows it.
    fn understand(&self, text: &str) -> Option<Vec<Wish>> {
        let (on, name) = {
            let view = self.shared.view();
            (view.settings.reflexes, view.settings.name.clone())
        };
        let apps = self.apps.lock().unwrap_or_else(PoisonError::into_inner);
        let now = chrono::Local::now().naive_local();
        // Other systems have no hands for this yet.
        (on && cfg!(windows)).then(|| reflex::understand(text, &Situation { name: &name, apps: &apps, now }))?
    }

    /// The login program takes seconds to start, so it works while the user is still talking.
    /// Whoever asks first gets the token, the others wait for it.
    fn prepare_model(&self) {
        let provider = self.shared.view().settings.current().cloned();
        if let Some(provider) = provider.filter(|p| p.kind == Kind::ChatGpt && !p.model.is_empty()) {
            let (login, client) = (self.login.clone(), self.client.clone());
            spawn_local(async move {
                // The request itself will tell about a problem.
                let token = async { endpoint_of(&provider, &mut *login.lock().await).await };
                let _ = tokio::join!(token, client.prepare(CHATGPT_API));
            });
        }
    }

    fn start_listening(&mut self) {
        // The second press ends the phrase.
        if let Some((listening, _)) = &self.listening {
            listening.finish();
            return;
        }
        if !self.parts.has(Part::Ears) {
            self.shared.change(|view| {
                view.needs_voice_setup = true;
                view.notice = Some("Чтобы говорить голосом, скачай распознавание речи".into());
            });
            return;
        }
        // While a question waits, the voice answers it, and the work goes on.
        if self.shared.view().question.is_some() {
            self.speaker.stop();
        } else {
            self.stop();
        }
        self.key_listens.store(true, Ordering::SeqCst);
        self.listening_id += 1;
        let (id, commands) = (self.listening_id, self.commands.clone());
        let words = self.show_words();
        let listening = listen(
            self.level.clone(),
            move |sound| {
                let _ = words.send(sound);
            },
            move |sound| {
                if let Some(commands) = commands.upgrade() {
                    let _ = commands.send(Command::Heard(id, sound));
                }
            },
        );
        self.listening = Some((listening, Instant::now()));
        self.shared.change(|view| {
            view.phase = Phase::Listening;
            view.heard.clear();
            (view.error, view.can_retry, view.notice) = (None, false, None);
        });
        // The model loads while the user is still talking.
        let (ears, parts) = (self.ears.clone(), self.parts.clone());
        tokio::task::spawn_blocking(move || {
            let _ = with_ears(&ears, &parts, |_| Ok(()));
        });
        self.forget_ears_later();
        self.prepare_voice();
        self.prepare_model();
    }

    /// Listens to the microphone all the time, but only for the name and what follows it.
    fn wait_for_name(&self) {
        let (shared, speaker, parts) = (self.shared.clone(), self.speaker.clone(), self.parts.clone());
        let (commands, key_listens) = (self.commands.clone(), self.key_listens.clone());
        let wanted = move || {
            if commands.strong_count() == 0 {
                return Wanted::Never;
            }
            let (on, name) = {
                let view = shared.view();
                (view.settings.answers_to_name && view.ready.contains(&Part::Ears), view.settings.name.clone())
            };
            if !on {
                Wanted::Off
            } else if key_listens.load(Ordering::SeqCst)
                || speaker.is_saying(|text| wake::after_name(text, &name).is_some())
            {
                Wanted::Deaf
            } else {
                Wanted::Name(name)
            }
        };
        let (ears, shared, commands) = (self.ears.clone(), self.shared.clone(), self.commands.clone());
        let on = move |event| {
            let command = match event {
                wake::Event::Called(listening) => Command::Called(listening),
                wake::Event::Said(listening, text) => Command::Said(listening, text),
                wake::Event::Words(words) => {
                    return shared.change(|view| {
                        if view.phase == Phase::Listening {
                            view.heard = words;
                        }
                    });
                }
                wake::Event::Problem(problem) => return shared.change(|view| view.wake_problem = problem),
            };
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(command);
            }
        };
        let hear = move |sound| with_ears(&ears, &parts, |ears| ears.text(sound));
        Wake { level: self.level.clone(), wanted, hear, on }.start();
    }

    fn called(&mut self, listening: Listening) {
        // The key was pressed at the same moment.
        if self.listening.is_some() {
            listening.cancel();
            return;
        }
        (self.listens_on, self.listened_on) = (false, 0);
        // While a question waits, the voice answers it, and the work goes on.
        if self.shared.view().question.is_some() {
            self.speaker.stop();
        } else {
            self.stop();
        }
        self.listening = Some((listening, Instant::now()));
        self.shared.change(|view| {
            view.called = true;
            view.phase = Phase::Listening;
            view.heard.clear();
            (view.error, view.can_retry, view.notice) = (None, false, None);
        });
        self.prepare_voice();
        self.prepare_model();
    }

    fn prepare_voice(&self) {
        let voice = self.shared.view().settings.voice.clone();
        if voice.speak {
            self.speaker.prepare(&voice);
        }
    }

    /// Recognizes what has been said so far while the user is still speaking.
    fn show_words(&self) -> mpsc::Sender<Sound> {
        let (sender, sounds) = mpsc::channel::<Sound>();
        let (ears, parts, shared) = (self.ears.clone(), self.parts.clone(), self.shared.clone());
        tokio::task::spawn_blocking(move || {
            while let Ok(mut sound) = sounds.recv() {
                // Only the newest matters.
                while let Ok(newer) = sounds.try_recv() {
                    sound = newer;
                }
                let Ok(text) = with_ears(&ears, &parts, |ears| ears.text(sound)) else { return };
                shared.change(|view| {
                    if view.phase == Phase::Listening {
                        view.heard = text;
                    }
                });
            }
        });
        sender
    }

    /// Frees the memory after a while without talking.
    fn forget_ears_later(&self) {
        *self.ears_used.borrow_mut() = Instant::now();
        // The name must be heard at once.
        if self.shared.view().settings.answers_to_name {
            return;
        }
        let (ears, used) = (self.ears.clone(), self.ears_used.clone());
        spawn_local(async move {
            tokio::time::sleep(KEEP_EARS + Duration::from_secs(1)).await;
            if used.borrow().elapsed() >= KEEP_EARS {
                ears.lock().unwrap_or_else(PoisonError::into_inner).take();
            }
        });
    }

    async fn heard(&mut self, sound: Result<Option<Sound>>) -> Result<()> {
        let waiting = self.shared.view().question.is_some();
        let rest = if waiting { Phase::Thinking } else { Phase::Idle };
        let listens_on = self.listens_on;
        let quiet = |shared: &Shared| {
            shared.change(|view| {
                view.phase = rest;
                view.heard.clear();
                if listens_on {
                    return;
                }
                view.notice = Some("Не расслышал, повтори, пожалуйста".into());
            });
        };
        let sound = match sound {
            Ok(Some(sound)) => sound,
            Ok(None) => {
                quiet(&self.shared);
                return Ok(());
            }
            Err(error) => {
                self.shared.change(|view| view.phase = rest);
                return Err(error);
            }
        };
        self.shared.change(|view| view.phase = Phase::Recognizing);
        let start = Instant::now();
        let (ears, parts) = (self.ears.clone(), self.parts.clone());
        let work = move || with_ears(&ears, &parts, |ears| ears.text(sound));
        let text = tokio::task::spawn_blocking(work).await.context("Распознавание речи сломалось")?;
        self.shared.change(|view| {
            view.phase = rest;
            view.heard.clear();
        });
        self.forget_ears_later();
        let text = text?;
        // People say the name after pressing the key too.
        let text = wake::after_name(&text, &self.shared.view().settings.name).filter(|t| !t.is_empty()).unwrap_or(text);
        if text.is_empty() {
            quiet(&self.shared);
        } else {
            self.came = (By::Key, Some(start.elapsed()));
            self.spoken(&text);
        }
        Ok(())
    }

    fn spoken(&mut self, text: &str) {
        if self.shared.view().question.is_some() {
            match spoken_answer(text) {
                Some(yes) => {
                    self.shared.answer(yes);
                }
                None => self.shared.change(|view| {
                    view.notice = Some(format!("Услышал «{text}». Скажи «да» или «нет»"));
                }),
            }
        } else if is_stop(text) {
            self.stop();
        } else {
            self.shared.view().by_voice = true;
            self.ask(text);
        }
    }

    fn connect(&self, id: &str) {
        let Some(provider) = self.shared.view().settings.providers.iter().find(|p| p.id == id).cloned() else { return };
        self.shared.change(|view| {
            view.connections.insert(provider.id.clone(), Connection::Checking);
        });
        let link = Link { shared: self.shared.clone(), login: self.login.clone() };
        spawn_local(async move {
            let result = async {
                let to = link.to(&provider).await?;
                Client::new()?.connect(&to).await
            };
            let connection = match result.await {
                Ok((base, models)) => {
                    let default = default_model(provider.kind, &models);
                    let saved = change_settings(&link.shared, |settings| {
                        let Some(now) = settings.providers.iter_mut().find(|p| p.id == provider.id) else { return };
                        // The user could type another address meanwhile.
                        if now.kind == Kind::Compatible && now.base_url == provider.base_url {
                            now.base_url = base;
                        }
                        if now.model.is_empty() {
                            now.model = default;
                        }
                    });
                    if let Err(error) = saved {
                        link.shared.fail(&error);
                    }
                    Connection::Ready(models)
                }
                Err(error) => Connection::Failed(format!("{error:#}")),
            };
            link.shared.change(|view| {
                view.connections.insert(provider.id, connection);
            });
        });
    }

    async fn sign_out(&mut self) -> Result<()> {
        // A sign-in that waits for the browser holds the lock.
        self.signing_in.cancel();
        let mut login = self.login.lock().await;
        let confirmed = login.take().map_or_else(Login::locate, Ok)?.sign_out().await?;
        self.shared.change(|view| {
            view.connections.remove("chatgpt");
            if !confirmed {
                view.notice = Some(SIGN_OUT_NOT_CONFIRMED.into());
            }
        });
        Ok(())
    }

    /// The second press cancels the waiting for the browser.
    fn sign_in(&mut self) {
        self.signing_in.cancel();
        if self.shared.view().signing_in {
            return;
        }
        self.signing_in = CancellationToken::new();
        let stop = self.signing_in.clone();
        self.shared.change(|view| {
            view.signing_in = true;
            view.connections.remove("chatgpt");
        });
        let (shared, login, commands) = (self.shared.clone(), self.login.clone(), self.commands.clone());
        spawn_local(async move {
            let work = async {
                let mut login = login.lock().await;
                login.insert(Login::locate()?).sign_in().await
            };
            let result = tokio::select! {
                () = stop.cancelled() => None,
                result = work => Some(result),
            };
            shared.change(|view| view.signing_in = false);
            match result {
                Some(Ok(())) => {
                    if let Some(commands) = commands.upgrade() {
                        let _ = commands.send(Command::Connect("chatgpt".into()));
                    }
                }
                Some(Err(error)) => shared.change(|view| {
                    view.connections.insert("chatgpt".into(), Connection::Failed(format!("{error:#}")));
                }),
                None => {}
            }
        });
    }

    fn download(&mut self, part: Part) {
        let stop = CancellationToken::new();
        if let Some(old) = self.downloads.insert(part, stop.clone()) {
            old.cancel();
        }
        self.shared.change(|view| {
            view.downloads.insert(part, Download::default());
        });
        let (shared, parts, commands) = (self.shared.clone(), self.parts.clone(), self.commands.clone());
        spawn_local(async move {
            let mut shown = 0.0;
            let result = parts
                .download(part, &stop, |done| {
                    if done - shown > 0.002 {
                        shown = done;
                        shared.change(|view| view.downloads.entry(part).or_default().done = done);
                    }
                })
                .await;
            let ready = [Part::Ears, Part::Voice].into_iter().filter(|part| parts.has(*part)).collect();
            // Hearing is needed first. The voice comes right after it, and until then Windows speaks.
            let voice = shared.view().settings.voice.clone();
            if part == Part::Ears
                && result.is_ok()
                && voice.speak
                && voice.engine == VoiceEngine::Neural
                && !parts.has(Part::Voice)
                && !shared.view().downloads.contains_key(&Part::Voice)
                && let Some(commands) = commands.upgrade()
            {
                let _ = commands.send(Command::Download(Part::Voice));
            }
            shared.change(|view| {
                view.ready = ready;
                match result {
                    Err(error) if !stop.is_cancelled() => {
                        view.downloads.entry(part).or_default().error = Some(format!("{error:#}"));
                    }
                    _ => {
                        view.downloads.remove(&part);
                    }
                }
            });
        });
    }
}

/// The voice starts a little later than the work ends, and the journal waits for it.
fn write_record(mut record: Record, begun: Instant, shared: &Arc<Shared>, speaker: &Arc<Speaker>) {
    let (shared, speaker) = (shared.clone(), speaker.clone());
    spawn_local(async move {
        let end = Instant::now() + Duration::from_secs(10);
        let started = loop {
            let started = speaker.started().filter(|started| *started >= begun);
            if started.is_some() || !speaker.is_speaking() || Instant::now() > end {
                break started;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        record.voice_ms = started.map(|started| journal::ms(started - begun));
        // The journal is not worth an error: without it everything still works.
        let _ = Journal::new(&shared.folder).write(&record);
    });
}

fn save(shared: &Shared, history: &History, chat: &Chat) {
    let saved = history.save(chat);
    let chats = history.list();
    shared.change(|view| view.chats = chats);
    if let Err(error) = saved {
        shared.fail(&error);
    }
}

/// Does simple things one after another and tells about them in one answer.
/// Nothing means that it was not as simple as it seemed, nothing was done, and the model has to look.
async fn fulfil(
    wishes: Vec<Wish>,
    hands: &Hands,
    timers: &RefCell<CancellationToken>,
    shared: &Arc<Shared>,
    speaker: &Arc<Speaker>,
) -> Option<String> {
    let mut answers = Vec::new();
    for wish in wishes {
        let call =
            async |name: &str, arguments: Value, answer: String| match hands.call_for_user(name, &arguments).await {
                Ok(_) => answer,
                // The rest of the text is for the model.
                Err(error) => {
                    let error = format!("{error:#}");
                    let error = error.split(". ").next().unwrap_or_default();
                    format!("Не вышло: {error}")
                }
            };
        // The parser cannot know what is open, so these can turn out to be about something else.
        let about_window = match &wish {
            Wish::Arrange { window, screen, place } => {
                let (app, last) = target(window);
                let answer = if place == "minimize" { "Свернул" } else { "Готово" };
                Some(("arrange_app", json!({ "app": app, "last": last, "screen": screen, "place": place }), answer))
            }
            Wish::Scroll { window, notches } => {
                let (app, last) = target(window);
                Some(("scroll_app", json!({ "app": app, "last": last, "notches": notches }), "Листаю"))
            }
            Wish::Press { app, buttons, answer } => {
                Some(("press_in_app", json!({ "app": app, "buttons": buttons }), answer.as_str()))
            }
            _ => None,
        };
        if let Some((name, arguments, answer)) = about_window {
            let done = hands.call_for_user(name, &arguments).await;
            if done.is_err() && answers.is_empty() {
                return None;
            }
            answers.push(match done {
                // Never "done" when nothing has changed.
                Ok(done) if done.contains("ничего не изменилось") => "Оно уже там".into(),
                Ok(_) => answer.into(),
                Err(error) => format!("Не вышло: {error:#}"),
            });
            continue;
        }
        answers.push(match wish {
            Wish::OpenApp(app) => call("open_app", json!({ "app": app }), format!("Открываю {app}")).await,
            Wish::CloseApp(app) => call("close_app", json!({ "app": app }), "Закрываю".into()).await,
            Wish::OpenLink(answer, url) => call("open_link", json!({ "url": url }), answer).await,
            Wish::Media(media) => {
                let (action, answer) = match media {
                    Media::Play => ("play", "Включаю"),
                    Media::Pause => ("pause", "Поставил на паузу"),
                    Media::Next => ("next", "Включаю следующую"),
                    Media::Previous => ("previous", "Включаю предыдущую"),
                    Media::Mute => ("mute", "Переключил звук"),
                };
                call("media", json!({ "action": action, "times": 1 }), answer.into()).await
            }
            Wish::Volume(percent) => {
                call("set_volume", json!({ "percent": percent }), format!("Громкость {percent} %")).await
            }
            Wish::Louder(percent) => {
                let action = if percent > 0 { "volume_up" } else { "volume_down" };
                let answer = if percent > 0 { "Сделал громче" } else { "Сделал тише" };
                call("media", json!({ "action": action, "times": percent.abs() / 2 }), answer.into()).await
            }
            Wish::NowPlaying => match hands.call_for_user("now_playing", &json!({})).await {
                Ok(name) => format!("Играет {name}"),
                Err(_) => "Сейчас ничего не играет".into(),
            },
            Wish::Timer { seconds, about } => {
                let time = reflex::duration(seconds);
                start_timer(seconds, &about, timers, shared, speaker);
                if about.is_empty() {
                    format!("Засёк {time}")
                } else {
                    format!("Напомню через {time}: {about}")
                }
            }
            Wish::CancelTimers => {
                timers.replace(CancellationToken::new()).cancel();
                "Отменил все таймеры".into()
            }
            Wish::Say(answer) => answer,
            // It cannot be a part of a longer request.
            Wish::NewChat | Wish::Arrange { .. } | Wish::Scroll { .. } | Wish::Press { .. } => continue,
        });
    }
    Some(answers.join(". "))
}

/// The name of the program, if there is one, and whether it is the last window.
fn target(window: &Target) -> (Option<&str>, bool) {
    match window {
        Target::Named(app) => (Some(app), false),
        Target::Last => (None, true),
        Target::Front => (None, false),
    }
}

/// Works while the program does: after a restart there are no timers.
fn start_timer(
    seconds: u64,
    about: &str,
    timers: &RefCell<CancellationToken>,
    shared: &Arc<Shared>,
    speaker: &Arc<Speaker>,
) {
    let text = if about.is_empty() {
        format!("Время вышло: {}", reflex::duration(seconds))
    } else {
        format!("Напоминаю: {about}")
    };
    let (stop, shared, speaker) = (timers.borrow().clone(), shared.clone(), speaker.clone());
    spawn_local(async move {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(seconds)) => {}
        }
        // Tests can run at night.
        #[cfg(all(windows, not(test)))]
        unsafe {
            use windows::Win32::System::Diagnostics::Debug::MessageBeep;
            use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
            let _ = MessageBeep(MB_ICONASTERISK);
        }
        let voice = shared.view().settings.voice.clone();
        shared.change(|view| {
            view.notice = Some(text.clone());
            view.summon = true;
        });
        if voice.speak {
            speaker.say(text, &voice);
        }
    });
}

fn change_settings(shared: &Shared, change: impl FnOnce(&mut Settings)) -> Result<()> {
    let settings = {
        let mut view = shared.view();
        change(&mut view.settings);
        view.settings.clone()
    };
    (shared.wake)();
    settings.save(&shared.folder)
}

fn with_ears<T>(
    ears: &Mutex<Option<Recognizer>>,
    parts: &Parts,
    work: impl FnOnce(&mut Recognizer) -> Result<T>,
) -> Result<T> {
    let mut ears = ears.lock().unwrap_or_else(PoisonError::into_inner);
    if ears.is_none() {
        *ears = Some(Recognizer::open(parts)?);
    }
    work(ears.as_mut().context("no recognizer")?)
}

/// Terra is fast and good with programs, Luna is the next best. Other services: only if there is no choice.
pub fn default_model(kind: Kind, models: &[Model]) -> String {
    let known = ["gpt-6.1-terra", "terra", "luna"];
    let best = known.iter().find_map(|name| models.iter().find(|m| kind == Kind::ChatGpt && m.id.contains(name)));
    let first = models.first().filter(|_| kind == Kind::ChatGpt || models.len() == 1);
    best.or(first).map(|model| model.id.clone()).unwrap_or_default()
}

fn normal(text: &str) -> String {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Only a short clear answer counts: a risky action must not start by mistake.
fn spoken_answer(text: &str) -> Option<bool> {
    match normal(text).as_str() {
        "да" | "да да" | "да конечно" | "да разрешаю" | "разрешаю" | "можно" | "yes" => {
            Some(true)
        }
        "нет" | "нет нет" | "нет не надо" | "не надо" | "нельзя" | "отмена" | "стоп" | "стой" | "no" => {
            Some(false)
        }
        _ => None,
    }
}

fn is_stop(text: &str) -> bool {
    ["стоп", "стой", "хватит", "отмена", "замолчи", "stop"].contains(&normal(text).as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spoken_yes_must_be_clear() {
        assert_eq!(spoken_answer("Да."), Some(true));
        assert_eq!(spoken_answer("Нет, не надо!"), Some(false));
        for unclear in ["да ну нет", "давай", "не да", "можно попозже", ""] {
            assert_eq!(spoken_answer(unclear), None, "{unclear}");
        }
        assert!(is_stop("Стоп!") && !is_stop("стоп-кран"));
    }

    #[test]
    fn chooses_a_model_only_when_it_is_clear() {
        let model = |id: &str| Model { id: id.into(), name: id.into() };
        let many = [model("gpt-6.3-astra"), model("gpt-6-luna"), model("gpt-6-terra"), model("gpt-6.1-terra")];
        assert_eq!(default_model(Kind::ChatGpt, &many), "gpt-6.1-terra");
        assert_eq!(default_model(Kind::ChatGpt, &many[..3]), "gpt-6-terra");
        assert_eq!(default_model(Kind::ChatGpt, &many[..2]), "gpt-6-luna");
        assert_eq!(default_model(Kind::Compatible, &many), "");
        assert_eq!(default_model(Kind::Compatible, &many[..1]), "gpt-6.3-astra");
    }

    #[cfg(windows)]
    mod whole {
        use super::*;
        use crate::llm::testing::{events, serve};
        use crate::storage::testing::Folder;
        use serde_json::json;

        async fn until(engine: &Engine, what: &str, done: impl Fn(&View) -> bool) {
            for _ in 0..500 {
                if done(&engine.view()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("waited too long: {what}");
        }

        fn says(text: &str) -> (u16, String) {
            (200, events(&[json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]})]))
        }

        fn start(folder: &Folder, base: &str) -> Engine {
            let engine = Engine::start(&folder.0, || {}).unwrap();
            let mut settings = engine.view().settings.clone();
            settings.voice.speak = false;
            settings.add(Provider::compatible("Тест", base));
            engine.change_settings(settings);
            engine
        }

        #[tokio::test]
        async fn connects_answers_and_remembers_after_a_restart() {
            let folder = Folder::new();
            let list = json!({"data":[{"id":"model"}]}).to_string();
            let replies = vec![(200, list), says("Привет!"), (500, "{}".into()), says("Снова привет"), says("Помню")];
            let (base, server) = serve(replies).await;
            let engine = start(&folder, &format!("{base}/v1/"));
            let id = engine.view().settings.active.clone();
            engine.send(Command::Connect(id.clone()));
            until(&engine, "models", |v| matches!(v.connections.get(&id), Some(Connection::Ready(m)) if m.len() == 1))
                .await;
            assert_eq!(engine.view().settings.current().unwrap().model, "model");

            engine.send(Command::Ask("раз".into()));
            until(&engine, "the first answer", |v| v.chat.lines.len() == 2 && v.phase == Phase::Idle).await;
            engine.send(Command::Ask("два".into()));
            until(&engine, "the error", |v| v.error.is_some() && v.can_retry).await;
            engine.send(Command::Retry);
            until(&engine, "the second answer", |v| v.chat.lines.len() == 4 && v.phase == Phase::Idle).await;
            assert!(engine.view().error.is_none());
            until(&engine, "the saved dialog", |v| !v.chats.is_empty()).await;
            drop(engine);

            let engine = Engine::start(&folder.0, || {}).unwrap();
            until(&engine, "old dialogs", |v| v.chats.len() == 1).await;
            let saved = engine.view().chats[0].clone();
            assert_eq!(saved.title, "раз");
            engine.send(Command::OpenChat(saved.id.clone()));
            until(&engine, "the old dialog", |v| v.chat.lines.len() == 4).await;
            engine.send(Command::Ask("три".into()));
            until(&engine, "the third answer", |v| v.chat.lines.len() == 6).await;
            let sent = &server.await.unwrap()[4].1["messages"];
            assert_eq!(sent[1]["content"], "раз");
            assert_eq!(sent[4]["content"], "Снова привет");
            engine.send(Command::DeleteChat(saved.id));
            until(&engine, "the removal", |v| v.chats.is_empty() && v.chat.lines.is_empty()).await;
        }

        #[tokio::test]
        async fn stops_and_answers_the_next_question() {
            // This service takes the request and never answers.
            let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let folder = Folder::new();
            let engine = start(&folder, &format!("http://{}", silent.local_addr().unwrap()));
            let mut settings = engine.view().settings.clone();
            settings.providers[0].model = "m".into();
            engine.change_settings(settings.clone());
            engine.send(Command::Ask("долго".into()));
            let _held = silent.accept().await.unwrap();
            assert_eq!(engine.view().phase, Phase::Thinking);
            engine.send(Command::Stop);
            until(&engine, "the stop", |v| v.phase == Phase::Idle && v.error.is_none()).await;

            let (base, _server) = serve(vec![says("Быстро")]).await;
            settings.providers[0].base_url = base;
            engine.change_settings(settings);
            engine.send(Command::Ask("быстро".into()));
            until(&engine, "the answer", |v| v.chat.lines.last().is_some_and(|l| l.text == "Быстро")).await;
        }

        /// No model is connected here, so nobody else could answer.
        #[tokio::test]
        async fn does_simple_things_without_a_model() {
            let folder = Folder::new();
            let engine = Engine::start(&folder.0, || {}).unwrap();
            let mut settings = engine.view().settings.clone();
            settings.voice.speak = false;
            engine.change_settings(settings.clone());
            let last = |v: &View, text: &str| v.chat.lines.last().is_some_and(|line| line.text.contains(text));
            engine.send(Command::Ask("Сколько будет 12 на 7?".into()));
            until(&engine, "the sum", |v| last(v, "84") && v.by_reflex && v.chats.len() == 1).await;
            engine.send(Command::Ask("поставь таймер на 1 секунду".into()));
            until(&engine, "the timer", |v| last(v, "Засёк")).await;
            until(&engine, "the end of the timer", |v| v.summon && v.notice.is_some()).await;
            engine.send(Command::Ask("новый разговор".into()));
            until(&engine, "a new dialog", |v| v.chat.lines.is_empty()).await;

            settings.reflexes = false;
            engine.change_settings(settings.clone());
            engine.send(Command::Ask("Сколько будет 12 на 7?".into()));
            until(&engine, "the need of a model", |v| v.error.is_some()).await;

            let journal = || {
                let days = std::fs::read_dir(folder.0.join("journal")).into_iter().flatten().flatten();
                days.map(|day| std::fs::read_to_string(day.path()).unwrap()).collect::<String>()
            };
            until(&engine, "the journal", |_| journal().lines().count() == 3).await;
            let lines: Vec<Value> = journal().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            assert_eq!(
                (&lines[0]["end"], &lines[0]["model"], &lines[0]["by"]),
                (&"done".into(), &"".into(), &"typing".into())
            );
            assert_eq!(lines[0]["request_chars"], "Сколько будет 12 на 7?".chars().count());
            assert!(!journal().contains("Сколько будет"));
            assert_eq!(lines[2]["end"], "failed");
            assert!(!journal().contains("Получается"), "answers are not written");
            settings.journal = false;
            engine.change_settings(settings);
            engine.send(Command::Ask("просьба без журнала".into()));
            until(&engine, "the end", |v| v.phase == Phase::Idle && v.chat.lines.len() == 2 && v.error.is_some()).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(journal().lines().count(), 3);
        }

        #[tokio::test]
        async fn says_what_is_missing() {
            let folder = Folder::new();
            let engine = Engine::start(&folder.0, || {}).unwrap();
            engine.send(Command::Ask("напиши стих про чайник".into()));
            until(&engine, "the hint", |v| v.error.as_ref().is_some_and(|e| e.contains("нужна модель"))).await;
            engine.send(Command::ToggleTalk);
            until(&engine, "the voice setup", |v| v.needs_voice_setup).await;
        }
    }
}
