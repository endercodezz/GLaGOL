//! Dialogs and settings. Every change is saved at once, there is no "apply".

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, Slider, TextEdit, Ui};

use super::hotkeys::{self, Action};
use super::look::{self, Icon, icon_button, main_button};
use crate::engine::{Command, Connection, Engine, View};
use crate::llm::{Model, exposes_key};
use crate::settings::{Engine as VoiceEngine, Kind, PRESETS, Provider, Settings};
use crate::voice::parts::{Part, Parts, STYLES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Chats,
    Models,
    Voice,
    Manner,
    Keys,
}

const PAGES: [(Page, &str); 5] = [
    (Page::Chats, "Диалоги"),
    (Page::Models, "Модель"),
    (Page::Voice, "Голос"),
    (Page::Manner, "Характер"),
    (Page::Keys, "Клавиши"),
];

/// What the user should know before choosing, and where the keys are given out.
const SERVICES: [(&str, &str, Option<&str>); 5] = [
    ("OpenAI", "модели GPT по ключу, оплата по расходу", Some("https://platform.openai.com/api-keys")),
    ("OpenRouter", "сотни моделей по одному ключу, есть бесплатные", Some("https://openrouter.ai/keys")),
    ("DeepSeek", "недорогие модели по ключу", Some("https://platform.deepseek.com/api_keys")),
    ("Ollama", "модель на этом компьютере, без интернета", None),
    ("LM Studio", "модель на этом компьютере, без интернета", None),
];

/// The tallest page, the rest is scrolled.
const HEIGHT: f32 = 430.0;

#[derive(Default)]
pub struct Pages {
    pub key_problems: Vec<(Action, String)>,
    /// The key the user is typing: which provider and what.
    key: (String, String),
    search: String,
    adding: bool,
    /// The list of models is open.
    choosing: bool,
    /// The text that the model gets anyway is shown.
    reading: bool,
    /// The user presses new keys for this action.
    catching: Option<Action>,
    removing: Option<String>,
    talk: bool,
    /// Read from the system once, not in every frame.
    #[cfg(windows)]
    autostart: Option<bool>,
    #[cfg(windows)]
    autostart_error: Option<String>,
}

impl Pages {
    pub fn is_catching(&self) -> bool {
        self.catching.is_some()
    }

    /// The user opened a dialog: time to go back to the talk.
    pub fn talk_wanted(&mut self) -> bool {
        std::mem::take(&mut self.talk)
    }

    pub fn leave(&mut self) {
        self.key = Default::default();
        self.search.clear();
        (self.adding, self.choosing, self.catching, self.removing) = (false, false, None, None);
    }

