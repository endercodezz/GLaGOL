//! The sphere, the talk below it and everything that opens and hides the window.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui::{
    self, Align, Frame, Key, Layout, Margin, Rect, RichText, ScrollArea, Sense, TextEdit, Ui, ViewportCommand,
    WindowLevel, pos2, vec2,
};
use global_hotkey::GlobalHotKeyEvent;

use super::gaze::Gaze;
use super::hotkeys::{Action, Keyboard};
use super::look::{self, Icon, Mood, PALETTE, icon_button, main_button, pill, round_button};
use super::pages::{Page, Pages};
use super::shown::Shown;
use crate::engine::{Command, Engine, Phase, View};
use crate::history::{Author, History};

/// After a voice answer the window leaves by itself.
const LEAVE_AFTER: Duration = Duration::from_secs(12);

pub enum Signal {
    Key(GlobalHotKeyEvent),
    /// The program was started once more.
    Summon,
    #[cfg(any(windows, target_os = "macos"))]
    Tray(super::tray::Choice),
}

pub struct Window {
    engine: Engine,
    signals: mpsc::Receiver<Signal>,
    keyboard: Keyboard,
    pages: Pages,
    #[cfg(any(windows, target_os = "macos"))]
    _tray: Option<tray_icon::TrayIcon>,
    page: Option<Page>,
    /// The menu button returns there.
    last_page: Page,
    wanted_page: Option<Page>,
    request: String,
    shown: Shown,
    visible: bool,
    /// The system shows every new window once, so it must be hidden after that.
    starts_hidden: bool,
    placed: bool,
    /// Called by voice: no field for typing, only the sphere and the words.
    compact: bool,
    appeared: Instant,
    parts: Vec<(Rect, f32)>,
    wants_focus: bool,
    /// The user called by voice from another program, so the window can leave.
    can_leave: bool,
    last_busy: Instant,
    gaze: Gaze,
}

impl Window {
    pub fn new(
        context: &eframe::CreationContext,
        folder: &Path,
        hidden: bool,
        summons: impl FnOnce(Box<dyn Fn() + Send>),
    ) -> Result<Self> {
        let ctx = &context.egui_ctx;
        look::apply(ctx);
        let wake = ctx.clone();
        let engine = Engine::start(folder, move || wake.request_repaint())?;
        let (sender, signals) = mpsc::channel();
        let send = {
            let ctx = ctx.clone();
            move |signal| {
                let _ = sender.send(signal);
                ctx.request_repaint();
            }
        };
        let (key, summon) = (send.clone(), send.clone());
        summons(Box::new(move || summon(Signal::Summon)));
        let mut keyboard = Keyboard::new(move |event| key(Signal::Key(event)));
        let settings = engine.view().settings.clone();
        let mut pages = Pages::default();
        pages.key_problems = keyboard.set(&settings.hotkeys);
        // The first start: there is nobody to talk to yet.
        let page = if settings.providers.is_empty() && History::new(folder).list().is_empty() {
            Some(Page::Models)
        } else {
            // A key taken by another program would silently do nothing.
            (!pages.key_problems.is_empty()).then_some(Page::Keys)
        };
        for provider in &settings.providers {
            if provider.id == settings.active && provider.model.is_empty() {
                engine.send(Command::Connect(provider.id.clone()));
            }
        }
        Ok(Self {
            engine,
            signals,
            keyboard,
            pages,
            #[cfg(any(windows, target_os = "macos"))]
            _tray: super::tray::show(&settings.name, move |choice| send(Signal::Tray(choice))).ok(),
            page,
            last_page: Page::Chats,
            wanted_page: None,
            request: String::new(),
            shown: Shown::new(context),
            visible: !hidden,
            starts_hidden: hidden,
            placed: false,
            compact: false,
            appeared: Instant::now(),
            parts: Vec::new(),
            wants_focus: true,
            can_leave: false,
            last_busy: Instant::now(),
            gaze: Gaze::new(ctx),
        })
    }

