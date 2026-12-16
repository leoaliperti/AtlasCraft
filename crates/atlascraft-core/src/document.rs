//! The map being edited: settings, terrain and history.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::brush::{self, Tail};
use crate::command::{Command, CommandError, Stroke};
use crate::history::{DEFAULT_BUDGET, History, Step};
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, Terrain};

/// Side length of a terrain cell, chosen when the map is created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "f32", into = "f32")]
pub enum CellSize {
    Half,
    #[default]
    One,
    Two,
}

impl From<CellSize> for f32 {
    fn from(size: CellSize) -> Self {
        match size {
            CellSize::Half => 0.5,
            CellSize::One => 1.0,
            CellSize::Two => 2.0,
        }
    }
}

impl TryFrom<f32> for CellSize {
    type Error = &'static str;

    fn try_from(metres: f32) -> Result<Self, Self::Error> {
        [Self::Half, Self::One, Self::Two]
            .into_iter()
            .find(|size| f32::from(*size) == metres)
            .ok_or("the cell size must be 0.5, 1 or 2 metres")
    }
}

/// Choices fixed for the life of a map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub cell_size: CellSize,
}

/// What a command altered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Chunks whose stored samples changed (including chunks created or removed).
    pub chunks: BTreeSet<ChunkKey>,
    /// Chunks whose picture is out of date: a chunk draws the cells whose lowest corner it
    /// holds, and their shape and shading also depend on samples of its neighbours.
    pub remesh: BTreeSet<ChunkKey>,
}

impl Changes {
    /// Notes the difference between two versions of a chunk. Returns false if they are equal.
    fn compare(&mut self, key: ChunkKey, old: Option<&Chunk>, new: Option<&Chunk>) -> bool {
        let bits = |chunk: Option<&Chunk>, i| chunk.and_then(|c| c.get(i)).map(f32::to_bits);
        let mut low = [i32::MAX; 2];
        let mut high = [i32::MIN; 2];
        for i in 0..CHUNK_LEN {
            if bits(old, i) != bits(new, i) {
                let at = [i as i32 % CHUNK_SAMPLES, i as i32 / CHUNK_SAMPLES];
                for axis in 0..2 {
                    low[axis] = low[axis].min(at[axis]);
                    high[axis] = high[axis].max(at[axis]);
                }
            }
        }
        if low[0] > high[0] {
            return false;
        }
        self.chunks.insert(key);
        // A sample shapes or shades the cells from two before it to one after it.
        let span = |axis: usize| {
            (low[axis] - 2).div_euclid(CHUNK_SAMPLES)..=(high[axis] + 1).div_euclid(CHUNK_SAMPLES)
        };
        for dz in span(1) {
            for dx in span(0) {
                self.remesh.insert((key.0 + dx, key.1 + dz));
            }
        }
        true
    }
}

/// A map and its editing state. Only [`Document::execute`] changes it.
#[derive(Clone, Debug)]
pub struct Document {
    settings: Settings,
    terrain: Terrain,
    history: History,
    /// Where the previous command ended, if it was a stroke.
    tail: Option<Tail>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}

impl Document {
    /// An empty map.
    pub fn new(settings: Settings) -> Self {
        Self::from_terrain(settings, Terrain::new(settings.cell_size.into()))
    }

    pub(crate) fn from_terrain(settings: Settings, terrain: Terrain) -> Self {
        Self {
            settings,
            terrain,
            history: History::new(DEFAULT_BUDGET),
            tail: None,
        }
    }

    /// Sets how much memory undo and redo may use and forgets the current history.
    pub fn with_history_budget(mut self, bytes: usize) -> Self {
        self.history = History::new(bytes);
        self
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    pub fn terrain(&self) -> &Terrain {
        &self.terrain
    }

    /// Applies one command and reports what changed. On an error nothing changes.
    pub fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let changes = match command {
            Command::Stroke(stroke) => return self.stroke(stroke),
            Command::BeginGroup => {
                if !self.history.begin_group() {
                    return Err(CommandError::GroupOpen);
                }
                Changes::default()
            }
            Command::EndGroup => {
                if !self.history.end_group() {
                    return Err(CommandError::NoGroup);
                }
                Changes::default()
            }
            Command::RollbackGroup => {
                let step = self.history.take_group().ok_or(CommandError::NoGroup)?;
                self.swap(step).1
            }
            Command::Undo => {
                self.require_no_group()?;
                let step = self.history.pop_undo().ok_or(CommandError::NothingToUndo)?;
                let (inverse, changes) = self.swap(step);
                self.history.push_redo(inverse);
                changes
            }
            Command::Redo => {
                self.require_no_group()?;
                let step = self.history.pop_redo().ok_or(CommandError::NothingToRedo)?;
                let (inverse, changes) = self.swap(step);
                self.history.push_undo(inverse);
                changes
            }
        };
        self.tail = None;
        Ok(changes)
    }

    fn stroke(&mut self, stroke: &Stroke) -> Result<Changes, CommandError> {
        // Painting goes to a copy that shares the untouched chunks, so an error changes nothing.
        let mut painted = self.terrain.clone();
        let mut touched = BTreeSet::new();
        let tail = brush::paint(&mut painted, stroke, self.tail.as_ref(), &mut touched)?;
        let step = touched
            .into_iter()
            .map(|key| (key, painted.chunk(key).filter(|c| !c.is_void()).cloned()))
            .collect();
        let (before, changes) = self.swap(step);
        self.history.record(before);
        self.tail = Some(tail);
        Ok(changes)
    }

    fn require_no_group(&self) -> Result<(), CommandError> {
        match self.history.in_group() {
            true => Err(CommandError::GroupOpen),
            false => Ok(()),
        }
    }

    /// Puts the chunk versions of `step` into the terrain. Returns the versions they replaced,
    /// leaving out chunks that did not differ.
    fn swap(&mut self, step: Step) -> (Step, Changes) {
        let mut replaced = Step::new();
        let mut changes = Changes::default();
        for (key, chunk) in step {
            let old = self.terrain.chunk(key).cloned();
            if changes.compare(key, old.as_deref(), chunk.as_deref()) {
                self.terrain.replace(key, chunk);
                replaced.insert(key, old);
            }
        }
        (replaced, changes)
    }
}