    pub fn show(&mut self, ui: &mut Ui, page: &mut Page, engine: &Engine) {
        if engine.view().settings.providers.is_empty() && *page == Page::Models {
            self.welcome(ui, engine);
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (other, name) in PAGES {
                if look::tab(ui, name, *page == other).clicked() {
                    *page = other;
                    self.leave();
                }
            }
        });
        ui.add_space(8.0);
        let mut commands = Vec::new();
        let mut settings = engine.view().settings.clone();
        ScrollArea::vertical().max_height(HEIGHT).show(ui, |ui| {
            ui.set_width(ui.available_width() - 6.0);
            let view = engine.view();
            match page {
                Page::Chats => self.chats(ui, &view, &mut commands),
                Page::Models => self.models(ui, &view, &mut settings, &mut commands),
                Page::Voice => voice(ui, &view, &mut settings, &mut commands),
                Page::Manner => {
                    self.manner(ui, &mut settings);
                    self.journal(ui, &view, &mut settings, &mut commands);
                }
                Page::Keys => self.keys(ui, &mut settings),
            }
        });
        // The engine could change the settings meanwhile, but not in the same moment.
        if settings != engine.view().settings {
            engine.change_settings(settings);
        }
        commands.into_iter().for_each(|command| engine.send(command));
    }

    fn chats(&mut self, ui: &mut Ui, view: &View, commands: &mut Vec<Command>) {
        let palette = &look::PALETTE;
        if main_button(ui, "Новый разговор").clicked() {
            commands.push(Command::NewChat);
            self.talk = true;
        }
        if view.chats.is_empty() {
            ui.label(
                RichText::new("Здесь появятся прошлые разговоры. Они хранятся только на этом компьютере.")
                    .color(palette.muted),
            );
        }
        for chat in &view.chats {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.removing.as_deref() == Some(&chat.id) {
                        if ui.button("Оставить").clicked() {
                            self.removing = None;
                        }
                        if ui.button(RichText::new("Удалить навсегда").color(palette.alert)).clicked() {
                            commands.push(Command::DeleteChat(chat.id.clone()));
                            self.removing = None;
                        }
                    } else if icon_button(ui, Icon::Trash, "Удалить разговор", palette.muted).clicked() {
                        self.removing = Some(chat.id.clone());
                    }
                    let day = chat.updated.format("%d.%m %H:%M").to_string();
                    ui.label(RichText::new(day).color(palette.muted).small());
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let open = chat.id == view.chat.id;
                        let title = RichText::new(&chat.title);
                        let title = if open { title.font(look::strong(15.0)) } else { title };
                        let row = egui::Button::selectable(false, (title, egui::Atom::grow()))
                            .truncate()
                            .min_size(egui::vec2(ui.available_width(), 32.0));
                        if ui.add(row).clicked() {
                            commands.push(Command::OpenChat(chat.id.clone()));
                            self.talk = true;
                        }
                    });
                });
            });
        }
    }

    fn journal(&mut self, ui: &mut Ui, view: &View, settings: &mut Settings, commands: &mut Vec<Command>) {
        /// No dialog and no provider has such a name.
        const ALL: &str = "the journal";
        let palette = &look::PALETTE;
        look::switch(
            ui,
            &mut settings.journal,
            "Вести журнал просьб",
            "Длина просьб, шаги и время, чтобы понять, что ускорить. Хранится только на этом компьютере 60 дней и сам \
             никуда не отправляется. Пароли, тексты сообщений, содержимое окон и звук туда не попадают.",
        );
        ui.horizontal(|ui| {
            if self.removing.as_deref() == Some(ALL) {
                if ui.button(RichText::new("Удалить навсегда").color(palette.alert)).clicked() {
                    commands.push(Command::ClearJournal);
                    self.removing = None;
                }
                if ui.button("Оставить").clicked() {
                    self.removing = None;
                }
            } else {
                if ui.button("Собрать журнал").clicked() {
                    commands.push(Command::CollectJournal);
                }
                if ui.button("Удалить журнал").clicked() {
                    self.removing = Some(ALL.into());
                }
            }
        });
        if let Some((text, worked)) = &view.journal {
            ui.label(RichText::new(text).color(if *worked { palette.good } else { palette.alert }));
        }
    }

    /// The first start: one question and nothing else.
    fn welcome(&mut self, ui: &mut Ui, engine: &Engine) {
        let palette = &look::PALETTE;
        ui.label(RichText::new("Подключи модель").heading());
        ui.label(
            RichText::new(
                "Открыть программу, сменить громкость или засечь время можно и без неё. Для остального нужна модель.",
            )
            .color(palette.muted),
        );
        ui.add_space(4.0);
        let mut settings = engine.view().settings.clone();
        let mut commands = Vec::new();
        if cfg!(windows) {
            if main_button(ui, "Продолжить с ChatGPT").clicked() {
                settings.use_chatgpt();
                commands.push(Command::SignIn);
            }
            ui.label(RichText::new("Твоя подписка, вход через браузер, ключ не нужен.").color(palette.muted).small());
            ui.add_space(8.0);
            ui.label(RichText::new("Или другая модель").font(look::strong(14.0)));
        }
        ScrollArea::vertical().max_height(HEIGHT - 60.0).show(ui, |ui| {
            self.other_services(ui, &mut settings, &mut commands);
        });
        ui.add_space(4.0);
        if ui.button("Решу позже").clicked() {
            self.talk = true;
        }
        if settings != engine.view().settings {
            engine.change_settings(settings);
        }
        commands.into_iter().for_each(|command| engine.send(command));
    }

    /// Every service with a word about it.
    fn services(&mut self, ui: &mut Ui, settings: &mut Settings, commands: &mut Vec<Command>) {
        let has_chatgpt = settings.providers.iter().any(|provider| provider.kind == Kind::ChatGpt);
        if cfg!(windows) && !has_chatgpt && service(ui, "ChatGPT", "твоя подписка, вход через браузер, без ключа")
        {
            settings.use_chatgpt();
            commands.push(Command::SignIn);
            self.adding = false;
        }
        self.other_services(ui, settings, commands);
    }

    fn other_services(&mut self, ui: &mut Ui, settings: &mut Settings, commands: &mut Vec<Command>) {
        for preset in PRESETS {
            let about = SERVICES.iter().find(|(name, ..)| *name == preset.name).map_or("", |(_, about, _)| about);
            if service(ui, preset.name, about) {
                let provider = Provider::compatible(preset.name, preset.base_url);
                if !preset.needs_key {
                    commands.push(Command::Connect(provider.id.clone()));
                }
                self.add(settings, provider);
            }
        }
        if service(ui, "Другой сервис", "любой адрес, который понимает запросы как у OpenAI")
        {
            self.add(settings, Provider::compatible("Мой сервис", ""));
        }
    }

    fn models(&mut self, ui: &mut Ui, view: &View, settings: &mut Settings, commands: &mut Vec<Command>) {
        let active = settings.active.clone();
        for index in 0..settings.providers.len() {
            let provider = &mut settings.providers[index];
            let chosen = provider.id == active;
            let row = service_row(ui, &provider.name, if chosen { "" } else { &provider.model }, chosen);
            if chosen {
                if matches!(view.connections.get(&provider.id), Some(Connection::Ready(_))) {
                    let at = egui::pos2(row.rect.right() - 12.0, row.rect.center().y);
                    ui.painter().circle_filled(at, 4.0, look::PALETTE.good);
                }
                match provider.kind {
                    Kind::ChatGpt => self.chatgpt(ui, view, provider, commands),
                    Kind::Compatible => self.compatible(ui, view, provider, commands),
                }
                ui.add_space(6.0);
            } else if row.clicked() {
                settings.active.clone_from(&provider.id);
                self.search.clear();
                self.key = Default::default();
                commands.push(Command::Connect(provider.id.clone()));
            }
        }
        let ready = settings.current().is_some_and(|provider| !provider.model.is_empty());
        if self.adding {
            ui.separator();
            self.services(ui, settings, commands);
            return;
        }
        ui.horizontal(|ui| {
            if ready && view.chats.is_empty() && main_button(ui, "Начать разговор").clicked() {
                self.talk = true;
            }
            self.adding = ui.button("Добавить сервис").clicked();
        });
    }

    fn add(&mut self, settings: &mut Settings, provider: Provider) {
        settings.add(provider);
        self.adding = false;
        self.search.clear();
        self.key = Default::default();
    }

    fn chatgpt(&mut self, ui: &mut Ui, view: &View, provider: &mut Provider, commands: &mut Vec<Command>) {
        let ready = matches!(view.connections.get(&provider.id), Some(Connection::Ready(_)));
        ui.horizontal(|ui| {
            if view.signing_in {
                ui.label("Подтверди вход в браузере…");
                if ui.button("Отменить").clicked() {
                    commands.push(Command::SignIn);
                }
            } else if ready {
                if ui.button("Выйти из ChatGPT").clicked() {
                    commands.push(Command::SignOut);
                }
            } else {
                if main_button(ui, "Войти в ChatGPT").clicked() {
                    commands.push(Command::SignIn);
                }
                if ui.button("Проверить").clicked() {
                    commands.push(Command::Connect(provider.id.clone()));
                }
            }
        });
        self.connection(ui, view, provider);
        self.remove(ui, provider, commands);
    }

    fn compatible(&mut self, ui: &mut Ui, view: &View, provider: &mut Provider, commands: &mut Vec<Command>) {
        let palette = &look::PALETTE;
        if !PRESETS.iter().any(|preset| preset.name == provider.name) {
            field(ui, "Название", &mut provider.name, "");
        }
        let address = field(ui, "Адрес API", &mut provider.base_url, "https://…/v1");
        if exposes_key(&provider.base_url) {
            ui.label(
                RichText::new("Адрес без https: ключ и разговоры может прочитать кто угодно в сети")
                    .color(palette.alert),
            );
        }
        if self.key.0 != provider.id {
            self.key = (provider.id.clone(), String::new());
        }
        let has_key = view.keys.get(&provider.id).copied().unwrap_or(false);
        let hint = if has_key {
            "сохранён, можно вписать новый"
        } else {
            "если сервис его требует"
        };
        let mut sent = false;
        ui.horizontal(|ui| {
            label(ui, "Ключ API");
            let width = ui.available_width() - 120.0;
            let edit = line(&mut self.key.1).password(true).hint_text(hint).desired_width(width);
            let response = ui.add(edit);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::PasswordInput, true, "Ключ API"));
            let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if !self.key.1.trim().is_empty() && (main_button(ui, "Сохранить").clicked() || entered) {
                let key = std::mem::take(&mut self.key.1);
                commands.push(Command::SetKey { provider: provider.id.clone(), key });
                sent = true;
            }
        });
        let site = PRESETS.iter().find(|preset| preset.base_url == provider.base_url);
        let link = SERVICES.iter().find(|(name, ..)| site.is_some_and(|site| site.name == *name)).and_then(|s| s.2);
        if let Some(link) = link.filter(|_| !has_key) {
            ui.horizontal(|ui| {
                label(ui, "");
                ui.hyperlink_to("Получить ключ на сайте сервиса", link);
            });
        }
        let entered = address.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            label(ui, "");
            if (ui.button("Проверить подключение").clicked() || entered) && !sent {
                commands.push(Command::Connect(provider.id.clone()));
            }
            // Not where "save" was: a double click must not delete the new key.
            if has_key && look::quiet_button(ui, "Удалить ключ").clicked() {
                commands.push(Command::SetKey { provider: provider.id.clone(), key: String::new() });
            }
        });
        self.connection(ui, view, provider);
        self.remove(ui, provider, commands);
    }

    fn connection(&mut self, ui: &mut Ui, view: &View, provider: &mut Provider) {
        let palette = &look::PALETTE;
        match view.connections.get(&provider.id) {
            Some(Connection::Checking) => {
                ui.label(RichText::new("Подключаюсь…").color(palette.muted));
            }
            Some(Connection::Failed(error)) => {
                ui.label(RichText::new(error).color(palette.alert));
            }
            Some(Connection::Ready(models)) => {
                let text = format!("Подключено, моделей: {}", models.len());
                ui.label(RichText::new(text).color(palette.good));
            }
            None => {}
        }
        field(ui, "Модель", &mut provider.model, "название модели");
        if let Some(Connection::Ready(models)) = view.connections.get(&provider.id) {
            if !self.choosing && !provider.model.is_empty() {
                ui.horizontal(|ui| {
                    label(ui, "");
                    self.choosing = look::quiet_button(ui, "Выбрать из списка").clicked();
                });
            } else {
                self.choose_model(ui, models, provider);
            }
        }
    }

    fn choose_model(&mut self, ui: &mut Ui, models: &[Model], provider: &mut Provider) {
        let palette = &look::PALETTE;
        if models.len() > 12 {
            field(ui, "Поиск", &mut self.search, "часть названия");
        }
        let wanted = self.search.trim().to_lowercase();
        let fits =
            |model: &&Model| model.id.to_lowercase().contains(&wanted) || model.name.to_lowercase().contains(&wanted);
        let found: Vec<_> = models.iter().filter(fits).collect();
        let mut picked = false;
        egui::Frame::new().fill(palette.field).corner_radius(8).inner_margin(6).show(ui, |ui| {
            let spacing = ui.spacing_mut();
            (spacing.item_spacing.y, spacing.interact_size.y, spacing.button_padding.y) = (0.0, 26.0, 2.0);
            ScrollArea::vertical().id_salt("models").max_height(150.0).show_rows(ui, 26.0, found.len(), |ui, rows| {
                ui.set_width(ui.available_width());
                for model in &found[rows] {
                    let chosen = model.id == provider.model;
                    let text = RichText::new(&model.id).color(if chosen { palette.glow } else { palette.text });
                    let row = egui::Button::selectable(false, text)
                        .truncate()
                        .min_size(egui::vec2(ui.available_width(), 26.0));
                    if ui.add(row).on_hover_text(&model.name).clicked() {
                        provider.model = model.id.clone();
                        picked = true;
                    }
                }
            });
        });
        if picked {
            self.choosing = false;
        }
    }

    fn remove(&mut self, ui: &mut Ui, provider: &Provider, commands: &mut Vec<Command>) {
        let palette = &look::PALETTE;
        ui.horizontal(|ui| {
            if self.removing.as_deref() == Some(&provider.id) {
                if ui.button(RichText::new("Убрать сервис и его ключ").color(palette.alert)).clicked()
                {
                    commands.push(Command::RemoveProvider(provider.id.clone()));
                    self.removing = None;
                }
                if ui.button("Оставить").clicked() {
                    self.removing = None;
                }
            } else if look::quiet_button(ui, "Убрать сервис").clicked() {
                self.removing = Some(provider.id.clone());
            }
        });
    }

    fn manner(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let palette = &look::PALETTE;
        field(ui, "Имя", &mut settings.name, "Говорун");
        ui.add_space(4.0);
        ui.label(RichText::new("Как себя вести").font(look::strong(14.0)));
        ui.label(
            RichText::new("Это системная инструкция: модель получает её с каждой просьбой.")
                .color(palette.muted)
                .small(),
        );
        let hint = "Например: зови меня Капитан, шути, музыку включай в Spotify, отвечай одной фразой";
        let rules = TextEdit::multiline(&mut settings.rules)
            .hint_text(hint)
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 8));
        let rules = ui.add(rules);
        rules.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, "Как себя вести"));
        let text = if self.reading {
            "Скрыть то, что модель знает и так"
        } else {
            "Что модель знает и так"
        };
        if look::quiet_button(ui, text).clicked() {
            self.reading = !self.reading;
        }
        if self.reading {
            let base = crate::prompt::base(&settings.name, cfg!(windows));
            ui.label(RichText::new(base).color(palette.muted).size(13.0));
        }
        ui.add_space(4.0);
        if cfg!(windows) {
            look::switch(
                ui,
                &mut settings.reflexes,
                "Простое делать сразу, без модели",
                "Программы, сайты, окна, музыка, громкость, таймеры и счёт. Быстрее и не тратит деньги.",
            );
        }
        #[cfg(windows)]
        {
            let mut on = *self.autostart.get_or_insert_with(crate::autostart::is_on);
            if look::switch(ui, &mut on, "Запускать вместе с Windows", "") {
                self.autostart_error = crate::autostart::set(on).err().map(|error| format!("{error:#}"));
                self.autostart = None;
            }
            if let Some(error) = &self.autostart_error {
                ui.label(RichText::new(error).color(palette.alert));
            }
        }
    }

    fn keys(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let palette = &look::PALETTE;
        ui.label(RichText::new("Сочетания работают в любой программе.").color(palette.muted));
        for (action, name, help) in [
            (Action::Talk, "Говорить", "Держи, пока говоришь. Или нажми раз и говори: пауза закончит."),
            (Action::Show, "Показать окно", "Открывает и прячет окно."),
            (Action::Stop, "Остановить", "Прерывает ответ, речь и действия."),
        ] {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.catching == Some(action) {
                        ui.label(RichText::new("Нажми сочетание, Esc — отмена").color(palette.glow));
                    } else {
                        let keys = action.keys(&settings.hotkeys);
                        let has_keys = !keys.is_empty();
                        if has_keys && icon_button(ui, Icon::Close, "Отключить сочетание", palette.muted).clicked()
                        {
                            action.keys_mut(&mut settings.hotkeys).clear();
                        }
                        let keys = action.keys(&settings.hotkeys);
                        let text = if has_keys { keys } else { "Задать" };
                        if ui.button(text).on_hover_text("Изменить").clicked() {
                            self.catching = Some(action);
                        }
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(name);
                        ui.add(egui::Label::new(RichText::new(help).color(palette.muted).small()).wrap());
                    });
                });
            });
            ui.add_space(4.0);
            if let Some((_, problem)) = self.key_problems.iter().find(|(other, _)| *other == action) {
                ui.label(RichText::new(problem).color(palette.alert));
            }
        }
        if let Some(action) = self.catching {
            if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                self.catching = None;
            } else if let Some(keys) = ui.input(hotkeys::typed) {
                *action.keys_mut(&mut settings.hotkeys) = keys;
                self.catching = None;
            }
        }
    }
}

