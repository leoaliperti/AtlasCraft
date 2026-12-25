//! New, open, save and quit, with their dialogs, and the recovery copy of unsaved work.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use atlascraft_core::{Document, ProjectError};
use craft::dialogs::{Answer, Dialogs, FileDialog};
use craft::platform::autosave::{
    Autosave, AutosaveDoc, RecoveryEntry, RecoveryMeta, RecoveryStore,
};
use craft::ui::contract::Bind;
use craft::ui::dialog::Prompt;
use craft::ui::sections::{DialogRole, FooterButton};
use eframe::egui::{self, Ui};

use crate::agents::Exports;
use crate::export::Export;
use crate::i18n::Translator;
use crate::session::Session;

const EXTENSION: &str = "atlas";
/// How often unsaved work is copied to the recovery folder.
const AUTOSAVE_EVERY: Duration = Duration::from_secs(30);

/// Something that throws the open map away, so unsaved changes are asked about first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    New,
    Open,
    Quit,
}

/// What to do with the answer of a file dialog.
enum Then {
    Open,
    Save(Option<Next>),
}

struct Writing {
    id: u64,
    revision: u64,
    job: JoinHandle<Result<(), String>>,
}

/// The recovery folder and the autosave that fills it.
struct Recovery {
    store: Arc<RecoveryStore>,
    timer: Autosave,
    writing: Option<Writing>,
    /// Copies left by earlier runs that have not been offered yet.
    leftovers: VecDeque<RecoveryEntry>,
}

pub struct Files {
    dialogs: Dialogs<Then>,
    /// The unsaved-changes question on screen, and what waits for its answer.
    question: Option<Next>,
    recovery: Option<Recovery>,
    quitting: bool,
    /// The Export button, with its question and its dialogs.
    pub export: Export,
    /// The last thing to tell the user, already translated.
    pub message: Option<String>,
}

impl Files {
    /// `recovery_dir` is where copies of unsaved work go; `None` turns autosave off.
    pub fn new(context: &egui::Context, recovery_dir: Option<PathBuf>, t: &Translator) -> Self {
        let wake = context.clone();
        let mut message = None;
        let recovery = recovery_dir.and_then(|dir| match RecoveryStore::open(dir) {
            Ok(store) => {
                let leftovers = store.leftovers().into();
                Some(Recovery {
                    store: Arc::new(store),
                    timer: Autosave::new(Some(AUTOSAVE_EVERY)),
                    writing: None,
                    leftovers,
                })
            }
            Err(error) => {
                log::warn!("no recovery folder: {error}");
                message = Some(format!("{}: {error}", t.t("Autosave failed")));
                None
            }
        });
        Self {
            dialogs: Dialogs::new(craft::dialogs::Wake::new(move || wake.request_repaint())),
            question: None,
            recovery,
            quitting: false,
            export: Export::new(context),
            message,
        }
    }

    /// A question or a file dialog is open, so the map must not react to input.
    pub fn busy(&self) -> bool {
        self.question.is_some()
            || self.dialogs.is_open()
            || self.dialogs.queued() > 0
            || self.export.busy()
            || self
                .recovery
                .as_ref()
                .is_some_and(|r| !r.leftovers.is_empty())
    }

    /// Does `next`, asking first if the map has unsaved changes.
    pub fn request(
        &mut self,
        next: Next,
        session: &mut Session,
        context: &egui::Context,
        t: &Translator,
    ) {
        if self.busy() {
            return;
        }
        session.end_stroke();
        if session.is_dirty() {
            self.question = Some(next);
        } else {
            self.perform(next, session, context, t);
        }
    }

    /// Whether the window may close now; if not, the question about unsaved changes opens.
    pub fn may_close(&mut self, session: &mut Session) -> bool {
        session.end_stroke();
        if self.quitting || !session.is_dirty() {
            self.discard_copy(session.id());
            return true;
        }
        if !self.busy() {
            self.question = Some(Next::Quit);
        }
        false
    }

