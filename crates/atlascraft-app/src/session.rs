//! The map that is open: its document, its file, what was saved and what must be redrawn.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use atlascraft_core::{
    Changes, ChunkKey, Command, CommandError, Document, Mode, PaintReport, ProjectError, Terrain,
};

use crate::agent_area::{Area, Watch};
use crate::brush::Brush;

/// What the viewport has to upload before the next picture.
#[derive(Debug, Default)]
pub struct Stale {
    /// The map was replaced as a whole.
    pub everything: bool,
    /// Objects were added, altered, removed or stand at another height.
    pub objects: bool,
    pub chunks: BTreeSet<ChunkKey>,
    /// Chunks whose road and bridge meshes changed.
    pub road_chunks: BTreeSet<ChunkKey>,
    /// Squares whose painted instances may show differently.
    pub squares: BTreeSet<(i32, i32)>,
}

/// What the eraser removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Erase {
    pub ground: bool,
    /// Painted instances, and objects painted with a brush.
    pub vegetation: bool,
    /// Whole rivers and lakes.
    pub water: bool,
    pub objects: bool,
}

impl Default for Erase {
    fn default() -> Self {
        Self {
            ground: true,
            vegetation: true,
            water: true,
            objects: true,
        }
    }
}

/// A drag in progress: one undo step.
#[derive(Debug)]
struct ActiveStroke {
    brush: Brush,
    /// The core has accepted a piece of it, which the next one continues.
    started: bool,
    /// Set for the eraser.
    erase: Option<Erase>,
    /// Where the previous piece ended.
    last: Option<[f64; 2]>,
}

