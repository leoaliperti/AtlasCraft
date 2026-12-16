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
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, Sizing};
use craft::ui::pickers::Select;
use craft::ui::text::TextField;
use eframe::egui::{self, Align, Layout, RichText, Ui};
use serde_json::Value;

use crate::i18n::Translator;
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
        match &self.cli {
            Cli::Checking => {
                ui.label(self.named(translator.t("Checking {name}…")));
            }
            Cli::Missing => {
                ui.label(self.named(translator.t("{name} is not installed.")));
                check = true;
            }
            Cli::Found {
                program, signed_in, ..
            } => match signed_in {
                Ok(true) => {
                    ui.label(self.named(translator.t("{name}: signed in")));
                }
                Ok(false) => {
                    ui.label(self.named(translator.t("{name}: not signed in")));
                    connect = Some(program.clone());
                    check = true;
                }
                Err(error) => {
                    let what = translator.t("Could not check the sign-in");
                    error_label(ui, &format!("{what}: {error}"));
                    connect = Some(program.clone());
                    check = true;
                }
            },
        }
        let (mut connected, mut checked) = (false, false);
        ui.horizontal(|ui| {
            if connect.is_some() {
                connected = Button::new(translator.t("Connect").to_owned())
                    .show(ui)
                    .clicked();
            }
            if check {
                checked = Button::new(translator.t("Check again").to_owned())
                    .show(ui)
                    .clicked();
            }
        });
        if let Some(program) = connect {
            let command = self.provider.login_command(&program);
            let line = std::iter::once(command.program.as_os_str())
                .chain(command.args.iter().map(std::ffi::OsString::as_os_str))
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            ui.label(translator.t("Or run this command in a terminal:"));
            ui.add(egui::Label::new(RichText::new(line).monospace()).wrap());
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
                error_label(ui, &format!("{what}: {error}"));
            }
            _ => {}
        }
        let before = self.model.clone();
        Select::new(
            translator.t("Model").to_owned(),
            Bind::bound(&mut self.model),
            &entries,
        )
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
            ui.label(translator.t("The chat is turned off in this run."));
            return None;
        }
        let mut provider = self.provider;
        let entries = Provider::ALL.map(|each| Entry::new(each, each.name().to_owned()));
        Select::new(
            translator.t("Provider").to_owned(),
            Bind::bound(&mut provider),
            &entries,
        )
        .show(ui);
        if provider != self.provider {
            self.choose(provider);
        }
        self.show_cli(ui, translator);
        self.show_models(ui, translator);
        if let Some(model) = &self.model_in_use {
            let what = translator.t("Model in use");
            ui.label(RichText::new(format!("{what}: {model}")).weak());
        }
        if Button::new(translator.t("New chat").to_owned())
            .enabled(!self.items.is_empty() || self.session.is_some())
            .show(ui)
            .clicked()
        {
            self.end();
            self.items.clear();
        }

        let mut ask = None;
        match access {
            Access::Ready => {}
            Access::Off => {
                ui.separator();
                ui.label(translator.t(
                    "The agent edits the open map only while agents are allowed. Allow them to chat.",
                ));
                if Button::new(translator.t("Allow agents").to_owned())
                    .show(ui)
                    .clicked()
                {
                    ask = Some(Ask::AllowAgents);
                }
            }
            Access::Unavailable(error) => {
                ui.separator();
                let what = translator.t("Agents cannot connect to this window");
                error_label(ui, &format!("{what}: {error}"));
            }
        }
        ui.separator();

        let can_send = matches!(access, Access::Ready)
            && matches!(&self.cli, Cli::Found { signed_in, .. } if *signed_in != Ok(false));
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let (mut send, mut stop) = (false, false);
            ui.horizontal(|ui| {
                send = Button::new(translator.t("Send").to_owned())
                    .enabled(can_send && !self.running && !self.draft.trim().is_empty())
                    .show(ui)
                    .clicked();
                stop = Button::new(translator.t("Stop").to_owned())
                    .enabled(self.running)
                    .show(ui)
                    .clicked();
            });
            let message = translator.t("Message").to_owned();
            TextField::new(message.clone(), Bind::bound(&mut self.draft))
                .placeholder(message)
                .lines(3)
                .sizing(Sizing::FillWidth)
                .show(ui);
            if send {
                self.send(translator);
                ui.ctx().request_repaint();
            }
            if stop {
                self.stop(translator);
            }
            if self.running {
                let working = self.named(translator.t("{name} is working…"));
                ui.label(RichText::new(working).weak());
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                self.show_items(ui, translator);
            });
        });
        ask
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

fn error_label(ui: &mut Ui, text: &str) {
    let color = ui.visuals().error_fg_color;
    wrapped(ui, RichText::new(text).color(color));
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
        Item::User(text) => {
            wrapped(ui, RichText::new(translator.t("You")).weak().small());
            wrapped(ui, text.as_str());
        }
        Item::Agent(text) => {
            wrapped(ui, RichText::new(agent).weak().small());
            wrapped(ui, text.as_str());
        }
        Item::Tool {
            name,
            summary,
            state,
            ..
        } => {
            let state = match state {
                ToolState::Running => translator.t("running"),
                ToolState::Done => translator.t("done"),
                ToolState::Failed => translator.t("failed"),
                ToolState::Unfinished => translator.t("no result"),
            };
            let tool = translator.t("Tool");
            wrapped(ui, RichText::new(format!("{tool} {name}: {state}")).weak());
            wrapped(ui, RichText::new(summary).weak().monospace().small());
        }
        Item::Permission {
            tool,
            input,
            answer,
            ..
        } => {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                let asks = translator
                    .t("{name} asks permission to use")
                    .replace("{name}", agent);
                wrapped(ui, format!("{asks} {tool}"));
                wrapped(ui, RichText::new(input).monospace().small());
                let state = match answer {
                    Answer::Waiting => {
                        ui.horizontal(|ui| {
                            if Button::new(translator.t("Allow").to_owned())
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
                    Answer::Allowed => translator.t("Allowed"),
                    Answer::Denied => translator.t("Denied"),
                    Answer::Cancelled => translator.t("No longer asked"),
                };
                wrapped(ui, RichText::new(state).weak());
            });
        }
        Item::Note(text) => wrapped(ui, RichText::new(text).weak()),
        Item::Error(text) => error_label(ui, text),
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
