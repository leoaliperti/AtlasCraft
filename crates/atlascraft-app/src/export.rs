//! The Export button: asks for a format and an empty folder, exports a copy of the map beside the
//! window and reports what happened.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use atlascraft_cli::files::{FileError, Files};
use atlascraft_cli::session::export_map;
use atlascraft_core::Document;
use atlascraft_export::{ExportError, Format, Report};
use craft::dialogs::{Answer, Dialogs, FileDialog, Wake};
use craft::ui::contract::Bind;
use craft::ui::dialog::Prompt;
use craft::ui::sections::{DialogRole, FooterButton};
use eframe::egui::{self, Ui};

use crate::agents::Exports;
use crate::i18n::Translator;
use crate::session::Session;

/// The formats offered, in the order of the answers of the question.
const FORMATS: [(Format, &str); 3] = [
    (Format::Glb, "GLB"),
    (Format::Unity, "Unity"),
    (Format::Unreal, "Unreal"),
];

/// The folder written and what is in it.
type Outcome = Result<(PathBuf, Report), ExportError<FileError>>;

pub struct Export {
    /// The folder dialog, which remembers the format picked before it.
    dialogs: Dialogs<Format>,
    /// The question about the format is on screen.
    choosing: bool,
    /// The export that runs beside the window.
    running: Option<Receiver<Outcome>>,
    /// The title and text of the answer on screen.
    report: Option<(String, String)>,
}

impl Export {
    pub fn new(context: &egui::Context) -> Self {
        let wake = context.clone();
        Self {
            dialogs: Dialogs::new(Wake::new(move || wake.request_repaint())),
            choosing: false,
            running: None,
            report: None,
        }
    }

    /// A question or the folder dialog is open. A running export does not count: it works on a
    /// copy of the map.
    pub fn busy(&self) -> bool {
        self.choosing
            || self.report.is_some()
            || self.dialogs.is_open()
            || self.dialogs.queued() > 0
    }

    /// Starts to ask what to export; refused while an export runs.
    pub fn open(&mut self, t: &Translator, message: &mut Option<String>) {
        match self.running {
            Some(_) => *message = Some(t.t("An export is still running").to_owned()),
            None => self.choosing = true,
        }
    }

    /// Shows the questions and the dialog that are due and collects a finished export. Call once a
    /// frame.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        window: &eframe::Frame,
        session: &mut Session,
        exports: &mut Exports,
        t: &Translator,
        message: &mut Option<String>,
    ) {
        self.ask_format(ui, t);
        for (format, answer) in self.dialogs.take_answers() {
            let folder = match answer {
                Answer::Paths(paths) => paths.into_iter().next(),
                Answer::Unavailable(why) => {
                    *message = Some(format!("{}: {why}", t.t("No file dialog")));
                    None
                }
                Answer::Cancelled | Answer::Saved { .. } | Answer::Message(_) => None,
            };
            let Some(folder) = folder else { continue };
            session.end_stroke();
            let document = session.document().clone();
            match self.start(ui.ctx(), document, exports, format, folder) {
                Ok(()) => *message = Some(t.t("Exporting…").to_owned()),
                Err(error) => {
                    let failed = t.t("Cannot start the export");
                    *message = Some(format!("{failed}: {error}"));
                }
            }
        }
        self.dialogs.show_pending(Some(window));
        // A report would interrupt a stroke.
        if !session.is_painting() {
            self.collect(t, message);
        }
        self.show_report(ui);
    }

    fn ask_format(&mut self, ui: &mut Ui, t: &Translator) {
        if !self.choosing {
            return;
        }
        let mut open = true;
        let mut answers: Vec<_> = FORMATS
            .iter()
            .map(|(_, name)| FooterButton::new((*name).to_owned(), DialogRole::Alternate))
            .collect();
        answers.push(FooterButton::new(
            t.t("Cancel").to_owned(),
            DialogRole::Cancel,
        ));
        let picked = Prompt::new(
            t.t("Export map").to_owned(),
            t.t("Choose a format, then an empty destination folder.")
                .to_owned(),
        )
        .answers(answers)
        .escape(DialogRole::Cancel)
        .opened(Bind::bound(&mut open))
        .show(ui)
        .picked;
        let Some(picked) = picked else { return };
        self.choosing = false;
        if let Some((format, _)) = FORMATS.get(picked) {
            let title = t.t("Choose an empty destination folder").to_owned();
            self.dialogs.ask(FileDialog::folder().title(title), *format);
        }
        ui.ctx().request_repaint();
    }

    /// Exports a copy of the map as it is now, on a thread that the window waits for on closing.
    fn start(
        &mut self,
        context: &egui::Context,
        document: Document,
        exports: &mut Exports,
        format: Format,
        folder: PathBuf,
    ) -> Result<(), std::io::Error> {
        let (sender, running) = channel();
        let context = context.clone();
        exports.spawn(move || {
            // The window is gone if this fails.
            let _ = sender.send(run(&document, format, &folder));
            context.request_repaint();
        })?;
        self.running = Some(running);
        Ok(())
    }

    fn collect(&mut self, t: &Translator, message: &mut Option<String>) {
        let Some(running) = &self.running else { return };
        let (title, text) = match running.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(outcome) => describe(t, &outcome),
            Err(TryRecvError::Disconnected) => (
                t.t("Export failed").to_owned(),
                t.t("The export stopped unexpectedly").to_owned(),
            ),
        };
        self.running = None;
        *message = Some(title.clone());
        self.report = Some((title, text));
    }

    fn show_report(&mut self, ui: &mut Ui) {
        let Some((title, text)) = &self.report else {
            return;
        };
        let mut open = true;
        let picked = Prompt::new(title.clone(), text.clone())
            .answers([FooterButton::new("OK".to_owned(), DialogRole::Accept)])
            .escape(DialogRole::Accept)
            .opened(Bind::bound(&mut open))
            .show(ui)
            .picked;
        if picked.is_some() {
            self.report = None;
            ui.ctx().request_repaint();
        }
    }
}

