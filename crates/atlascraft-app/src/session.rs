//! The map that is open: its document, its file, what was saved and what must be redrawn.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use atlascraft_core::{ChunkKey, Command, CommandError, Document, ProjectError, Terrain};

use crate::brush::Brush;

/// What the viewport has to upload before the next picture.
#[derive(Debug, Default)]
pub struct Stale {
    /// The map was replaced as a whole.
    pub everything: bool,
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
                chunks: BTreeSet::new(),
            },
        }
    }

    /// Opens another map in place of this one.
    pub fn replace(&mut self, document: Document, path: Option<PathBuf>) {
        let id = self.id + 1;
        *self = Self::new(document);
        self.id = id;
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
        self.path = Some(path.to_owned());
        self.saved_revision = self.revision;
        Ok(())
    }

    pub fn take_stale(&mut self) -> Stale {
        std::mem::take(&mut self.stale)
    }

    fn execute(&mut self, command: &Command) -> Result<(), CommandError> {
        let changes = self.document.execute(command)?;
        if !changes.chunks.is_empty() {
            self.revision += 1;
        }
        self.stale.chunks.extend(changes.remesh);
        Ok(())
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
        self.execute(&Command::Undo)
    }

    pub fn redo(&mut self) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::Redo)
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
