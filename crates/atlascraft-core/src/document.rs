//! The map being edited: settings, painted terrain, objects and history.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::asset::{Asset, Category, Library, MAX_ASSETS};
use crate::brush::{self, Tail};
use crate::command::{Command, CommandError, Stroke, within};
use crate::history::{DEFAULT_BUDGET, History, Step};
use crate::object::{self, Layer, MAX_COVERED_SAMPLES, MAX_OBJECTS, Object, Placed, Site, Solid};
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, MAX_COORDINATE, Terrain};

/// Most bytes of the models of the assets used on one map.
pub(crate) const MAX_ASSET_BYTES: usize = 128 * 1024 * 1024;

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
    /// Chunks whose painted or effective samples changed (including chunks created or removed).
    pub chunks: BTreeSet<ChunkKey>,
    /// Chunks whose picture is out of date: a chunk draws the cells whose lowest corner it
    /// holds, and their shape and shading also depend on samples of its neighbours.
    pub remesh: BTreeSet<ChunkKey>,
    /// Objects that were added, altered, removed or came to stand at another height.
    pub objects: BTreeSet<u64>,
}

impl Changes {
    /// Whether the map is the same as before.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty() && self.objects.is_empty()
    }

    /// Notes the difference between two versions of a chunk. Returns false if they are equal.
    fn compare(&mut self, key: ChunkKey, old: Option<&Chunk>, new: Option<&Chunk>) -> bool {
        let Some((low, high)) = differing(old, new) else {
            return false;
        };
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

/// The chunks a site's layer reaches.
fn layer_chunks(site: &Site) -> impl Iterator<Item = ChunkKey> + '_ {
    site.layer.iter().flat_map(|l| l.rect.chunks())
}

/// The lowest and highest local position of the samples that differ, if any.
fn differing(old: Option<&Chunk>, new: Option<&Chunk>) -> Option<([i32; 2], [i32; 2])> {
    if let (Some(old), Some(new)) = (old, new)
        && std::ptr::eq(old, new)
    {
        return None;
    }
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
    (low[0] <= high[0]).then_some((low, high))
}

/// What a command would do, without doing it: the ghost of a drag.
#[derive(Clone, Debug)]
pub struct Preview {
    /// The effective terrain as it would be.
    pub terrain: Terrain,
    /// How that terrain differs from the current one.
    pub changes: Changes,
    /// The object as it would stand; `None` if it would be gone.
    pub object: Option<Placed>,
}

