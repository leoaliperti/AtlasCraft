//! The map that is open: its document, its file, what was saved and what must be redrawn.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use atlascraft_core::{Changes, ChunkKey, Command, CommandError, Document, ProjectError, Terrain};

use crate::brush::Brush;

/// What the viewport has to upload before the next picture.
#[derive(Debug, Default)]
pub struct Stale {
    /// The map was replaced as a whole.
    pub everything: bool,
    /// Objects were added, altered, removed or stand at another height.
    pub objects: bool,
    pub chunks: BTreeSet<ChunkKey>,
}

/// A drag in progress: one undo step.
#[derive(Debug)]
struct ActiveStroke {
    brush: Brush,
    /// The core has accepted a piece of it, which the next one continues.
    started: bool,
}

pub struct Session {
    document: Document,
    path: Option<PathBuf>,
    /// Tells documents apart for autosave.
    id: u64,
    revision: u64,
    saved_revision: u64,
    stroke: Option<ActiveStroke>,
    stale: Stale,
    /// Commands come from an agent.
    agent: bool,
    /// One entry per undo step, then per redo step: whether it is an agent change that the user
    /// has not kept yet. The last entry is the next step to apply.
    undo_authors: Vec<bool>,
    redo_authors: Vec<bool>,
    /// Whether the open group changed anything, and the revision before it.
    group_changed: bool,
    group_revision: u64,
}

impl Session {
    pub fn new(document: Document) -> Self {
        Self {
            document,
            path: None,
            id: 0,
            revision: 0,
            saved_revision: 0,
            stroke: None,
            stale: Stale {
                everything: true,
                objects: true,
                chunks: BTreeSet::new(),
            },
            agent: false,
            undo_authors: Vec::new(),
            redo_authors: Vec::new(),
            group_changed: false,
            group_revision: 0,
        }
    }

    /// Opens another map in place of this one.
    pub fn replace(&mut self, document: Document, path: Option<PathBuf>) {
        let (id, agent) = (self.id + 1, self.agent);
        let library = self.document.library().clone();
        *self = Self::new(document);
        self.document.set_library(library);
        (self.id, self.agent) = (id, agent);
        self.path = path;
    }

    pub fn terrain(&self) -> &Terrain {
        self.document.terrain()
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// The map differs from any file, as after recovering it.
    pub fn mark_unsaved(&mut self) {
        self.revision += 1;
    }

    pub fn save_to(&mut self, path: &Path) -> Result<(), ProjectError> {
        self.end_stroke();
        self.document.save(path)?;
        self.saved(path.to_owned());
        Ok(())
    }

    /// The assets new objects can be made of.
    pub fn use_library(&mut self, library: &std::sync::Arc<atlascraft_core::Library>) {
        self.document.set_library(library.clone());
    }

    /// The map as it is now was written to `path`.
    pub fn saved(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.saved_revision = self.revision;
    }

    /// Says who the following commands come from.
    pub fn set_agent(&mut self, agent: bool) {
        self.agent = agent;
    }

    /// How many agent changes are on top of the history, waiting to be kept or reverted. A change
    /// of the user on top of them keeps them.
    pub fn agent_changes(&self) -> usize {
        self.undo_authors.iter().rev().take_while(|a| **a).count()
    }

    pub fn keep_agent_changes(&mut self) {
        self.undo_authors.fill(false);
        self.redo_authors.fill(false);
    }

    /// Takes the pending agent changes back. The user can redo them; an agent cannot.
    pub fn revert_agent_changes(&mut self) -> Result<(), CommandError> {
        self.end_stroke();
        for _ in 0..self.agent_changes() {
            self.undo()?;
        }
        self.redo_authors.fill(false);
        Ok(())
    }

    /// An agent may only undo its own changes, and redo what it undid itself.
    pub fn agent_may_step(&self, command: &Command) -> Result<(), String> {
        let top = match command {
            Command::Undo => self.undo_authors.last(),
            Command::Redo => self.redo_authors.last(),
            _ => None,
        };
        match top {
            Some(false) => Err(
                "that change was made or kept by the user; only the user can undo or redo it"
                    .to_owned(),
            ),
            _ => Ok(()),
        }
    }

    pub fn take_stale(&mut self) -> Stale {
        std::mem::take(&mut self.stale)
    }

    /// The one path by which the open map changes, for the user and for agents.
    pub fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let changes = self.document.execute(command)?;
        if !changes.is_empty() {
            self.revision += 1;
            self.group_changed = true;
        }
        match command {
            Command::BeginGroup => {
                (self.group_changed, self.group_revision) = (false, self.revision);
            }
            // Every edit of the app comes in a group, which is one undo step if it changed any.
            Command::EndGroup if self.group_changed => {
                self.undo_authors.push(self.agent);
                self.redo_authors.clear();
            }
            Command::RollbackGroup => self.revision = self.group_revision,
            Command::Undo => self.redo_authors.extend(self.undo_authors.pop()),
            Command::Redo => self.undo_authors.extend(self.redo_authors.pop()),
            _ => {}
        }
        self.stale.chunks.extend(changes.remesh.iter().copied());
        self.stale.objects |= !changes.objects.is_empty();
        Ok(changes)
    }