    fn show(&mut self, ctx: &egui::Context, focus: bool) {
        if !self.visible {
            self.visible = true;
            self.last_busy = Instant::now();
            self.can_leave = !focus;
            self.compact = !focus;
            self.appeared = Instant::now();
            self.shown.show(ctx, focus);
        }
        if focus {
            self.can_leave = false;
            self.compact = false;
            self.wants_focus = true;
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.visible = false;
        self.shown.hide(ctx);
    }

    fn open(&mut self, ctx: &egui::Context, page: Option<Page>) {
        if self.page != page {
            self.last_page = page.unwrap_or(self.last_page);
            self.page = page;
            self.pages.leave();
            // Settings are read together with other windows, for example to copy a key.
            let level = if page.is_some() { WindowLevel::Normal } else { WindowLevel::AlwaysOnTop };
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
        }
        self.wants_focus = page.is_none();
    }

    fn react(&mut self, ctx: &egui::Context, signal: Signal) {
        match signal {
            Signal::Key(event) => match self.keyboard.action(event) {
                Some((Action::Talk, down)) => {
                    if down {
                        self.show(ctx, false);
                    }
                    self.engine.send(Command::Talk(down));
                }
                Some((Action::Show, true)) if self.visible => self.hide(ctx),
                Some((Action::Show, true)) => self.show(ctx, true),
                Some((Action::Stop, true)) => self.engine.send(Command::Stop),
                _ => {}
            },
            Signal::Summon => self.show(ctx, true),
            #[cfg(any(windows, target_os = "macos"))]
            Signal::Tray(choice) => {
                use super::tray::Choice;
                match choice {
                    Choice::Show => {}
                    Choice::NewChat => {
                        self.engine.send(Command::NewChat);
                        self.open(ctx, None);
                    }
                    Choice::Settings => self.open(ctx, Some(Page::Models)),
                    Choice::Quit => {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        return;
                    }
                }
                self.show(ctx, true);
            }
        }
    }

    /// At the top of the screen, in the middle. Later the user can move it.
    fn place(&mut self, ctx: &egui::Context) {
        if self.placed {
            return;
        }
        if let Some(screen) = ctx.input(|input| input.viewport().monitor_size) {
            self.placed = true;
            let place = egui::pos2((screen.x - look::WINDOW.x) / 2.0, 8.0);
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(place));
        }
    }