fn voice(ui: &mut Ui, view: &View, settings: &mut Settings, commands: &mut Vec<Command>) {
    let palette = &look::PALETTE;
    let has = |part| view.ready.contains(&part);
    ui.label(RichText::new("Распознавание речи").font(look::strong(14.0)));
    if has(Part::Ears) {
        ui.label(RichText::new("Готово. Запись не покидает компьютер.").color(palette.good));
    } else {
        ui.label("Речь распознаётся на этом компьютере, запись никуда не уходит. Модель нужно один раз скачать. Следом скачается живой голос, если он выбран.");
        download(ui, view, Part::Ears, commands);
    }
    let about = format!(
        "Скажи «{}, открой браузер». Микрофон включён всё время, но слушает его только этот компьютер: \
         слова без имени сразу забываются и никуда не уходят.",
        settings.name
    );
    look::switch(ui, &mut settings.answers_to_name, "Откликаться на имя", &about);
    if let Some(problem) = view.wake_problem.as_ref().filter(|_| settings.answers_to_name) {
        ui.label(RichText::new(problem).color(palette.alert));
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Озвучка").font(look::strong(14.0)));
    let voice = &mut settings.voice;
    look::switch(ui, &mut voice.speak, "Произносить ответы вслух", "");
    ui.add_enabled_ui(voice.speak, |ui| {
        ui.horizontal(|ui| {
            for (engine, name) in [(VoiceEngine::Neural, "Живой"), (VoiceEngine::System, "Голос Windows")]
            {
                if (cfg!(windows) || engine == VoiceEngine::Neural)
                    && look::pill(ui, name, voice.engine == engine).clicked()
                {
                    voice.engine = engine;
                }
            }
        });
        if voice.engine == VoiceEngine::Neural {
            if has(Part::Voice) {
                ui.horizontal_wrapped(|ui| {
                    for (index, style) in STYLES.into_iter().enumerate() {
                        let name = if index < 5 {
                            format!("Женский {}", index + 1)
                        } else {
                            format!("Мужской {}", index - 4)
                        };
                        if look::pill(ui, &name, voice.style == style).clicked() {
                            voice.style = style.to_owned();
                        }
                    }
                });
            } else {
                ui.label(
                    RichText::new("Пока он не скачан, говорит голос Windows. Скачать нужно один раз, дальше работает без интернета.").color(palette.muted),
                );
                download(ui, view, Part::Voice, commands);
            }
        }
        ui.horizontal(|ui| {
            ui.label("Скорость");
            ui.add(Slider::new(&mut voice.speed, 0.7..=1.6).step_by(0.05).fixed_decimals(2));
        });
        let can_speak = cfg!(windows) || has(Part::Voice);
        if ui.add_enabled(can_speak, egui::Button::new("Послушать")).clicked() {
            commands.push(Command::TryVoice);
        }
    });
    if let Some(error) = &view.error {
        ui.label(RichText::new(error).color(palette.alert));
    }
}

fn download(ui: &mut Ui, view: &View, part: Part, commands: &mut Vec<Command>) {
    let palette = &look::PALETTE;
    match view.downloads.get(&part) {
        Some(state) if state.error.is_none() => {
            look::progress(ui, state.done, &format!("Скачиваю: {:.0} %", state.done * 100.0));
            if ui.button("Остановить").clicked() {
                commands.push(Command::StopDownload(part));
            }
        }
        state => {
            if let Some(error) = state.and_then(|state| state.error.as_ref()) {
                ui.label(RichText::new(error).color(palette.alert));
            }
            let size = Parts::size(part) / 1_000_000;
            if main_button(ui, &format!("Скачать, {size} МБ")).clicked() {
                commands.push(Command::Download(part));
            }
        }
    }
}

fn label(ui: &mut Ui, name: &str) {
    let palette = &look::PALETTE;
    column(ui, 82.0, RichText::new(name).color(palette.muted));
}

fn column(ui: &mut Ui, width: f32, text: RichText) -> egui::Response {
    ui.allocate_ui_with_layout(egui::vec2(width, 34.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(width);
        ui.label(text)
    })
    .inner
}

fn field(ui: &mut Ui, name: &str, text: &mut String, hint: &str) -> egui::Response {
    ui.horizontal(|ui| {
        label(ui, name);
        let response = ui.add(line(text).hint_text(hint).desired_width(ui.available_width()));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
        response
    })
    .inner
}

/// A line of the list of services. Returns true when it is chosen.
fn service(ui: &mut Ui, name: &str, about: &str) -> bool {
    service_row(ui, name, about, false).clicked()
}

fn service_row(ui: &mut Ui, name: &str, about: &str, chosen: bool) -> egui::Response {
    let palette = &look::PALETTE;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, name));
    let painter = ui.painter();
    if !chosen && (response.hovered() || response.has_focus()) {
        painter.rect_filled(rect, 12.0, palette.raised);
    }
    let left = rect.left_center() + egui::vec2(if chosen { 0.0 } else { 12.0 }, 0.0);
    painter.text(left, egui::Align2::LEFT_CENTER, name, look::strong(16.0), palette.text);
    let about = painter.layout_no_wrap(about.into(), egui::FontId::proportional(13.5), palette.muted);
    painter.galley(left + egui::vec2(140.0, -about.size().y / 2.0), about, palette.muted);
    if chosen { response } else { response.on_hover_cursor(egui::CursorIcon::PointingHand) }
}

fn line(text: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(text).margin(egui::Margin::symmetric(12, 8))
}
