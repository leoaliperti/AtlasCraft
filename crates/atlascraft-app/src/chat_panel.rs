//! The Chat tab: a conversation with an agent CLI the user installed and signed in to, Claude
//! Code, Codex or opencode, which edits the open map through `atlascraft-cli mcp`.
//!
//! The CLI is only reachable through [`atlascraft_chat`]: its output is read on a thread of the
//! session, and the interface thread takes the events that have arrived.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use atlascraft_chat::{
    ChatSession, Decision, Event, McpServer, ModelChoice, Options, Provider, TurnOutcome, Waker,
};
use craft::behavior::IconId;
use craft::theme::ColorToken;
use craft::theme::variant::{Emphasis, Tone, Variant};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, Sizing};
use craft::ui::display::{Badge, Elide, Icon, Spinner, Text};
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText, Ui};
use serde_json::Value;

use crate::i18n::Translator;
use crate::kit::{self, Glyph};
use crate::terminal::{self, Failure};

/// How the map tools are named by the CLI.
const MAP_TOOL_PREFIX: &str = "mcp__atlascraft__";
/// Longest summary of a tool call, in characters.
const SUMMARY: usize = 120;

const SIGN_IN_HINT: &str = "Sign in inside the terminal, then press Check again.";

/// Whether the agent can reach the open map.
pub enum Access {
    Ready,
    /// The user has not allowed agents.
    Off,
    /// Allowed, but agents cannot connect.
    Unavailable(String),
}

/// What the panel asks of the window.
#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    AllowAgents,
}

/// The state of the installed CLI.
enum Cli {
    Checking,
    Missing,
    Found {
        program: PathBuf,
        signed_in: Result<bool, String>,
        models: Result<Vec<ModelChoice>, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolState {
    Running,
    Done,
    Failed,
    /// The turn ended before the result came.
    Unfinished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Waiting,
    Allowed,
    Denied,
    Cancelled,
}

/// One entry of the conversation.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    User(String),
    Agent(String),
    Tool {
        id: String,
        name: String,
        summary: String,
        state: ToolState,
    },
    Permission {
        id: String,
        tool: String,
        input: String,
        answer: Answer,
    },
    Note(String),
    Error(String),
}

pub struct ChatPanel {
    /// The app's own folder the CLI works in; `None` turns the chat off.
    folder: Option<PathBuf>,
    provider: Provider,
    waker: Waker,
    cli: Cli,
    probe: Option<Receiver<Cli>>,
    /// Why the login terminal ended, if it failed.
    terminal: Option<Receiver<String>>,
    session: Option<Box<dyn ChatSession>>,
    /// A turn is under way.
    running: bool,
    /// The chosen model; `None` keeps the CLI's default.
    model: Option<String>,
    /// The model the CLI last reported.
    model_in_use: Option<String>,
    /// The session has been told that the map tools are missing.
    tools_missing: bool,
    draft: String,
    items: Vec<Item>,
}

fn tool_name(name: &str) -> String {
    name.strip_prefix(MAP_TOOL_PREFIX)
        .unwrap_or(name)
        .to_owned()
}

fn summary(input: &Value) -> String {
    let text = input.to_string();
    match text.char_indices().nth(SUMMARY) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// `atlascraft-cli`, installed beside the app, else on `PATH`.
fn map_cli() -> Option<PathBuf> {
    let file = format!("atlascraft-cli{}", env::consts::EXE_SUFFIX);
    let beside = env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.to_owned()));
    let path = env::var_os("PATH").unwrap_or_default();
    beside
        .into_iter()
        .chain(env::split_paths(&path).filter(|dir| dir.is_absolute()))
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
}

/// Ends a session away from the interface thread: the CLI gets some time to close.
fn discard(session: Box<dyn ChatSession>) {
    thread::spawn(move || drop(session));
}

impl ChatPanel {
    pub fn new(context: &egui::Context, folder: Option<PathBuf>) -> Self {
        let context = context.clone();
        let mut panel = Self {
            folder,
            provider: Provider::Claude,
            waker: Arc::new(move || context.request_repaint()),
            cli: Cli::Checking,
            probe: None,
            terminal: None,
            session: None,
            running: false,
            model: None,
            model_in_use: None,
            tools_missing: false,
            draft: String::new(),
            items: Vec::new(),
        };
        panel.check();
        panel
    }