/// Exports into a folder the person picked, which must be empty.
fn run(document: &Document, format: Format, folder: &Path) -> Outcome {
    export_map(document, &Files::unconfined(), format, folder)
}

/// The title and the text that report `outcome`.
fn describe(t: &Translator, outcome: &Outcome) -> (String, String) {
    match outcome {
        Ok((folder, report)) => {
            let mut lines = vec![format!(
                "{}: {}\n{}: {}\n{}: {}",
                t.t("Folder"),
                folder.display(),
                t.t("Files written"),
                report.files.len(),
                t.t("Objects"),
                report.objects,
            )];
            lines.extend(report.notes.iter().map(|text| note(t, text)));
            (t.t("Export finished").to_owned(), lines.join("\n\n"))
        }
        Err(error) => (t.t("Export failed").to_owned(), explain(t, error)),
    }
}

/// A note of the exporter in the words of the interface. Details stay as the exporter wrote them.
fn note(t: &Translator, text: &str) -> String {
    if let Some(warning) = text.strip_prefix("Roads: ") {
        return format!("{}: {warning}", t.t("Roads"));
    }
    if let Some(stride) = text
        .strip_prefix("The ground was simplified to one vertex every ")
        .and_then(|rest| rest.strip_suffix(" samples."))
    {
        return t
            .t("The ground was simplified to one vertex every {n} samples.")
            .replace("{n}", stride);
    }
    if let Some(size) = text
        .strip_prefix("The map is larger than the largest Landscape: heights were resampled to ")
        .and_then(|rest| rest.strip_suffix(" m per quad."))
    {
        return t
            .t("The map is larger than the largest Landscape: heights were resampled to {n} m per quad.")
            .replace("{n}", size);
    }
    t.t(text).to_owned()
}

fn explain(t: &Translator, error: &ExportError<FileError>) -> String {
    match error {
        ExportError::Empty => t.t("The map has no painted ground to export").to_owned(),
        ExportError::Write(FileError::NotEmpty(folder)) => format!(
            "{}\n{}",
            t.t("The folder is not empty, so nothing was written. Choose an empty folder."),
            folder.display()
        ),
        ExportError::Write(FileError::Io { path, source }) => format!(
            "{}: {}: {source}",
            t.t("Cannot access the file"),
            path.display()
        ),
        ExportError::TooLarge(detail) => {
            format!("{}: {detail}", t.t("The map is too large for this export"))
        }
        other => format!("{}: {other}", t.t("Cannot export the map")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use atlascraft_core::demo;

    use super::*;

    #[test]
    fn export_reports_in_the_language_and_leaves_a_full_folder_alone() {
        let root = std::env::temp_dir().join(format!("atlascraft-export-{}", std::process::id()));
        let italian = Translator::new(Some("it")).unwrap();
        let document = demo::document(16, 7);
        for (format, name) in FORMATS {
            let outcome = run(&document, format, &root.join(name));
            let report = &outcome.as_ref().unwrap().1;
            assert!(
                report
                    .notes
                    .iter()
                    .all(|text| note(&italian, text) != *text)
            );
            assert_eq!(describe(&italian, &outcome).0, italian.t("Export finished"));
        }

        let taken = root.join("taken");
        fs::create_dir_all(&taken).unwrap();
        fs::write(taken.join("mine.txt"), "mine").unwrap();
        let refused = run(&document, Format::Glb, &taken);
        assert!(matches!(
            refused,
            Err(ExportError::Write(FileError::NotEmpty(_)))
        ));
        assert_eq!(fs::read_dir(&taken).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