    /// Runs one command of the user as an undo step of its own.
    pub fn edit(&mut self, command: &Command) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::BeginGroup)?;
        let result = self.execute(command).map(drop);
        self.execute(&Command::EndGroup)?;
        result
    }

    pub fn is_painting(&self) -> bool {
        self.stroke.is_some()
    }

    /// Presses the brush down at `point`.
    pub fn begin_stroke(&mut self, brush: Brush, point: [f64; 2]) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::BeginGroup)?;
        self.stroke = Some(ActiveStroke {
            brush,
            started: false,
        });
        self.continue_stroke(vec![point])
    }

    /// Moves the pressed brush through `points`. Does nothing without a stroke.
    pub fn continue_stroke(&mut self, points: Vec<[f64; 2]>) -> Result<(), CommandError> {
        let Some(stroke) = &self.stroke else {
            return Ok(());
        };
        if points.is_empty() {
            return Ok(());
        }
        let command = Command::Stroke(stroke.brush.stroke(points, stroke.started));
        self.execute(&command)?;
        if let Some(stroke) = &mut self.stroke {
            stroke.started = true;
        }
        Ok(())
    }

    /// Lifts the brush.
    pub fn end_stroke(&mut self) {
        if self.stroke.take().is_some() {
            // The group this stroke opened is still open, so closing it cannot be refused.
            let closed = self.execute(&Command::EndGroup);
            debug_assert!(closed.is_ok());
        }
    }

    pub fn undo(&mut self) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::Undo).map(drop)
    }

    pub fn redo(&mut self) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::Redo).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(session: &mut Session) {
        let brush = Brush::default();
        assert!(session.begin_stroke(brush, [0.0, 0.0]).is_ok());
        assert!(session.continue_stroke(vec![[20.0, 0.0]]).is_ok());
        assert!(session.continue_stroke(vec![[40.0, 5.0]]).is_ok());
        session.end_stroke();
    }

    #[test]
    fn a_whole_drag_is_one_undo_step() {
        let mut session = Session::new(Document::default());
        drag(&mut session);
        assert!(session.terrain().height_at(40.0, 5.0).is_some());
        assert!(session.undo().is_ok());
        assert_eq!(session.terrain().chunks().count(), 0);
        assert_eq!(session.undo(), Err(CommandError::NothingToUndo));
        assert!(session.redo().is_ok());
        assert!(session.terrain().height_at(40.0, 5.0).is_some());
    }

    fn agent_edit(session: &mut Session) {
        session.set_agent(true);
        drag(session);
        session.set_agent(false);
    }

    #[test]
    fn agent_changes_are_reverted_without_touching_the_users() {
        let mut session = Session::new(Document::default());
        drag(&mut session);
        let users = session.terrain().height_at(20.0, 0.0);
        assert!(session.agent_may_step(&Command::Undo).is_err());
        agent_edit(&mut session);
        agent_edit(&mut session);
        assert_eq!(session.agent_changes(), 2);
        assert!(session.undo().is_ok());
        assert_eq!(session.agent_changes(), 1);
        assert!(session.redo().is_ok());
        assert!(session.revert_agent_changes().is_ok());
        assert_eq!(session.terrain().height_at(20.0, 0.0), users);
        assert!(session.agent_may_step(&Command::Redo).is_err());
        assert!(session.redo().is_ok());
    }

    #[test]
    fn a_change_of_the_user_keeps_the_agents() {
        let mut session = Session::new(Document::default());
        agent_edit(&mut session);
        drag(&mut session);
        assert_eq!(session.agent_changes(), 0);
    }

    #[test]
    fn only_changes_make_the_map_unsaved() {
        let mut session = Session::new(Document::default());
        let eraser = Brush {
            mode: atlascraft_core::Mode::Erase,
            ..Brush::default()
        };
        assert!(session.begin_stroke(eraser, [0.0, 0.0]).is_ok());
        session.end_stroke();
        assert!(!session.is_dirty());
        drag(&mut session);
        assert!(session.is_dirty());
        session.replace(Document::default(), None);
        assert!(!session.is_dirty());
    }
}