    /// The assistant itself: a click talks to it, dragging moves the window.
    fn sphere(&mut self, ui: &mut Ui) {
        let (phase, question) = {
            let view = self.engine.view();
            (view.phase, view.question.is_some())
        };
        let mood = match phase {
            Phase::Listening => Mood::Listening,
            Phase::Speaking => Mood::Speaking,
            _ if question => Mood::Calm,
            Phase::Idle => Mood::Calm,
            Phase::Recognizing | Phase::Thinking => Mood::Thinking,
        };
        // The first line of pixels belongs to the frame of the window.
        ui.add_space(3.0);
        let page = ui.available_rect_before_wrap();
        let place = Rect::from_center_size(
            pos2(page.center().x, page.top() + look::SPHERE / 2.0),
            vec2(1.0, 1.0) * look::SPHERE,
        );
        ui.advance_cursor_after_rect(place);
        let touch = ui.interact(place.shrink(14.0), egui::Id::unique("sphere"), Sense::click_and_drag());
        touch.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Говорить"));
        if touch.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        } else if touch.clicked() {
            self.engine.send(Command::ToggleTalk);
        }
        touch.on_hover_cursor(egui::CursorIcon::PointingHand);
        // It jumps out a little larger than it is and settles.
        let age = (self.appeared.elapsed().as_secs_f32() / 0.38).min(1.0) - 1.0;
        let size = 1.0 + age * age * (2.7 * age + 1.7);
        let time = ui.input(|input| input.time);
        let eyes = self.gaze.shift(ui, place.center(), mood, time);
        look::sphere(ui.painter(), place.center(), mood, self.engine.loudness(), eyes, size, time);
        self.parts.push((place, look::SPHERE / 2.0));
    }

    fn state(&self) -> (Phase, bool, &'static str) {
        let view = self.engine.view();
        let question = view.question.is_some();
        let text = match view.phase {
            _ if question => "Можно?",
            Phase::Idle => "Что сделать?",
            Phase::Listening => "Слушаю",
            Phase::Recognizing => "Разбираю слова",
            Phase::Thinking if view.step.is_some() => "Работаю",
            Phase::Thinking => "Думаю",
            Phase::Speaking => "Отвечаю",
        };
        (view.phase, question, text)
    }

    /// Below the sphere when it was called by voice: what it does now and how to stop it.
    fn controls(&mut self, ui: &mut Ui) {
        let (phase, question, text) = self.state();
        let is_free = phase == Phase::Idle;
        let words = ui.painter().layout_no_wrap(text.into(), look::strong(14.0), PALETTE.text);
        let size = vec2(words.size().x + 32.0, 36.0);
        let buttons = if is_free { 2.0 } else { 1.0 };
        let has_words = !is_free || question;
        let width = buttons * 36.0 + (buttons - 1.0) * 8.0 + if has_words { size.x + 8.0 } else { 0.0 };
        let left = ui.max_rect().center().x - width / 2.0;
        let row = Rect::from_min_size(pos2(left, ui.cursor().top() - 4.0), vec2(width, 36.0));
        let mut parts = Vec::new();
        ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if has_words {
                let (place, _) = ui.allocate_exact_size(size, Sense::hover());
                look::plate(ui, place, 18.0);
                ui.painter().galley(place.center() - words.size() / 2.0, words, PALETTE.text);
                parts.push(place);
            }
            let mut button = |ui: &mut Ui, icon, name: &str| {
                let place = Rect::from_min_size(ui.cursor().min, vec2(36.0, 36.0));
                look::plate(ui, place, 18.0);
                parts.push(place);
                icon_button(ui, icon, name, PALETTE.text).clicked()
            };
            if is_free {
                if button(ui, Icon::Microphone, "Сказать ещё") {
                    self.engine.send(Command::ToggleTalk);
                }
                if button(ui, Icon::Keyboard, "Написать") {
                    self.compact = false;
                    self.can_leave = false;
                    self.wants_focus = true;
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
            } else if button(ui, Icon::Stop, "Остановить") {
                self.engine.send(Command::Stop);
            }
        });
        self.parts.extend(parts.into_iter().map(|place| (place, 18.0)));
    }

    /// The words of the last request and answer, no wider than they are.
    fn caption(&mut self, ui: &mut Ui) {
        let (width, has_words) = {
            let view = self.engine.view();
            let listening = view.phase == Phase::Listening;
            // The old answer would be confused with what is being said now.
            let old = if listening { &[] } else { &view.chat.lines[last_request(&view)..] };
            let lines = old.iter().map(|line| line.text.as_str());
            let live = if listening { view.heard.as_str() } else { view.draft.as_str() };
            let steps = view.steps.iter().map(|step| step.text.as_str()).chain(view.step.as_deref());
            let steps = steps.filter(|_| !listening);
            let extra = [view.notice.as_deref(), view.error.as_deref(), view.question.as_deref()];
            let widest = lines
                .chain([live])
                .chain(steps)
                .chain(extra.into_iter().flatten())
                .map(|text| ui.painter().layout(text.trim().into(), look::strong(16.0), PALETTE.text, 430.0).size().x)
                .fold(0.0, f32::max);
            (widest, widest > 0.0)
        };
        if has_words {
            let needs_buttons = {
                let view = self.engine.view();
                view.question.is_some() || view.error.is_some()
            };
            let width = (width + 60.0).max(if needs_buttons { 360.0 } else { 120.0 });
            self.card(ui, width, |window, ui| window.conversation(ui, true));
        }
    }

    fn card(&mut self, ui: &mut Ui, width: f32, add: impl FnOnce(&mut Self, &mut Ui)) -> Rect {
        let place = look::glass(ui, width, 24.0, Margin::symmetric(22, 16), |ui| add(self, ui));
        self.parts.push((place, 24.0));
        place
    }

    /// The field for typing.
    fn capsule(&mut self, ui: &mut Ui) {
        let (phase, question, state) = self.state();
        let place = look::glass(ui, look::WIDTH, 30.0, Margin { left: 26, right: 12, top: 0, bottom: 0 }, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                let width = ui.available_width() - 3.0 * 36.0 - 3.0 * 4.0 - 6.0;
                ui.vertical(|ui| {
                    ui.set_width(width);
                    // Otherwise the field is as tall as a button and the words are not in the middle.
                    ui.spacing_mut().interact_size.y = 0.0;
                    ui.add_space(18.0);
                    let heard = self.engine.view().heard.clone();
                    if phase == Phase::Listening && !heard.is_empty() {
                        // The words appear while they are being said.
                        ui.label(RichText::new(heard).size(18.0));
                    } else {
                        self.field(ui, state);
                    }
                    ui.add_space(17.0);
                });
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| self.buttons(ui, phase, question));
                });
            });
        });
        self.parts.push((place, 30.0));
    }

    fn buttons(&mut self, ui: &mut Ui, phase: Phase, question: bool) {
        ui.spacing_mut().item_spacing.x = 4.0;
        if icon_button(ui, Icon::Menu, "Разговоры и настройки", PALETTE.muted).clicked() {
            self.open(ui.ctx(), Some(self.last_page));
        }
        if icon_button(ui, Icon::Close, "Спрятать (Esc)", PALETTE.muted).clicked() {
            self.hide(ui.ctx());
        }
        // The main thing to do now is always in the same place, at the end.
        let (icon, name) = if !self.request.trim().is_empty() {
            (Icon::Send, "Отправить (Enter)")
        } else if phase == Phase::Idle || question {
            (Icon::Microphone, "Сказать голосом")
        } else if phase == Phase::Listening {
            (Icon::Microphone, "Закончить фразу")
        } else {
            (Icon::Stop, "Остановить (Esc)")
        };
        if round_button(ui, icon, name, PALETTE.glass, PALETTE.text).clicked() {
            match icon {
                Icon::Send => self.submit(ui.ctx()),
                Icon::Stop => self.engine.send(Command::Stop),
                _ => self.engine.send(Command::ToggleTalk),
            }
            self.wants_focus = true;
        }
    }

    /// Enter sends, Shift+Enter starts a new line.
    fn field(&mut self, ui: &mut Ui, hint: &str) {
        let id = egui::Id::unique("request");
        let is_typing = ui.memory(|memory| memory.has_focus(id));
        if is_typing && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter)) {
            self.submit(ui.ctx());
        }
        let font = egui::FontId::proportional(18.0);
        let field = TextEdit::multiline(&mut self.request)
            .id(id)
            .desired_rows(1)
            .hint_text(RichText::new(hint).font(font.clone()).color(PALETTE.muted))
            .frame(Frame::NONE)
            .margin(Margin::ZERO)
            .font(font)
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Просьба"));
        if std::mem::take(&mut self.wants_focus) {
            field.request_focus();
        }
    }

    fn submit(&mut self, ctx: &egui::Context) {
        let request = std::mem::take(&mut self.request);
        if !request.trim().is_empty() {
            self.engine.send(Command::Ask(request.trim().into()));
            self.open(ctx, None);
        }
        self.wants_focus = true;
    }

    /// The card under the capsule: the talk, or the first examples.
    fn talk(&mut self, ui: &mut Ui) {
        let (has_talk, is_new) = {
            let view = self.engine.view();
            let has_talk =
                !view.chat.lines.is_empty() || view.error.is_some() || view.notice.is_some() || view.question.is_some();
            (has_talk, view.chats.is_empty() && view.phase == Phase::Idle)
        };
        if has_talk {
            self.card(ui, look::WIDTH, |window, ui| window.conversation(ui, false));
        } else if is_new && self.request.is_empty() {
            self.card(ui, look::WIDTH, Self::examples);
        }
    }

    fn conversation(&mut self, ui: &mut Ui, only_last: bool) {
        let mut commands = Vec::new();
        {
            let view = self.engine.view();
            // While someone works, the newest words stay in sight.
            ScrollArea::vertical().stick_to_bottom(true).max_height(400.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                lines(ui, &view, only_last);
            });
            if let Some(question) = &view.question {
                ui.label(RichText::new(question).font(look::strong(16.0)));
                ui.horizontal(|ui| {
                    if main_button(ui, "Да, можно").clicked() {
                        commands.push(Command::Answer(true));
                    }
                    if pill(ui, "Не надо", false).clicked() {
                        commands.push(Command::Answer(false));
                    }
                });
            }
            if let Some(notice) = &view.notice {
                ui.label(RichText::new(notice).font(look::strong(16.0)));
            }
            if let Some(error) = &view.error {
                ui.label(RichText::new(error).color(PALETTE.alert));
                ui.horizontal(|ui| {
                    let ready = view.settings.current().is_some_and(|provider| !provider.model.is_empty());
                    if ready && view.can_retry && main_button(ui, "Повторить").clicked() {
                        commands.push(Command::Retry);
                    }
                    let name =
                        if ready { "Настроить модель" } else { "Подключить модель" };
                    if pill(ui, name, !ready).clicked() {
                        self.wanted_page = Some(Page::Models);
                    }
                });
            }
        }
        for command in commands {
            self.engine.send(command);
            self.wants_focus = true;
        }
    }

    /// The first time nobody knows what to ask.
    fn examples(&mut self, ui: &mut Ui) {
        let talk = self.engine.view().settings.hotkeys.talk.clone();
        ui.horizontal_wrapped(|ui| {
            for example in EXAMPLES {
                if pill(ui, example, false).clicked() {
                    self.engine.send(Command::Ask(example.into()));
                }
            }
        });
        if !talk.is_empty() {
            let text = format!("Или держи {talk} в любой программе и говори.");
            ui.label(RichText::new(text).color(PALETTE.muted).small());
        }
    }

    fn settings(&mut self, ui: &mut Ui, page: &mut Page) {
        let ctx = ui.ctx().clone();
        let before = self.engine.view().settings.hotkeys.clone();
        let was_catching = self.pages.is_catching();
        let place = self.card(ui, look::WIDTH, |window, ui| window.pages.show(ui, page, &window.engine));
        if Some(*page) != self.page {
            self.open(&ctx, Some(*page));
        }
        // The way back is in the corner of the card, where windows are closed.
        let corner = Rect::from_min_size(pos2(place.right() - 52.0, place.top() + 15.0), vec2(36.0, 36.0));
        let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(corner));
        if icon_button(&mut corner, Icon::Close, "Вернуться к разговору", PALETTE.muted).clicked()
            || self.pages.talk_wanted()
        {
            self.open(&ctx, None);
        }
        // While the user chooses new keys, the old ones must not work.
        let catching = self.pages.is_catching();
        let after = self.engine.view().settings.hotkeys.clone();
        if catching && !was_catching {
            self.keyboard.clear();
        } else if was_catching != catching || before != after {
            self.pages.key_problems = self.keyboard.set(&after);
        }
    }
}