/// A map and its editing state. Only [`Document::execute`] changes it.
#[derive(Clone, Debug)]
pub struct Document {
    settings: Settings,
    /// The hand-painted ground.
    base: Terrain,
    /// The ground with the objects' layers over it, sharing the untouched chunks with `base`.
    effective: Terrain,
    objects: BTreeMap<u64, Arc<Object>>,
    /// Derived from `base` and `objects`.
    sites: BTreeMap<u64, Site>,
    next_id: u64,
    library: Arc<Library>,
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
            effective: terrain.clone(),
            base: terrain,
            objects: BTreeMap::new(),
            sites: BTreeMap::new(),
            next_id: 1,
            library: Arc::default(),
            history: History::new(DEFAULT_BUDGET),
            tail: None,
        }
    }

    /// A loaded map. Returns `None` if the objects exceed what a map may hold.
    pub(crate) fn from_parts(
        settings: Settings,
        terrain: Terrain,
        objects: Vec<Object>,
        next_id: u64,
    ) -> Option<Self> {
        let mut document = Self::from_terrain(settings, terrain);
        // Checked first: working out too many objects would take very long.
        if !document.fits(objects.iter()) {
            return None;
        }
        let mut step = Step::default();
        for object in objects {
            step.objects.insert(object.id, Some(Arc::new(object)));
        }
        document.next_id = next_id;
        document.swap(step);
        Some(document)
    }

    /// Sets how much memory undo and redo may use and forgets the current history.
    pub fn with_history_budget(mut self, bytes: usize) -> Self {
        self.history = History::new(bytes);
        self
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// The effective ground, as it is seen, picked and walked on.
    pub fn terrain(&self) -> &Terrain {
        &self.effective
    }

    /// The hand-painted ground, without what the objects do to it.
    pub fn base_terrain(&self) -> &Terrain {
        &self.base
    }

    /// The assets that new objects can be made of. Placed objects keep their own assets.
    pub fn set_library(&mut self, library: Arc<Library>) {
        self.library = library;
    }

    pub fn library(&self) -> &Arc<Library> {
        &self.library
    }

    /// The objects in the order of their ids.
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.values().map(|o| &**o)
    }

    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_id
    }

    /// An object with its heights.
    pub fn placed(&self, id: u64) -> Option<Placed> {
        let object = self.objects.get(&id)?;
        Some(self.sites.get(&id)?.placed(object, &self.effective))
    }

    /// Every object with its heights, in the order of the ids.
    pub fn placements(&self) -> impl Iterator<Item = Placed> {
        self.objects
            .values()
            .zip(self.sites.values())
            .map(|(object, site)| site.placed(object, &self.effective))
    }

    /// What is solid of the objects, for collisions.
    pub fn solids(&self) -> Vec<Solid> {
        let mut solids = Vec::new();
        for placed in self.placements() {
            object::solids(&placed, &mut solids);
        }
        solids
    }

    /// The asset `id` as this map would use it: the version of the objects that have it
    /// already, else the library's.
    pub fn asset(&self, id: &str) -> Option<&Arc<Asset>> {
        self.objects
            .values()
            .flat_map(|o| std::iter::once(&o.asset).chain(&o.foundation))
            .find(|a| a.id() == id)
            .or_else(|| self.library.get(id))
    }

    /// Applies one command and reports what changed. On an error nothing changes.
    pub fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let changes = match command {
            Command::Stroke(stroke) => return self.stroke(stroke),
            Command::ObjectPlace { .. }
            | Command::ObjectMove { .. }
            | Command::ObjectRotate { .. }
            | Command::ObjectDelete { .. } => {
                let (id, object) = self.plan(command)?;
                let mut step = Step::default();
                step.objects.insert(id, object);
                let (before, changes) = self.swap(step);
                self.history.record(before);
                self.next_id = self.next_id.max(id + 1);
                changes
            }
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

    /// What an object command would do, for the ghost shown while dragging. Refuses what
    /// [`Document::execute`] would refuse, and any other kind of command.
    pub fn preview(&self, command: &Command) -> Result<Preview, CommandError> {
        let (id, object) = self.plan(command)?;
        let site = object.as_ref().map(|o| object::site(&self.base, o));
        let mut dirty = BTreeSet::new();
        for layer in [self.sites.get(&id), site.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|s| s.layer.as_ref())
        {
            dirty.extend(layer.rect.chunks());
        }
        let mut layers: Vec<&Layer> = Vec::new();
        for (other, existing) in &self.sites {
            if *other != id {
                layers.extend(&existing.layer);
            } else {
                layers.extend(site.as_ref().and_then(|s| s.layer.as_ref()));
            }
        }
        if !self.sites.contains_key(&id) {
            layers.extend(site.as_ref().and_then(|s| s.layer.as_ref()));
        }
        let mut terrain = self.effective.clone();
        let mut changes = Changes::default();
        for key in dirty {
            let chunk = object::compose(&self.base, key, &layers);
            let old = self.effective.chunk(key).map(|c| &**c);
            if changes.compare(key, old, chunk.as_deref()) {
                terrain.replace(key, chunk);
            }
        }
        changes.objects.insert(id);
        let object = object
            .zip(site)
            .map(|(object, site)| site.placed(&object, &terrain));
        Ok(Preview {
            terrain,
            changes,
            object,
        })
    }

    /// The object an object command leaves behind under its id, after every check.
    fn plan(&self, command: &Command) -> Result<(u64, Option<Arc<Object>>), CommandError> {
        let existing = |id: u64| {
            self.objects
                .get(&id)
                .map(|o| Object::clone(o))
                .ok_or(CommandError::UnknownObject(id))
        };
        let position = |p: [f64; 2]| {
            for value in p {
                within("position", value, -MAX_COORDINATE, MAX_COORDINATE)?;
            }
            Ok::<_, CommandError>(p)
        };
        let turn = |yaw: f64| {
            within("yaw", yaw, -1e6, 1e6)?;
            let yaw = yaw.rem_euclid(360.0);
            // A tiny negative angle rounds up to a full turn.
            Ok::<_, CommandError>(if yaw < 360.0 { yaw } else { 0.0 })
        };
        let object = match command {
            Command::ObjectPlace {
                asset,
                position: at,
                yaw,
                adapt_terrain,
            } => {
                let unknown = || CommandError::UnknownAsset(asset.clone());
                let asset = Arc::clone(self.asset(asset).ok_or_else(unknown)?);
                if asset.info().category == Category::Foundations {
                    return Err(CommandError::FoundationAlone(asset.id().to_owned()));
                }
                let foundation = match &asset.info().foundation {
                    None => None,
                    Some(id) => Some(Arc::clone(
                        self.asset(id)
                            .filter(|a| a.info().category == Category::Foundations)
                            .ok_or_else(|| CommandError::MissingFoundation(id.clone()))?,
                    )),
                };
                Object {
                    id: self.next_id,
                    asset,
                    foundation,
                    position: position(*at)?,
                    yaw: turn(*yaw)?,
                    adapt_terrain: *adapt_terrain,
                }
            }
            Command::ObjectMove {
                id,
                position: at,
                yaw,
            } => {
                let mut object = existing(*id)?;
                object.position = position(*at)?;
                if let Some(yaw) = yaw {
                    object.yaw = turn(*yaw)?;
                }
                object
            }
            Command::ObjectRotate { id, yaw } => Object {
                yaw: turn(*yaw)?,
                ..existing(*id)?
            },
            Command::ObjectDelete { id } => {
                existing(*id)?;
                return Ok((*id, None));
            }
            _ => return Err(CommandError::OutOfRange("command")),
        };
        let others = self.objects().filter(|o| o.id != object.id);
        if !self.fits(others.chain(std::iter::once(&object))) {
            return Err(CommandError::TooManyObjects);
        }
        Ok((object.id, Some(Arc::new(object))))
    }

    /// Whether these objects are within the limits of one map.
    fn fits<'a>(&self, objects: impl Iterator<Item = &'a Object>) -> bool {
        let cell = self.base.cell_size();
        let (mut count, mut samples) = (0usize, 0u64);
        let mut assets = BTreeMap::new();
        for object in objects {
            count += 1;
            samples = samples.saturating_add(object::cost(cell, object));
            for asset in std::iter::once(&object.asset).chain(&object.foundation) {
                assets.insert(asset.id(), asset.model().len());
            }
        }
        count <= MAX_OBJECTS
            && samples <= MAX_COVERED_SAMPLES
            && assets.len() <= MAX_ASSETS
            && assets.values().sum::<usize>() <= MAX_ASSET_BYTES
    }

    fn stroke(&mut self, stroke: &Stroke) -> Result<Changes, CommandError> {
        // Painting goes to a copy that shares the untouched chunks, so an error changes nothing.
        let mut painted = self.base.clone();
        let mut touched = BTreeSet::new();
        let tail = brush::paint(
            &mut painted,
            stroke,
            self.tail.as_ref(),
            &mut touched,
            &self.effective,
        )?;
        let chunks = touched
            .into_iter()
            .map(|key| (key, painted.chunk(key).filter(|c| !c.is_void()).cloned()))
            .collect();
        let step = Step {
            chunks,
            ..Step::default()
        };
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

    /// Puts the chunk and object versions of `step` into the map and brings the effective terrain
    /// up to date. Returns the versions they replaced, leaving out what did not differ.
    fn swap(&mut self, step: Step) -> (Step, Changes) {
        let mut replaced = Step::default();
        let mut changes = Changes::default();
        // Effective chunks that may be out of date.
        let mut dirty = BTreeSet::new();
        let mut painted = BTreeSet::new();
        for (key, chunk) in step.chunks {
            let old = self.base.chunk(key).cloned();
            if differing(old.as_deref(), chunk.as_deref()).is_some() {
                self.base.replace(key, chunk);
                replaced.chunks.insert(key, old);
                painted.insert(key);
            }
        }
        dirty.extend(painted.iter().copied());
        changes.chunks.extend(painted.iter().copied());

        for (id, object) in step.objects {
            let old = self.objects.get(&id).cloned();
            if old == object {
                continue;
            }
            if let Some(site) = self.sites.remove(&id) {
                dirty.extend(layer_chunks(&site));
            }
            match object {
                Some(object) => {
                    let site = object::site(&self.base, &object);
                    dirty.extend(layer_chunks(&site));
                    self.sites.insert(id, site);
                    self.objects.insert(id, object);
                }
                None => {
                    self.objects.remove(&id);
                }
            }
            replaced.objects.insert(id, old);
            changes.objects.insert(id);
        }
        // Painting under an object moves it and reshapes what it does to the ground.
        if !painted.is_empty() {
            for (id, site) in &mut self.sites {
                if !site.reads.chunks().any(|key| painted.contains(&key)) {
                    continue;
                }
                let Some(object) = self.objects.get(id) else {
                    continue;
                };
                let new = object::site(&self.base, object);
                if new != *site {
                    dirty.extend(layer_chunks(site));
                    dirty.extend(layer_chunks(&new));
                    *site = new;
                    changes.objects.insert(*id);
                }
            }
        }

        let layers: Vec<&Layer> = self
            .sites
            .values()
            .filter_map(|s| s.layer.as_ref())
            .collect();
        for key in dirty {
            let chunk = object::compose(&self.base, key, &layers);
            let old = self.effective.chunk(key).cloned();
            if changes.compare(key, old.as_deref(), chunk.as_deref()) {
                self.effective.replace(key, chunk);
            } else if let Some(chunk) = chunk {
                // Equal samples; keep sharing with the base where possible.
                self.effective.replace(key, Some(chunk));
            }
        }
        // Objects that rest on the ground move with it.
        let cell = f64::from(self.base.cell_size());
        let resting = self.objects.values().zip(self.sites.values());
        for (object, _) in resting.filter(|(_, site)| site.rests()) {
            let chunk = object
                .position
                .map(|p| ((p / cell).floor() as i32).div_euclid(CHUNK_SAMPLES));
            if changes.chunks.contains(&(chunk[0], chunk[1])) {
                changes.objects.insert(object.id);
            }
        }
        (replaced, changes)
    }
}