    /// Asks again, on another thread, whether the CLI is installed and signed in.
    fn check(&mut self) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let (sender, receiver) = channel();
        let waker = Arc::clone(&self.waker);
        let provider = self.provider;
        thread::spawn(move || {
            let cli = match provider.find() {
                Some(program) => {
                    let signed_in = std::fs::create_dir_all(&folder)
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            provider
                                .logged_in(&program, &folder)
                                .map_err(|error| error.to_string())
                        });
                    let models = match signed_in {
                        Ok(true) => provider
                            .models(&program, &folder)
                            .map_err(|error| error.to_string()),
                        _ => Ok(Vec::new()),
                    };
                    Cli::Found {
                        program,
                        signed_in,
                        models,
                    }
                }
                None => Cli::Missing,
            };
            // Nobody listens any more if another check was started.
            let _ = sender.send(cli);
            waker();
        });
        self.cli = Cli::Checking;
        self.probe = Some(receiver);
    }

    /// Takes what arrived since the last frame. A session without access to the open map is
    /// ended: its tools would go on working on a map the user does not see.
    pub fn poll(&mut self, access: &Access, translator: &Translator) {
        if let Some(cli) = self.probe.as_ref().and_then(|probe| probe.try_recv().ok()) {
            if matches!(&cli, Cli::Found { signed_in, .. } if *signed_in == Ok(true)) {
                // The hint about signing in has served.
                let hint = Item::Note(translator.t(SIGN_IN_HINT).to_owned());
                self.items.retain(|item| *item != hint);
            }
            self.cli = cli;
            self.probe = None;
        }
        if let Some(error) = self.terminal.as_ref().and_then(|end| end.try_recv().ok()) {
            let what = translator.t("The terminal ended with an error");
            self.items.push(Item::Error(format!("{what}: {error}")));
            self.terminal = None;
        }
        if !matches!(access, Access::Ready) && self.session.is_some() {
            self.end();
            let note = translator.t("Agents were turned off, so the chat session was ended.");
            self.items.push(Item::Note(note.to_owned()));
        }
        while let Some(event) = self
            .session
            .as_mut()
            .and_then(|session| session.next_event(Duration::ZERO))
        {
            self.apply(event, translator);
        }
    }

    /// `text` with the product name of the provider.
    fn named(&self, text: &str) -> String {
        text.replace("{name}", self.provider.name())
    }

    /// Changes the provider. The conversation belongs to the old one, so it ends.
    fn choose(&mut self, provider: Provider) {
        self.end();
        self.items.clear();
        self.provider = provider;
        self.model = None;
        self.terminal = None;
        self.check();
    }

    fn end(&mut self) {
        if let Some(session) = self.session.take() {
            discard(session);
        }
        self.finish_turn();
        self.model_in_use = None;
        self.tools_missing = false;
    }

    /// Nothing of the turn is waiting any more.
    fn finish_turn(&mut self) {
        self.running = false;
        for item in &mut self.items {
            match item {
                Item::Tool { state, .. } if *state == ToolState::Running => {
                    *state = ToolState::Unfinished;
                }
                Item::Permission { answer, .. } if *answer == Answer::Waiting => {
                    *answer = Answer::Cancelled;
                }
                _ => {}
            }
        }
    }

    fn apply(&mut self, event: Event, translator: &Translator) {
        match event {
            Event::Started {
                model,
                failed_servers,
                ..
            } => {
                self.model_in_use = Some(model);
                if !failed_servers.is_empty() && !self.tools_missing {
                    self.tools_missing = true;
                    let error = translator.t(
                        "The agent could not connect to the map tools, so it cannot edit the map.",
                    );
                    self.items.push(Item::Error(error.to_owned()));
                }
            }
            Event::TextDelta(delta) => match self.items.last_mut() {
                Some(Item::Agent(text)) => text.push_str(&delta),
                _ => self.items.push(Item::Agent(delta)),
            },
            Event::ToolUse { id, name, input } => self.items.push(Item::Tool {
                id,
                name: tool_name(&name),
                summary: summary(&input),
                state: ToolState::Running,
            }),
            Event::ToolResult { id: done, failed } => {
                for item in &mut self.items {
                    if let Item::Tool { id, state, .. } = item
                        && *id == done
                    {
                        *state = if failed {
                            ToolState::Failed
                        } else {
                            ToolState::Done
                        };
                    }
                }
            }
            Event::PermissionRequest { id, tool, input } => self.items.push(Item::Permission {
                id,
                tool: tool_name(&tool),
                // What is allowed is shown whole.
                input: format!("{input:#}"),
                answer: Answer::Waiting,
            }),
            Event::PermissionCancelled { id: gone } => {
                for item in &mut self.items {
                    if let Item::Permission { id, answer, .. } = item
                        && *id == gone
                        && *answer == Answer::Waiting
                    {
                        *answer = Answer::Cancelled;
                    }
                }
            }
            Event::ModelChanged(model) => {
                let what = translator.t("Model");
                self.items.push(Item::Note(format!("{what}: {model}")));
                self.model_in_use = Some(model);
            }
            Event::TurnEnd(outcome) => {
                self.finish_turn();
                match outcome {
                    TurnOutcome::Completed => {}
                    TurnOutcome::Interrupted => {
                        let note = translator.t("Stopped.").to_owned();
                        self.items.push(Item::Note(note));
                    }
                    TurnOutcome::Failed(reason) => {
                        let what = translator.t("The answer failed");
                        self.items.push(Item::Error(format!("{what}: {reason}")));
                    }
                }
            }
            Event::NotLoggedIn => {
                if let Cli::Found { signed_in, .. } = &mut self.cli {
                    *signed_in = Ok(false);
                }
                let error = self.named(translator.t("{name} is not signed in."));
                self.items.push(Item::Error(error));
                self.end();
            }
            Event::Error(error) => self.items.push(Item::Error(error)),
            Event::Exited { error } => {
                self.end();
                self.items.push(match error {
                    Some(error) => {
                        let what = translator.t("The chat session ended with an error");
                        Item::Error(format!("{what}: {error}"))
                    }
                    None => Item::Note(translator.t("The chat session ended.").to_owned()),
                });
            }
        }
    }

    fn start(&self, translator: &Translator) -> Result<Box<dyn ChatSession>, String> {
        let what = translator.t("Could not start the chat");
        let failed = |error: &dyn std::fmt::Display| format!("{what}: {error}");
        let (Some(folder), Cli::Found { program, .. }) = (&self.folder, &self.cli) else {
            return Err(what.to_owned());
        };
        let map_cli = map_cli().ok_or_else(|| {
            failed(&translator.t("atlascraft-cli was not found next to the app or on PATH."))
        })?;
        std::fs::create_dir_all(folder).map_err(|error| failed(&error))?;
        let roots = std::slice::from_ref(folder);
        let mcp = McpServer::atlascraft(map_cli, roots, roots).map_err(|error| failed(&error))?;
        self.provider
            .start(Options {
                program: program.clone(),
                folder: folder.clone(),
                model: self.model.clone(),
                mcp: Some(mcp),
                waker: Some(Arc::clone(&self.waker)),
            })
            .map_err(|error| failed(&error))
    }

    /// Sends the draft, starting the session first if there is none. The draft stays if it
    /// could not be sent.
    fn send(&mut self, translator: &Translator) {
        let text = self.draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if self.session.is_none() {
            match self.start(translator) {
                Ok(session) => self.session = Some(session),
                Err(error) => {
                    self.items.push(Item::Error(error));
                    return;
                }
            }
        }
        let Some(session) = &mut self.session else {
            return;
        };
        match session.send(&text) {
            Ok(()) => {
                self.items.push(Item::User(text));
                self.draft.clear();
                self.running = true;
            }
            Err(error) => {
                let what = translator.t("Could not send");
                self.items.push(Item::Error(format!("{what}: {error}")));
                self.end();
            }
        }
    }

    fn stop(&mut self, translator: &Translator) {
        if let Some(session) = &mut self.session
            && let Err(error) = session.interrupt()
        {
            let what = translator.t("Could not stop");
            self.items.push(Item::Error(format!("{what}: {error}")));
            self.end();
        }
    }

    fn answer(&mut self, request: &str, allow: bool, translator: &Translator) {
        let Some(session) = &mut self.session else {
            return;
        };
        let decision = if allow {
            Decision::Allow
        } else {
            Decision::Deny(String::new())
        };
        match session.answer(request, decision) {
            Ok(()) => {
                for item in &mut self.items {
                    if let Item::Permission { id, answer, .. } = item
                        && id == request
                    {
                        *answer = if allow {
                            Answer::Allowed
                        } else {
                            Answer::Denied
                        };
                    }
                }
            }
            Err(error) => {
                let what = translator.t("Could not answer");
                self.items.push(Item::Error(format!("{what}: {error}")));
            }
        }
    }

    fn change_model(&mut self, translator: &Translator) {
        let Some(session) = &mut self.session else {
            return;
        };
        match &self.model {
            Some(model) => {
                if let Err(error) = session.set_model(model) {
                    let what = translator.t("Could not change the model");
                    self.items.push(Item::Error(format!("{what}: {error}")));
                }
            }
            None => {
                let note = translator.t("The default model applies to the next chat.");
                self.items.push(Item::Note(note.to_owned()));
            }
        }
    }

    fn connect(&mut self, program: &Path, translator: &Translator) {
        let Some(folder) = &self.folder else {
            return;
        };
        let command = self.provider.login_command(program);
        let (sender, receiver) = channel();
        let waker = Arc::clone(&self.waker);
        let opened = std::fs::create_dir_all(folder)
            .map_err(Failure::Start)
            .and_then(|()| {
                terminal::open(&command, folder, move |error| {
                    // The window may be gone.
                    let _ = sender.send(error);
                    waker();
                })
            });
        match opened {
            Ok(()) => {
                self.terminal = Some(receiver);
                let note = translator.t(SIGN_IN_HINT);
                self.items.push(Item::Note(note.to_owned()));
            }
            Err(Failure::NoTerminal) => {
                let error = translator.t("No terminal program was found.").to_owned();
                self.items.push(Item::Error(error));
            }
            Err(Failure::Start(error)) => {
                let what = translator.t("The terminal ended with an error");
                self.items.push(Item::Error(format!("{what}: {error}")));
            }
        }
    }

    /// The state of the CLI, with what can be done about it.
    fn show_cli(&mut self, ui: &mut Ui, translator: &Translator) {
        let mut connect = None;
        let mut check = false;
        let (state, tone) = match &self.cli {
            Cli::Checking => (self.named(translator.t("Checking {name}…")), Tone::Neutral),
            Cli::Missing => {
                check = true;
                (
                    self.named(translator.t("{name} is not installed.")),
                    Tone::Warn,
                )
            }
            Cli::Found {
                program, signed_in, ..
            } => match signed_in {
                Ok(true) => (self.named(translator.t("{name}: signed in")), Tone::Good),
                Ok(false) => {
                    connect = Some(program.clone());
                    check = true;
                    (
                        self.named(translator.t("{name}: not signed in")),
                        Tone::Warn,
                    )
                }
                Err(error) => {
                    connect = Some(program.clone());
                    check = true;
                    let what = translator.t("Could not check the sign-in");
                    (format!("{what}: {error}"), Tone::Bad)
                }
            },
        };
        Badge::new(state)
            .variant(Variant::look(Emphasis::Soft, tone))
            .show(ui);
        let (mut connected, mut checked) = (false, false);
        if connect.is_some() || check {
            ui.horizontal_wrapped(|ui| {
                if connect.is_some() {
                    connected = Button::new(translator.t("Connect").to_owned())
                        .variant(Variant::PRIMARY)
                        .show(ui)
                        .clicked();
                }
                if check {
                    checked = Button::new(translator.t("Check again").to_owned())
                        .show(ui)
                        .clicked();
                }
            });
        }
        if let Some(program) = connect {
            let command = self.provider.login_command(&program);
            let line = std::iter::once(command.program.as_os_str())
                .chain(command.args.iter().map(std::ffi::OsString::as_os_str))
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            kit::hint(ui, translator.t("Or run this command in a terminal:"));
            kit::tinted_card(ui, ColorToken::SurfaceSunken, |ui| {
                ui.add(egui::Label::new(RichText::new(line).monospace()).wrap());
            });
            if connected {
                self.connect(&program, translator);
            }
        }
        if checked {
            self.check();
        }
    }

    fn show_models(&mut self, ui: &mut Ui, translator: &Translator) {
        let mut entries = vec![Entry::new(None, translator.t("Default").to_owned())];
        match &self.cli {
            Cli::Found {
                models: Ok(models), ..
            } => entries.extend(
                models
                    .iter()
                    .map(|model| Entry::new(Some(model.id.clone()), model.name.clone())),
            ),
            Cli::Found {
                models: Err(error), ..
            } => {
                let what = translator.t("Could not list the models");
                kit::notice(ui, Tone::Bad, &format!("{what}: {error}"), None);
            }
            _ => {}
        }
        let before = self.model.clone();
        Select::new(
            translator.t("Model").to_owned(),
            Bind::bound(&mut self.model),
            &entries,
        )
        .sizing(Sizing::FillWidth)
        .show(ui);
        if self.model != before {
            self.change_model(translator);
        }
    }

    /// Draws the tab.
    pub fn show(&mut self, ui: &mut Ui, access: &Access, translator: &Translator) -> Option<Ask> {
        // The shell measures the panel with a run of its own. The panel's width is fixed, and
        // its labels and scroll area would exist twice in that frame.
        if craft::ui::runtime::measure::active(ui.ctx()) {
            return None;
        }
        if self.folder.is_none() {
            kit::empty_state(
                ui,
                "chat",
                translator.t("Chat with an agent"),
                translator.t("The chat is turned off in this run."),
                None,
            );
            return None;
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut provider = self.provider;
        let entries = Provider::ALL.map(|each| Entry::new(each, each.name().to_owned()));
        let mut new_chat = false;
        kit::card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                Select::new(
                    translator.t("Provider").to_owned(),
                    Bind::bound(&mut provider),
                    &entries,
                )
                .sizing(Sizing::FillWidth)
                .show(ui);
                let name = translator.t("New chat").to_owned();
                new_chat = IconButton::new(IconId::new("plus"))
                    .label(name.clone())
                    .tooltip(name)
                    .enabled(!self.items.is_empty() || self.session.is_some())
                    .show(ui)
                    .clicked();
            });
            if provider != self.provider {
                self.choose(provider);
            }
            self.show_cli(ui, translator);
            self.show_models(ui, translator);
            if let Some(model) = &self.model_in_use {
                let what = translator.t("Model in use");
                kit::hint(ui, &format!("{what}: {model}"));
            }
        });
        if new_chat {
            self.end();
            self.items.clear();
        }

        let mut ask = None;
        match access {
            Access::Ready => {}
            Access::Off => {
                let text = translator.t(
                    "The agent edits the open map only while agents are allowed. Allow them to chat.",
                );
                if kit::notice(ui, Tone::Info, text, Some(translator.t("Allow agents"))) {
                    ask = Some(Ask::AllowAgents);
                }
            }
            Access::Unavailable(error) => {
                let what = translator.t("Agents cannot connect to this window");
                kit::notice(ui, Tone::Warn, &format!("{what}: {error}"), None);
            }
        }

        let can_send = matches!(access, Access::Ready)
            && matches!(&self.cli, Cli::Found { signed_in, .. } if *signed_in != Ok(false));
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let (send, stop) = self.composer(ui, translator, can_send);
            if send {
                self.send(translator);
                ui.ctx().request_repaint();
            }
            if stop {
                self.stop(translator);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                if self.items.is_empty() {
                    kit::empty_state(
                        ui,
                        "sparkles",
                        translator.t("Shape the map together"),
                        translator.t(
                            "Describe what you want, such as a hill with a lake or a road to the coast, and the agent builds it with you.",
                        ),
                        None,
                    );
                } else {
                    self.show_items(ui, translator);
                }
            });
        });
        ask
    }

    /// The box where the message is written, with the button that sends it, or stops the answer,
    /// inside it. Enter sends and Shift+Enter starts a new line. Returns whether to send and
    /// whether to stop.
    fn composer(&mut self, ui: &mut Ui, translator: &Translator, can_send: bool) -> (bool, bool) {
        let id = egui::Id::unique("chat draft");
        let focused = ui.memory(|m| m.has_focus(id));
        let ready = can_send && !self.running && !self.draft.trim().is_empty();
        let entered =
            focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let mut send = entered && ready;
        let mut stop = false;
        let edge = if focused {
            ColorToken::AccentSolid
        } else {
            ColorToken::LineDivider
        };
        let frame = egui::Frame::new()
            .fill(kit::token(ui, ColorToken::SurfaceRaised))
            .stroke(egui::Stroke::new(1.0, kit::token(ui, edge)))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin {
                left: 14,
                right: 8,
                top: 12,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // The panel stacks from the bottom up, so the row of buttons comes first.
                ui.horizontal(|ui| {
                    if self.running {
                        Spinner::new().show(ui);
                        kit::hint(ui, &self.named(translator.t("{name} is working…")));
                    } else {
                        kit::hint(
                            ui,
                            translator.t("Enter to send, Shift+Enter for a new line"),
                        );
                    }
                    kit::end_row(ui, |ui| {
                        if self.running {
                            stop = kit::round_button(ui, Glyph::Stop, true, translator.t("Stop"));
                        } else {
                            send |= kit::round_button(ui, Glyph::Send, ready, translator.t("Send"));
                        }
                    });
                });
                ui.add_space(4.0);
                egui::TextEdit::multiline(&mut self.draft)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .hint_text(translator.t("Ask the agent to change the map…"))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .show(ui);
            });
        // A click anywhere in the box writes in it.
        if frame.response.interact(egui::Sense::click()).clicked() {
            ui.memory_mut(|m| m.request_focus(id));
        }
        (send, stop)
    }

    fn show_items(&mut self, ui: &mut Ui, translator: &Translator) {
        let mut answered = None;
        egui::ScrollArea::vertical()
            .id_salt("chat transcript")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (index, item) in self.items.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        if let Some(allow) = show_item(ui, item, self.provider, translator)
                            && let Item::Permission { id, .. } = item
                        {
                            answered = Some((id.clone(), allow));
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        if let Some((id, allow)) = answered {
            self.answer(&id, allow, translator);
            ui.ctx().request_repaint();
        }
    }
}