/// These work before any model is connected.
const EXAMPLES: [&str; 4] =
    ["Открой калькулятор", "Сделай потише", "Напомни через 10 минут про чай", "Сколько будет 15% от 2400"];

fn last_request(view: &View) -> usize {
    view.chat.lines.iter().rposition(|line| line.author == Author::User).unwrap_or(0)
}

fn lines(ui: &mut Ui, view: &View, only_last: bool) {
    let last = last_request(view);
    let from = if only_last { last } else { 0 };
    if only_last && view.phase == Phase::Listening {
        ui.label(RichText::new(view.heard.trim()).font(look::strong(16.0)));
        return;
    }
    for (index, line) in view.chat.lines.iter().enumerate().skip(from) {
        match line.author {
            Author::User => {
                if index > from {
                    ui.add_space(10.0);
                }
                ui.add(egui::Label::new(RichText::new(&line.text).color(PALETTE.muted)).wrap());
            }
            Author::Assistant => answer(ui, &line.text),
        }
        if index == last {
            for step in &view.steps {
                ui.horizontal(|ui| {
                    look::step_mark(ui, step.worked);
                    ui.label(RichText::new(&step.text).color(PALETTE.muted).size(14.0));
                });
            }
        }
    }
    if !view.draft.trim().is_empty() {
        answer(ui, view.draft.trim());
    }
    if let Some(step) = &view.step {
        ui.label(RichText::new(format!("{step}…")).color(PALETTE.muted).size(14.0));
    }
    if view.by_reflex && !only_last && view.phase != Phase::Thinking {
        ui.label(RichText::new("Сразу, без модели").color(PALETTE.muted).small());
    }
}

