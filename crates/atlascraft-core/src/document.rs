//! The map being edited: settings, painted terrain, objects and history.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::asset::{Asset, Category, Library, MAX_ASSETS};
use crate::brush::{self, Tail};
use crate::command::{Command, CommandError, Stroke, within};
use crate::history::{DEFAULT_BUDGET, History, Step};
use crate::object::{self, Layer, MAX_COVERED_SAMPLES, MAX_OBJECTS, Object, Placed, Site, Solid};
use crate::scatter::{self, Cells, Kind, PaintReport, Preset};
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, MAX_COORDINATE, Terrain};
use crate::water::{self, Bed, Fill, Lake, River};

mod plan;
mod scattering;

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
    /// Rivers, lakes or the water surface changed.
    pub water: bool,
    /// Painted instances were added or removed.
    pub instances: bool,
    /// Brush presets were saved or deleted.
    pub presets: bool,
    /// What a paint command did; on its own it is no change.
    pub painted: Option<PaintReport>,
}

impl Changes {
    /// Whether the map is the same as before.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
            && self.objects.is_empty()
            && !self.water
            && !self.instances
            && !self.presets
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
    /// The painted ground with the river beds cut into it.
    carved: Terrain,
    /// `carved` with the objects' layers over it. Both share untouched chunks with `base`.
    effective: Terrain,
    /// Height of river and lake water per sample, derived.
    water: Terrain,
    rivers: BTreeMap<u64, Arc<River>>,
    beds: BTreeMap<u64, Arc<Bed>>,
    lakes: BTreeMap<u64, Arc<Lake>>,
    fills: BTreeMap<u64, Arc<Fill>>,
    presets: BTreeMap<String, Arc<Preset>>,
    /// What instances share; only ever appended to.
    kinds: Vec<Arc<Kind>>,
    /// Instances of each kind.
    counts: Vec<usize>,
    scatter: Cells,
    objects: BTreeMap<u64, Arc<Object>>,
    /// Derived from `carved` and `objects`.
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
            carved: terrain.clone(),
            effective: terrain.clone(),
            water: Terrain::new(settings.cell_size.into()),
            base: terrain,
            rivers: BTreeMap::new(),
            beds: BTreeMap::new(),
            lakes: BTreeMap::new(),
            fills: BTreeMap::new(),
            presets: BTreeMap::new(),
            kinds: Vec::new(),
            counts: Vec::new(),
            scatter: BTreeMap::new(),
            objects: BTreeMap::new(),
            sites: BTreeMap::new(),
            next_id: 1,
            library: Arc::default(),
            history: History::new(DEFAULT_BUDGET),
            tail: None,
        }
    }

    /// A loaded map. Returns `None` if its contents exceed what a map may hold.
    pub(crate) fn from_parts(settings: Settings, terrain: Terrain, parts: Parts) -> Option<Self> {
        let mut document = Self::from_terrain(settings, terrain);
        // Checked first: working out too much would take very long.
        let assets = parts.kinds.iter().map(|k| &k.asset);
        let cell = document.base.cell_size();
        let instances: usize = parts.scatter.values().map(|list| list.len()).sum();
        if !document.fits(parts.objects.iter(), assets)
            || !water::rivers_fit(cell, parts.rivers.iter())
            || parts.lakes.len() > water::MAX_LAKES
            || parts.presets.len() > scatter::MAX_PRESETS
            || instances > scatter::MAX_SCATTERED
        {
            return None;
        }
        let mut step = Step::default();
        for object in parts.objects {
            step.objects.insert(object.id, Some(Arc::new(object)));
        }
        for river in parts.rivers {
            step.rivers.insert(river.id, Some(Arc::new(river)));
        }
        for lake in parts.lakes {
            step.lakes.insert(lake.id, Some(Arc::new(lake)));
        }
        for preset in parts.presets {
            step.presets
                .insert(preset.name.clone(), Some(Arc::new(preset)));
        }
        for (key, list) in parts.scatter {
            step.scatter.insert(key, Some(Arc::new(list)));
        }
        document.counts = vec![0; parts.kinds.len()];
        document.kinds = parts.kinds.into_iter().map(Arc::new).collect();
        document.next_id = parts.next_id;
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

    /// Height of the water of rivers and lakes: a cell has water if its four samples do, and it
    /// shows where it is above the ground. The sea is not part of this.
    pub fn water(&self) -> &Terrain {
        &self.water
    }

    /// The water surface as quads, for drawing and export.
    pub fn water_quads(&self) -> Vec<water::Quad> {
        water::quads(&self.water, &self.effective)
    }

    /// The rivers in the order of their ids.
    pub fn rivers(&self) -> impl Iterator<Item = &River> {
        self.rivers.values().map(|r| &**r)
    }

    /// The water surface along a river, from the source to the mouth.
    pub fn river_profile(&self, id: u64) -> Option<&[water::Station]> {
        self.beds.get(&id).map(|bed| bed.profile.as_slice())
    }

    /// The lakes in the order of their ids.
    pub fn lakes(&self) -> impl Iterator<Item = &Lake> {
        self.lakes.values().map(|l| &**l)
    }

    /// Why a lake holds no water, as the ground is now.
    pub fn lake_problem(&self, id: u64) -> Option<&water::LakeProblem> {
        self.fills.get(&id)?.problem.as_ref()
    }

    /// Area of the flooded ground of a lake in square metres.
    pub fn lake_area(&self, id: u64) -> f64 {
        let cell = f64::from(self.base.cell_size());
        self.fills
            .get(&id)
            .map_or(0.0, |fill| fill.flooded as f64 * cell * cell)
    }

    /// The hand-painted ground, without what rivers and objects do to it.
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
        self.instance_solids(&mut solids);
        solids
    }

    /// The asset `id` as this map would use it: the version of the objects that have it
    /// already, else the library's.
    pub fn asset(&self, id: &str) -> Option<&Arc<Asset>> {
        self.objects
            .values()
            .flat_map(|o| std::iter::once(&o.asset).chain(&o.foundation))
            .find(|a| a.id() == id)
            .or_else(|| {
                self.live_kinds()
                    .map(|kind| &kind.asset)
                    .find(|a| a.id() == id)
            })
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
                let changes = self.commit(step);
                self.next_id = self.next_id.max(id + 1);
                changes
            }
            Command::RiverAdd { .. }
            | Command::RiverDelete { .. }
            | Command::LakeAdd { .. }
            | Command::LakeDelete { .. }
            | Command::BrushPresetCreate(_)
            | Command::BrushPresetDelete { .. }
            | Command::ScatterErase { .. } => self.edit(command)?,
            Command::BrushPaint {
                preset,
                points,
                radius,
                seed,
            } => self.paint(preset, points, *radius, *seed)?,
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
        let site = object.as_ref().map(|o| object::site(&self.carved, o));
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
            let chunk = object::compose(&self.carved, key, &layers);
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
                    preset: None,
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
        let painted = self.live_kinds().map(|k| &k.asset);
        if !self.fits(others.chain(std::iter::once(&object)), painted) {
            return Err(CommandError::TooManyObjects);
        }
        Ok((object.id, Some(Arc::new(object))))
    }

    /// Records a change and applies it.
    fn commit(&mut self, step: Step) -> Changes {
        let (before, changes) = self.swap(step);
        self.history.record(before);
        changes
    }

    /// Whether these objects, and the assets of the instances beside them, are within the limits
    /// of one map.
    fn fits<'a>(
        &self,
        objects: impl Iterator<Item = &'a Object>,
        painted: impl Iterator<Item = &'a Arc<Asset>>,
    ) -> bool {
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
        for asset in painted {
            assets.insert(asset.id(), asset.model().len());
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

    /// Puts the versions of `step` into the map and brings everything derived up to date.
    /// Returns the versions they replaced, leaving out what did not differ.
    fn swap(&mut self, step: Step) -> (Step, Changes) {
        let mut replaced = Step::default();
        let mut changes = Changes::default();
        let mut painted = BTreeSet::new();
        for (key, chunk) in step.chunks {
            let old = self.base.chunk(key).cloned();
            if differing(old.as_deref(), chunk.as_deref()).is_some() {
                self.base.replace(key, chunk);
                replaced.chunks.insert(key, old);
                painted.insert(key);
            }
        }
        changes.chunks.extend(painted.iter().copied());

        for (name, preset) in step.presets {
            let old = self.presets.get(&name).cloned();
            if old == preset {
                continue;
            }
            match preset {
                Some(preset) => self.presets.insert(name.clone(), preset),
                None => self.presets.remove(&name),
            };
            replaced.presets.insert(name, old);
            changes.presets = true;
        }

        for (key, list) in step.scatter {
            let old = self.scatter.get(&key).cloned();
            if old == list {
                continue;
            }
            let tally = |counts: &mut Vec<usize>, list: &[scatter::Stored], add: bool| {
                for instance in list {
                    if let Some(count) = counts.get_mut(usize::from(instance.kind)) {
                        *count = if add { *count + 1 } else { *count - 1 };
                    }
                }
            };
            if let Some(old) = &old {
                tally(&mut self.counts, old, false);
            }
            match list {
                Some(list) => {
                    tally(&mut self.counts, &list, true);
                    self.scatter.insert(key, list);
                }
                None => {
                    self.scatter.remove(&key);
                }
            }
            replaced.scatter.insert(key, old);
            changes.instances = true;
        }

        // River beds come first: they decide the ground that lakes and objects stand on.
        let mut carve = painted.clone();
        let mut wet = BTreeSet::new();
        let mut shaped = BTreeSet::new();
        for (id, river) in step.rivers {
            let old = self.rivers.get(&id).cloned();
            if old == river {
                continue;
            }
            if let Some(bed) = self.beds.remove(&id) {
                carve.extend(bed.chunks.keys().copied());
                wet.extend(bed.chunks.keys().copied());
            }
            match river {
                Some(river) => {
                    let bed = water::bed(&self.base, &river);
                    carve.extend(bed.chunks.keys().copied());
                    wet.extend(bed.chunks.keys().copied());
                    self.beds.insert(id, Arc::new(bed));
                    self.rivers.insert(id, river);
                    shaped.insert(id);
                }
                None => {
                    self.rivers.remove(&id);
                }
            }
            replaced.rivers.insert(id, old);
            changes.water = true;
        }
        for (id, bed) in &mut self.beds {
            let stale = !shaped.contains(id) && !bed.reads.is_disjoint(&painted);
            if let Some(river) = self.rivers.get(id).filter(|_| stale) {
                carve.extend(bed.chunks.keys().copied());
                wet.extend(bed.chunks.keys().copied());
                *bed = Arc::new(water::bed(&self.base, river));
                carve.extend(bed.chunks.keys().copied());
                wet.extend(bed.chunks.keys().copied());
            }
        }
        // Chunks whose ground under the objects changed.
        let mut ground = BTreeSet::new();
        for &key in &carve {
            let chunk = water::carve(&self.base, key, self.beds.values());
            let old = self.carved.chunk(key).cloned();
            if differing(old.as_deref(), chunk.as_deref()).is_some() {
                ground.insert(key);
            }
            self.carved.replace(key, chunk);
        }
        wet.extend(ground.iter().copied());

        let mut filled = BTreeSet::new();
        for (id, lake) in step.lakes {
            let old = self.lakes.get(&id).cloned();
            if old == lake {
                continue;
            }
            if let Some(fill) = self.fills.remove(&id) {
                wet.extend(fill.water.keys().copied());
            }
            match lake {
                Some(lake) => {
                    let fill = water::fill(&self.carved, &lake);
                    wet.extend(fill.water.keys().copied());
                    self.fills.insert(id, Arc::new(fill));
                    self.lakes.insert(id, lake);
                    filled.insert(id);
                }
                None => {
                    self.lakes.remove(&id);
                }
            }
            replaced.lakes.insert(id, old);
            changes.water = true;
        }
        for (id, fill) in &mut self.fills {
            let stale = !filled.contains(id) && !fill.reads.is_disjoint(&ground);
            if let Some(lake) = self.lakes.get(id).filter(|_| stale) {
                wet.extend(fill.water.keys().copied());
                *fill = Arc::new(water::fill(&self.carved, lake));
                wet.extend(fill.water.keys().copied());
            }
        }
        for key in wet {
            let bodies = self
                .beds
                .values()
                .filter_map(|bed| bed.chunks.get(&key).map(|c| &c.1))
                .chain(self.fills.values().filter_map(|f| f.water.get(&key)));
            let chunk = water::surface(&self.carved, key, bodies);
            let old = self.water.chunk(key).cloned();
            if differing(old.as_deref(), chunk.as_deref()).is_some() {
                self.water.replace(key, chunk);
                changes.water = true;
                // Water is drawn with the chunk it belongs to and reaches into the one before.
                for dz in -1..=0 {
                    for dx in -1..=0 {
                        changes.remesh.insert((key.0 + dx, key.1 + dz));
                    }
                }
            }
        }

        // Effective chunks that may be out of date.
        let mut dirty = ground.clone();
        dirty.extend(painted.iter().copied());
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
                    let site = object::site(&self.carved, &object);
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
        if !ground.is_empty() {
            for (id, site) in &mut self.sites {
                if !site.reads.chunks().any(|key| ground.contains(&key)) {
                    continue;
                }
                let Some(object) = self.objects.get(id) else {
                    continue;
                };
                let new = object::site(&self.carved, object);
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
            let chunk = object::compose(&self.carved, key, &layers);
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

/// Everything of a project besides its settings and painted ground.
#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) objects: Vec<Object>,
    pub(crate) rivers: Vec<River>,
    pub(crate) lakes: Vec<Lake>,
    pub(crate) presets: Vec<Preset>,
    pub(crate) kinds: Vec<Kind>,
    pub(crate) scatter: BTreeMap<(i32, i32), Vec<scatter::Stored>>,
    pub(crate) next_id: u64,
}