fn wrapped(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    ui.add(egui::Label::new(text).wrap());
}

/// A message in a rounded bubble: the user's on the accent tint at the end, the agent's on the
/// raised surface at the start, each under the name of who wrote it.
fn bubble(ui: &mut Ui, who: &str, text: &str, mine: bool) {
    let layout = if mine {
        Layout::top_down(Align::Max)
    } else {
        Layout::top_down(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        kit::hint(ui, who);
        let fill = if mine {
            ColorToken::AccentSoft
        } else {
            ColorToken::SurfaceRaised
        };
        let width = ui.available_width() * 0.88;
        egui::Frame::new()
            .fill(kit::token(ui, fill))
            .corner_radius(CornerRadius::same(kit::CARD_RADIUS))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_max_width(width);
                let ink = kit::token(ui, ColorToken::TextNormal);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    wrapped(ui, RichText::new(text).color(ink));
                });
            });
    });
}

/// Draws one entry. Returns the user's answer to a permission request.
fn show_item(
    ui: &mut Ui,
    item: &Item,
    provider: Provider,
    translator: &Translator,
) -> Option<bool> {
    let agent = match provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::OpenCode => "opencode",
    };
    let mut allowed = None;
    match item {
        Item::User(text) => bubble(ui, translator.t("You"), text, true),
        Item::Agent(text) => bubble(ui, agent, text, false),
        Item::Tool {
            name,
            summary,
            state,
            ..
        } => {
            let (state, tone) = match state {
                ToolState::Running => (translator.t("running"), Tone::Info),
                ToolState::Done => (translator.t("done"), Tone::Good),
                ToolState::Failed => (translator.t("failed"), Tone::Bad),
                ToolState::Unfinished => (translator.t("no result"), Tone::Neutral),
            };
            kit::tinted_card(ui, ColorToken::SurfaceSunken, |ui| {
                ui.horizontal(|ui| {
                    Icon::new(IconId::new("wand").into()).show(ui);
                    Text::new(name.clone())
                        .role(TypeRole::BodyStrong)
                        .elide(Elide::End)
                        .show(ui);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Badge::new(state.to_owned())
                            .variant(Variant::look(Emphasis::Soft, tone))
                            .show(ui);
                    });
                });
                if !summary.is_empty() {
                    wrapped(
                        ui,
                        RichText::new(summary)
                            .monospace()
                            .small()
                            .color(kit::token(ui, ColorToken::TextMuted)),
                    );
                }
            });
        }
        Item::Permission {
            tool,
            input,
            answer,
            ..
        } => {
            kit::card(ui, |ui| {
                let asks = translator
                    .t("{name} asks permission to use")
                    .replace("{name}", agent);
                ui.horizontal(|ui| {
                    Icon::new(IconId::new("info").into()).show(ui);
                    Text::new(format!("{asks} {tool}"))
                        .role(TypeRole::BodyStrong)
                        .show(ui);
                });
                kit::tinted_card(ui, ColorToken::SurfaceSunken, |ui| {
                    wrapped(ui, RichText::new(input).monospace().small());
                });
                let (state, tone) = match answer {
                    Answer::Waiting => {
                        ui.horizontal(|ui| {
                            if Button::new(translator.t("Allow").to_owned())
                                .variant(Variant::PRIMARY)
                                .show(ui)
                                .clicked()
                            {
                                allowed = Some(true);
                            }
                            if Button::new(translator.t("Deny").to_owned())
                                .show(ui)
                                .clicked()
                            {
                                allowed = Some(false);
                            }
                        });
                        return;
                    }
                    Answer::Allowed => (translator.t("Allowed"), Tone::Good),
                    Answer::Denied => (translator.t("Denied"), Tone::Bad),
                    Answer::Cancelled => (translator.t("No longer asked"), Tone::Neutral),
                };
                Badge::new(state.to_owned())
                    .variant(Variant::look(Emphasis::Soft, tone))
                    .show(ui);
            });
        }
        Item::Note(text) => {
            ui.vertical_centered(|ui| kit::hint(ui, text));
        }
        Item::Error(text) => {
            kit::notice(ui, Tone::Bad, text, None);
        }
    }
    allowed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_turn_that_ends_leaves_nothing_waiting() {
        let translator = Translator::new(Some("en")).unwrap();
        let mut panel = ChatPanel::new(&egui::Context::default(), None);
        for event in [
            Event::TextDelta("Rais".to_owned()),
            Event::TextDelta("ing.".to_owned()),
            Event::ToolUse {
                id: "t1".to_owned(),
                name: "mcp__atlascraft__stroke".to_owned(),
                input: json!({"radius": 8}),
            },
            Event::PermissionRequest {
                id: "p1".to_owned(),
                tool: "Bash".to_owned(),
                input: json!({}),
            },
            Event::TurnEnd(TurnOutcome::Interrupted),
        ] {
            panel.apply(event, &translator);
        }
        assert!(matches!(&panel.items[0], Item::Agent(text) if text == "Raising."));
        assert!(matches!(
            &panel.items[1],
            Item::Tool { name, state: ToolState::Unfinished, .. } if name == "stroke"
        ));
        assert!(matches!(
            &panel.items[2],
            Item::Permission {
                answer: Answer::Cancelled,
                ..
            }
        ));
    }
}