    fn perform(
        &mut self,
        next: Next,
        session: &mut Session,
        context: &egui::Context,
        t: &Translator,
    ) {
        match next {
            Next::New => {
                self.discard_copy(session.id());
                session.replace(Document::default(), None);
                self.message = None;
            }
            Next::Open => self.dialogs.ask(
                FileDialog::open()
                    .title(t.t("Open map"))
                    .filter(t.t("AtlasCraft project"), &[EXTENSION]),
                Then::Open,
            ),
            Next::Quit => {
                self.quitting = true;
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// Saves to the file the map came from, or asks for one.
    pub fn save(
        &mut self,
        session: &mut Session,
        then: Option<Next>,
        context: &egui::Context,
        t: &Translator,
    ) {
        match session.path().map(Path::to_owned) {
            Some(path) => self.write(&path, session, then, context, t),
            None => self.save_as(session, then, t),
        }
    }

    pub fn save_as(&mut self, session: &mut Session, then: Option<Next>, t: &Translator) {
        if self.dialogs.is_open() {
            return;
        }
        session.end_stroke();
        let name = session.path().and_then(Path::file_name).map_or_else(
            || format!("island.{EXTENSION}"),
            |n| n.to_string_lossy().into_owned(),
        );
        let mut dialog = FileDialog::save()
            .title(t.t("Save map as"))
            .filter(t.t("AtlasCraft project"), &[EXTENSION])
            .file_name(name);
        if let Some(folder) = session.path().and_then(Path::parent) {
            dialog = dialog.directory(folder);
        }
        self.dialogs.ask(dialog, Then::Save(then));
    }

    fn write(
        &mut self,
        path: &Path,
        session: &mut Session,
        then: Option<Next>,
        context: &egui::Context,
        t: &Translator,
    ) {
        match session.save_to(path) {
            Ok(()) => {
                self.discard_copy(session.id());
                self.message = Some(t.t("Saved").to_owned());
                if let Some(next) = then {
                    self.perform(next, session, context, t);
                }
            }
            // What was to follow does not happen: it would lose the changes.
            Err(error) => {
                self.message = Some(format!("{}: {}", t.t("Could not save"), explain(t, &error)))
            }
        }
    }

    pub fn open(&mut self, path: PathBuf, session: &mut Session, t: &Translator) {
        match Document::load(&path) {
            Ok(document) => {
                self.discard_copy(session.id());
                session.replace(document, Some(path));
                self.message = None;
            }
            Err(error) => {
                self.message = Some(format!("{}: {}", t.t("Could not open"), explain(t, &error)))
            }
        }
    }

    fn answered(
        &mut self,
        then: Then,
        answer: Answer,
        session: &mut Session,
        context: &egui::Context,
        t: &Translator,
    ) {
        let path = match answer {
            Answer::Paths(paths) => paths.into_iter().next(),
            Answer::Saved { path, .. } => Some(path),
            Answer::Unavailable(why) => {
                self.message = Some(format!("{}: {why}", t.t("No file dialog")));
                None
            }
            Answer::Cancelled | Answer::Message(_) => None,
        };
        let Some(path) = path else { return };
        match then {
            Then::Open => self.open(path, session, t),
            Then::Save(next) => match with_extension(&path) {
                Some(full) => self.write(&full, session, next, context, t),
                // The dialog confirmed replacing the name typed, not the one completed here.
                None => {
                    let taken = t.t("That .atlas file already exists. Pick it to replace it.");
                    self.message = Some(taken.to_owned());
                }
            },
        }
    }

    /// Shows the questions and dialogs that are due and runs the autosave. Call once a frame.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        window: &eframe::Frame,
        session: &mut Session,
        exports: &mut Exports,
        t: &Translator,
    ) {
        let context = ui.ctx().clone();
        for (then, answer) in self.dialogs.take_answers() {
            self.answered(then, answer, session, &context, t);
        }
        self.ask_unsaved(ui, session, t);
        self.offer_recovery(ui, session, t);
        // One question at a time.
        if self.question.is_none() {
            self.export
                .show(ui, window, session, exports, t, &mut self.message);
        }
        self.dialogs.show_pending(Some(window));
        self.autosave(&context, session, t);
    }

    fn ask_unsaved(&mut self, ui: &mut Ui, session: &mut Session, t: &Translator) {
        let Some(next) = self.question else { return };
        // Without this the prompt remembers that it was closed and never shows again.
        let mut open = true;
        let picked = Prompt::new(
            t.t("Unsaved changes").to_owned(),
            t.t("Save the changes to this map?").to_owned(),
        )
        .answers([
            FooterButton::new(t.t("Save").to_owned(), DialogRole::Accept),
            FooterButton::new(t.t("Don't save").to_owned(), DialogRole::Alternate),
            FooterButton::new(t.t("Cancel").to_owned(), DialogRole::Cancel),
        ])
        .escape(DialogRole::Cancel)
        .opened(Bind::bound(&mut open))
        .show(ui)
        .picked;
        let Some(picked) = picked else { return };
        self.question = None;
        let context = ui.ctx().clone();
        match picked {
            0 => self.save(session, Some(next), &context, t),
            1 => self.perform(next, session, &context, t),
            _ => {}
        }
        context.request_repaint();
    }

    fn offer_recovery(&mut self, ui: &mut Ui, session: &mut Session, t: &Translator) {
        let Some(recovery) = &mut self.recovery else {
            return;
        };
        let Some(entry) = recovery.leftovers.front() else {
            return;
        };
        let mut open = true;
        let question = t.t("AtlasCraft closed before this map was saved:");
        let picked = Prompt::new(
            t.t("Recover unsaved work").to_owned(),
            format!("{question} {}", entry.meta.name),
        )
        .answers([
            FooterButton::new(t.t("Recover").to_owned(), DialogRole::Accept),
            FooterButton::new(t.t("Discard").to_owned(), DialogRole::Destructive),
            FooterButton::new(t.t("Not now").to_owned(), DialogRole::Cancel),
        ])
        .escape(DialogRole::Cancel)
        .opened(Bind::bound(&mut open))
        .show(ui)
        .picked;
        match picked {
            Some(0) => match Document::load(&entry.path) {
                Ok(document) => {
                    session.replace(document, entry.meta.original.clone());
                    session.mark_unsaved();
                    // Later autosaves replace this copy instead of adding one.
                    recovery.store.adopt(session.id(), entry);
                    recovery.leftovers.clear();
                }
                Err(error) => {
                    self.message =
                        Some(format!("{}: {}", t.t("Could not open"), explain(t, &error)));
                    recovery.leftovers.pop_front();
                }
            },
            Some(1) => {
                if let Err(error) = recovery.store.remove(entry) {
                    log::warn!("cannot remove a recovery copy: {error}");
                }
                recovery.leftovers.pop_front();
            }
            Some(_) => recovery.leftovers.clear(),
            None => return,
        }
        ui.ctx().request_repaint();
    }

    fn autosave(&mut self, context: &egui::Context, session: &mut Session, t: &Translator) {
        let Some(recovery) = &mut self.recovery else {
            return;
        };
        if recovery
            .writing
            .as_ref()
            .is_some_and(|w| w.job.is_finished())
            && let Some(error) = recovery.finish()
        {
            self.message = Some(format!("{}: {error}", t.t("Autosave failed")));
        }
        // A stroke is copied once it is complete.
        if session.is_painting() {
            return;
        }
        let now = Instant::now();
        let document = AutosaveDoc {
            id: session.id(),
            revision: session.revision(),
            dirty: session.is_dirty(),
        };
        let due = recovery.timer.due(now, [document]);
        for id in due.discard {
            let result = recovery.store.discard(id).map_err(|e| e.to_string());
            recovery.timer.discarded(id, result);
        }
        if due.save.contains(&session.id()) && recovery.writing.is_none() {
            let meta = RecoveryMeta {
                name: session.path().and_then(Path::file_name).map_or_else(
                    || t.t("Untitled map").to_owned(),
                    |n| n.to_string_lossy().into_owned(),
                ),
                original: session.path().map(Path::to_owned),
                extension: EXTENSION.to_owned(),
                revision: session.revision(),
                protected: false,
            };
            // Chunks are shared with the copy, so it is cheap; compressing it is not.
            let document = session.document().clone();
            let store = Arc::clone(&recovery.store);
            let (id, context) = (session.id(), context.clone());
            let job = std::thread::spawn(move || {
                let result = document
                    .to_bytes()
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| store.write(id, &meta, &bytes).map_err(|e| e.to_string()));
                context.request_repaint();
                result
            });
            recovery.writing = Some(Writing {
                id,
                revision: session.revision(),
                job,
            });
        }
        if let Some(deadline) = recovery.timer.deadline() {
            context.request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    /// Removes the recovery copy of a map that was saved or given up.
    fn discard_copy(&mut self, id: u64) {
        let Some(recovery) = &mut self.recovery else {
            return;
        };
        // A copy still being written would reappear after the removal.
        recovery.finish();
        recovery.timer.forget(id);
        if let Err(error) = recovery.store.discard(id) {
            log::warn!("cannot remove the recovery copy: {error}");
        }
    }
}

impl Recovery {
    /// Waits for the copy being written, if any, and returns why it failed.
    fn finish(&mut self) -> Option<String> {
        let writing = self.writing.take()?;
        let result = writing
            .job
            .join()
            .unwrap_or_else(|_| Err("the autosave stopped".to_owned()));
        let error = result.as_ref().err().cloned();
        self.timer.finished(writing.id, writing.revision, result);
        error
    }
}

/// Why a project could not be saved or opened, in the words of the interface. Details that come
/// from the system or from a parser stay as they are.
fn explain(translator: &Translator, error: &ProjectError) -> String {
    let t = |key| translator.t(key).to_owned();
    match error {
        ProjectError::Io(detail) => format!("{}: {detail}", t("Cannot access the file")),
        ProjectError::TooLarge => t("The file is larger than a project can be"),
        ProjectError::Archive(detail) => format!("{}: {detail}", t("The file is damaged")),
        ProjectError::NotProject => t("This is not an AtlasCraft project"),
        ProjectError::Version(version) => format!(
            "{}: {version}",
            t("This program cannot read the project’s format version")
        ),
        ProjectError::Settings(detail) => {
            format!("{}: {detail}", t("The project settings are not valid"))
        }
        ProjectError::Roads(detail) => {
            format!("{}: {detail}", t("The road network is not valid"))
        }
        ProjectError::Entry(name) => {
            format!("{}: {name}", t("The project has an invalid entry"))
        }
    }
}

/// `path` with the project extension. `None` if completing it would name an existing file.
fn with_extension(path: &Path) -> Option<PathBuf> {
    let has = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION));
    if has {
        return Some(path.to_owned());
    }
    let mut full = path.as_os_str().to_owned();
    full.push(".");
    full.push(EXTENSION);
    let full = PathBuf::from(full);
    (!full.exists()).then_some(full)
}