/// One step of the history, as far as agents are concerned.
#[derive(Clone, Copy, Debug)]
struct Author {
    /// An agent change that the user has not accepted yet.
    pending: bool,
    /// Where an agent's change happened.
    area: Option<Area>,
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
    /// One entry per undo step, then per redo step. The last entry is the next step to apply.
    undo_authors: Vec<Author>,
    redo_authors: Vec<Author>,
    /// The map as the open group of an agent found it.
    watch: Option<Box<Watch>>,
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
                road_chunks: BTreeSet::new(),
                squares: BTreeSet::new(),
            },
            agent: false,
            undo_authors: Vec::new(),
            redo_authors: Vec::new(),
            watch: None,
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

    /// How many agent changes wait to be accepted or undone, including those under later
    /// changes of the user.
    pub fn agent_changes(&self) -> usize {
        self.undo_authors.iter().filter(|a| a.pending).count()
    }

    /// Where the waiting agent changes are.
    pub fn agent_area(&self) -> Option<Area> {
        self.undo_authors
            .iter()
            .filter(|a| a.pending)
            .filter_map(|a| a.area)
            .reduce(Area::union)
    }

    /// Whether all waiting agent changes are on top of the history. A later change of the user
    /// blocks them until the user undoes it: undoing them first would take the user's work too.
    pub fn can_revert_agent_changes(&self) -> bool {
        let on_top = self.undo_authors.iter().rev().take_while(|a| a.pending);
        let on_top = on_top.count();
        on_top > 0 && on_top == self.agent_changes()
    }

    pub fn keep_agent_changes(&mut self) {
        for author in self.undo_authors.iter_mut().chain(&mut self.redo_authors) {
            author.pending = false;
        }
    }

    /// Takes all waiting agent changes back, or none of them if
    /// [`Self::can_revert_agent_changes`] says no. The user can redo them; an agent cannot.
    pub fn revert_agent_changes(&mut self) -> Result<(), CommandError> {
        self.end_stroke();
        if !self.can_revert_agent_changes() {
            return Ok(());
        }
        for _ in 0..self.agent_changes() {
            self.undo()?;
        }
        for author in &mut self.redo_authors {
            author.pending = false;
        }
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
            Some(author) if !author.pending => Err(
                "that change was made or accepted by the user; only the user can undo or redo it"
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
            if let Some(watch) = &mut self.watch {
                watch.note(&changes);
            }
        }
        match command {
            Command::BeginGroup => {
                (self.group_changed, self.group_revision) = (false, self.revision);
                self.watch = self.agent.then(|| Box::new(Watch::new(&self.document)));
            }
            // Every edit of the app comes in a group, which is one undo step if it changed any.
            Command::EndGroup => {
                let watch = self.watch.take();
                if self.group_changed {
                    self.undo_authors.push(Author {
                        pending: self.agent,
                        area: watch.and_then(|watch| watch.area(&self.document)),
                    });
                    self.redo_authors.clear();
                }
            }
            Command::RollbackGroup => {
                self.watch = None;
                self.revision = self.group_revision;
            }
            Command::Undo => self.redo_authors.extend(self.undo_authors.pop()),
            Command::Redo => self.undo_authors.extend(self.redo_authors.pop()),
            _ => {}
        }
        self.stale.chunks.extend(changes.remesh.iter().copied());
        self.stale.road_chunks.extend(&changes.road_chunks);
        self.stale.objects |= !changes.objects.is_empty();
        self.stale.squares.extend(changes.squares.iter().copied());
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

    /// Runs several commands of the user as one undo step. All or none of them happen.
    pub fn edit_all(&mut self, commands: &[Command]) -> Result<Option<PaintReport>, CommandError> {
        self.end_stroke();
        self.execute(&Command::BeginGroup)?;
        let mut painted = None;
        for command in commands {
            match self.execute(command) {
                Ok(changes) => painted = changes.painted.or(painted),
                Err(error) => {
                    self.execute(&Command::RollbackGroup)?;
                    return Err(error);
                }
            }
        }
        self.execute(&Command::EndGroup)?;
        Ok(painted)
    }

    pub fn is_painting(&self) -> bool {
        self.stroke.is_some()
    }

    /// Presses the brush down at `point`.
    pub fn begin_stroke(&mut self, brush: Brush, point: [f64; 2]) -> Result<(), CommandError> {
        self.begin(brush, None, point)
    }

    /// Presses the eraser down at `point`.
    pub fn begin_erase(
        &mut self,
        brush: Brush,
        erase: Erase,
        point: [f64; 2],
    ) -> Result<(), CommandError> {
        self.begin(brush, Some(erase), point)
    }

    fn begin(
        &mut self,
        brush: Brush,
        erase: Option<Erase>,
        point: [f64; 2],
    ) -> Result<(), CommandError> {
        self.end_stroke();
        self.execute(&Command::BeginGroup)?;
        self.stroke = Some(ActiveStroke {
            brush,
            started: false,
            erase,
            last: None,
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
        if let Some(what) = stroke.erase {
            let (brush, mut line) = (stroke.brush, points);
            // Joined to the piece before, so that nothing is left between them.
            line.splice(0..0, stroke.last);
            if let Some(stroke) = &mut self.stroke {
                stroke.last = line.last().copied();
            }
            return self.erase(brush, what, line);
        }
        let command = Command::Stroke(stroke.brush.stroke(points, stroke.started));
        self.execute(&command)?;
        if let Some(stroke) = &mut self.stroke {
            stroke.started = true;
        }
        Ok(())
    }

    fn erase(
        &mut self,
        brush: Brush,
        what: Erase,
        points: Vec<[f64; 2]>,
    ) -> Result<(), CommandError> {
        let radius = brush.radius();
        // Water first: erasing the ground under a lake already empties it.
        if what.water {
            let (rivers, lakes) = self.document.water_near(&points, radius);
            for id in rivers {
                self.execute(&Command::RiverDelete { id })?;
            }
            for id in lakes {
                self.execute(&Command::LakeDelete { id })?;
            }
        }
        if what.objects {
            let under: Vec<u64> = self
                .document
                .objects()
                .filter(|o| distance_to(&points, o.position) <= radius)
                .map(|o| o.id)
                .collect();
            for id in under {
                self.execute(&Command::ObjectDelete { id })?;
            }
        }
        if what.vegetation {
            self.execute(&Command::ScatterErase {
                points: points.clone(),
                radius,
                preset: None,
            })?;
        }
        if what.ground {
            let brush = Brush {
                mode: Mode::Erase,
                ..brush
            };
            self.execute(&Command::Stroke(brush.stroke(points, false)))?;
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

/// Distance from `p` to the line through `points`.
fn distance_to(points: &[[f64; 2]], p: [f64; 2]) -> f64 {
    let to_segment = |a: [f64; 2], b: [f64; 2]| {
        let along = [b[0] - a[0], b[1] - a[1]];
        let to = [p[0] - a[0], p[1] - a[1]];
        let length = along[0] * along[0] + along[1] * along[1];
        let t = if length > 0.0 {
            ((to[0] * along[0] + to[1] * along[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (to[0] - along[0] * t).hypot(to[1] - along[1] * t)
    };
    let alone = points.first().map(|&a| to_segment(a, a));
    points
        .windows(2)
        .filter_map(|w| match w {
            &[a, b] => Some(to_segment(a, b)),
            _ => None,
        })
        .chain(alone)
        .fold(f64::INFINITY, f64::min)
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
        assert!(session.can_revert_agent_changes());
        assert!(session.undo().is_ok());
        assert_eq!(session.agent_changes(), 1);
        assert!(session.redo().is_ok());
        assert!(session.revert_agent_changes().is_ok());
        assert_eq!(session.terrain().height_at(20.0, 0.0), users);
        assert!(session.agent_may_step(&Command::Redo).is_err());
        assert!(session.redo().is_ok());
    }

    #[test]
    fn a_later_change_of_the_user_blocks_the_undo_until_it_is_undone() {
        let mut session = Session::new(Document::default());
        agent_edit(&mut session);
        assert!(
            session
                .edit(&Command::Stroke(
                    Brush::default().stroke(vec![[300.0, 0.0]], false)
                ))
                .is_ok()
        );
        agent_edit(&mut session);
        assert_eq!(session.agent_changes(), 2);
        assert!(!session.can_revert_agent_changes());
        assert!(session.revert_agent_changes().is_ok());
        assert_eq!(session.agent_changes(), 2);
        assert!(session.terrain().height_at(20.0, 0.0).is_some());
        // The newer agent change, then the user's.
        assert!(session.undo().is_ok());
        assert!(session.undo().is_ok());
        assert!(session.can_revert_agent_changes());
        assert!(session.revert_agent_changes().is_ok());
        assert_eq!(session.terrain().chunks().count(), 0);
    }

    #[test]
    fn the_marked_area_holds_what_agents_changed_and_is_not_yet_accepted() {
        let mut session = Session::new(Document::default());
        let far = Brush::default().stroke(vec![[300.0, 0.0]], false);
        assert!(session.edit(&Command::Stroke(far)).is_ok());
        assert_eq!(session.agent_area(), None);
        agent_edit(&mut session);
        let area = session.agent_area();
        assert!(area.is_some_and(|a| a.contains([20.0, 0.0]) && !a.contains([300.0, 0.0])));
        assert!(session.undo().is_ok());
        assert_eq!(session.agent_area(), None);
        assert!(session.redo().is_ok());
        assert_eq!(session.agent_area(), area);
        session.keep_agent_changes();
        assert_eq!(session.agent_area(), None);

        session.set_agent(true);
        for command in [
            Command::SurfacePaint {
                surface: atlascraft_core::surface::Surface::Mud,
                points: vec![[300.0, 0.0]],
                radius: 4.0,
            },
            Command::StartSet {
                position: [500.0, 0.0],
                yaw: 0.0,
            },
        ] {
            assert!(session.edit(&command).is_ok());
        }
        session.set_agent(false);
        let area = session.agent_area();
        let marks = |at| area.is_some_and(|a| a.contains(at));
        assert!(marks([300.0, 0.0]) && marks([500.0, 0.0]) && !marks([20.0, 0.0]));
    }

    #[test]
    fn one_eraser_drag_takes_water_and_vegetation_and_undoes_at_once() {
        let mut session = Session::new(atlascraft_core::demo::document(64, 3));
        session.use_library(&std::sync::Arc::new(atlascraft_core::Library::builtin(
            None,
        )));
        let river = Command::RiverAdd {
            points: vec![[8.0, 32.0], [56.0, 32.0]],
            width: 6.0,
            depth: 1.0,
        };
        let forest = Command::BrushPaint {
            preset: "forest_mixed".to_owned(),
            points: vec![[32.0, 16.0]],
            radius: 10.0,
            seed: 1,
        };
        assert!(session.edit(&river).is_ok());
        assert!(session.edit(&forest).is_ok());
        let planted = session.document().instance_count();
        assert!(planted > 0);
        let what = Erase {
            ground: false,
            ..Erase::default()
        };
        assert!(
            session
                .begin_erase(Brush::default(), what, [32.0, 40.0])
                .is_ok()
        );
        assert!(session.continue_stroke(vec![[32.0, 8.0]]).is_ok());
        session.end_stroke();
        assert_eq!(session.document().rivers().count(), 0);
        assert!(session.document().instance_count() < planted);
        assert!(session.undo().is_ok());
        assert_eq!(session.document().rivers().count(), 1);
        assert_eq!(session.document().instance_count(), planted);
    }

    #[test]
    fn roads_are_redrawn_after_drawing_undo_and_redo() {
        let mut session = Session::new(atlascraft_core::demo::document(64, 3));
        session.take_stale();
        let road = Command::RoadDraw(atlascraft_core::RoadDraw {
            points: vec![[8.0, 32.0], [56.0, 32.0]],
            forward: 1,
            backward: 1,
            path_width: None,
            level: 0,
            smoothing: None,
            min_radius: 15.0,
            snap: 4.0,
            sidewalk_left: Default::default(),
            sidewalk_right: Default::default(),
        });
        assert!(session.edit(&road).is_ok());
        let drawn = session.take_stale().road_chunks;
        assert!(!drawn.is_empty());
        assert!(session.undo().is_ok());
        assert_eq!(session.take_stale().road_chunks, drawn);
        assert!(session.redo().is_ok());
        assert_eq!(session.take_stale().road_chunks, drawn);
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