fn answer(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    let words = ui.add(egui::Label::new(RichText::new(text).size(16.0).line_height(Some(23.0))).wrap());
    // The button comes with the mouse, above the end of the first line.
    let row = Rect::from_min_size(words.rect.min, vec2(width, words.rect.height()));
    if ui.rect_contains_pointer(row) {
        let place = Rect::from_min_size(pos2(row.right() - 36.0, row.top() - 7.0), vec2(36.0, 36.0));
        let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(place));
        if round_button(&mut corner, Icon::Copy, "Скопировать ответ", PALETTE.text, PALETTE.raised).clicked()
        {
            ui.ctx().copy_text(text.into());
        }
    }
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(signal) = self.signals.try_recv() {
            self.react(ctx, signal);
        }
        if self.starts_hidden && ctx.cumulative_frame_nr() > 1 {
            self.starts_hidden = false;
            self.shown.hide(ctx);
        } else if self.starts_hidden {
            ctx.request_repaint();
        }
        self.gaze.set_visible(self.visible && !ctx.input(|i| i.viewport().minimized.unwrap_or(false)));
        if self.visible {
            self.place(ctx);
        }
        let (summoned, called) = {
            let mut view = self.engine.view();
            (std::mem::take(&mut view.summon), std::mem::take(&mut view.called))
        };
        let (busy, asks, setup) = {
            let mut view = self.engine.view();
            let busy = view.phase != Phase::Idle || view.question.is_some();
            (busy, view.question.is_some(), std::mem::take(&mut view.needs_voice_setup))
        };
        if setup {
            self.open(ctx, Some(Page::Voice));
        }
        if (asks || summoned || called) && !self.visible {
            self.show(ctx, false);
        }
        if busy {
            self.last_busy = Instant::now();
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            self.engine.send(Command::Stop);
        }
        if self.visible && self.can_leave && !busy {
            let (focused, over) = ctx.input(|input| (input.focused, input.pointer.has_pointer()));
            if focused || over || self.page.is_some() || self.engine.view().error.is_some() {
                self.last_busy = Instant::now();
            } else if self.last_busy.elapsed() > LEAVE_AFTER {
                self.hide(ctx);
            }
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let phase = self.engine.view().phase;
        // Alive while someone looks at it, still when the user works elsewhere.
        let watched = ctx.input(|input| input.focused || input.pointer.has_pointer());
        if self.visible && (phase != Phase::Idle || watched || self.appeared.elapsed() < Duration::from_secs(1)) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if ctx.input(|input| input.key_pressed(Key::Escape)) && !self.pages.is_catching() {
            if phase != Phase::Idle {
                self.engine.send(Command::Stop);
            } else if self.page.is_some() {
                self.open(&ctx, None);
            } else {
                self.hide(&ctx);
            }
        }
        self.parts.clear();
        ui.spacing_mut().item_spacing.y = 8.0;
        self.sphere(ui);
        if let Some(mut page) = self.page {
            self.settings(ui, &mut page);
        } else if self.compact {
            self.controls(ui);
            self.caption(ui);
        } else {
            self.capsule(ui);
            self.talk(ui);
        }
        if let Some(page) = self.wanted_page.take() {
            self.open(&ctx, Some(page));
        }
        // Hints and menus are drawn above everything and need a place too.
        ctx.memory(|memory| {
            for layer in memory.areas().visible_layer_ids() {
                if layer.order > egui::Order::Middle
                    && let Some(place) = memory.area_rect(layer.id)
                {
                    self.parts.push((place, 0.0));
                }
            }
        });
        self.shown.shape(&ctx, self.parts.clone());
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}
