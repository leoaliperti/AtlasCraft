//! The map being edited: settings, painted terrain, objects and history.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use atlascraft_roads::graph::Network;
use atlascraft_roads::mesh::Meshes;
use atlascraft_roads::scene::RoadGeometry;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, Category, Library, MAX_ASSETS};
use crate::brush::{self, Tail};
use crate::command::{Command, CommandError, Stroke, within};
use crate::history::{DEFAULT_BUDGET, History, Step};
use crate::object::{self, Layer, MAX_COVERED_SAMPLES, MAX_OBJECTS, Object, Placed, Site, Solid};
use crate::places::Places;
use crate::roads::{self, RoadWarning};
use crate::scatter::{self, Cells, Kind, PaintReport, Preset};
use crate::surface::{SurfaceChunk, Surfaces};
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
    /// Squares of [`scatter::SQUARE_SIZE`] metres whose instances may show differently, besides
    /// those over changed chunks: instances were added or removed, or an object came or went.
    pub squares: BTreeSet<(i32, i32)>,
    /// Brush presets were saved or deleted.
    pub presets: bool,
    /// What a paint command did; on its own it is no change.
    pub painted: Option<PaintReport>,
    /// The road network or its geometry changed.
    pub roads: bool,
    /// Chunks whose road meshes changed, see [`Document::road_chunk_mesh`].
    pub road_chunks: BTreeSet<ChunkKey>,
    /// Painted surfaces changed. What shows them is in `remesh` and `road_chunks`.
    pub surfaces: bool,
    /// The start, the bounds or a zone changed.
    pub places: bool,
    /// The zone the command made.
    pub new_zone: Option<u64>,
    /// Road segments the command made.
    pub new_segments: Vec<u32>,
    /// Road nodes the command made.
    pub new_nodes: Vec<u32>,
}

impl Changes {
    /// Whether the map is the same as before.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
            && self.objects.is_empty()
            && !self.water
            && !self.instances
            && !self.presets
            && !self.roads
            && !self.surfaces
            && !self.places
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

/// A yaw brought to `0..360` degrees.
fn turn(yaw: f64) -> Result<f64, CommandError> {
    within("yaw", yaw, -1e6, 1e6)?;
    let yaw = yaw.rem_euclid(360.0);
    // A tiny negative angle rounds up to a full turn.
    Ok(if yaw < 360.0 { yaw } else { 0.0 })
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
    /// For a road command, the meshes of the whole network as it would be.
    pub road_meshes: Option<Meshes>,
    /// For a road command, the network as it would be.
    pub road_network: Option<Network>,
    /// For a road command, what would not be as asked.
    pub road_warnings: Vec<RoadWarning>,
}

/// A map and its editing state. Only [`Document::execute`] changes it.
#[derive(Clone, Debug)]
pub struct Document {
    settings: Settings,
    /// The hand-painted ground.
    base: Terrain,
    /// The painted ground with the river beds cut into it.
    carved: Terrain,
    /// `carved` with the road earthworks.
    graded: Terrain,
    /// The road bed per chunk, which objects leave alone.
    road_bed: BTreeMap<ChunkKey, roads::Bed>,
    network: Arc<Network>,
    /// Derived from `network`, `carved` and `water`.
    roads: Arc<roads::Layer>,
    /// The layer built to check the road command being applied, kept to not build it twice.
    prepared: Option<Arc<roads::Layer>>,
    surfaces: Surfaces,
    places: Arc<Places>,
    /// `graded` with the objects' layers over it. All share untouched chunks with `base`.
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
    /// Derived from `graded` and `objects`.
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
            graded: terrain.clone(),
            road_bed: BTreeMap::new(),
            network: Arc::default(),
            roads: Arc::default(),
            prepared: None,
            surfaces: Surfaces::new(settings.cell_size.into()),
            places: Arc::default(),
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
        step.roads = Some(Arc::new(parts.roads));
        for (key, chunk) in parts.surfaces {
            step.surfaces.insert(key, Some(Arc::new(chunk)));
        }
        step.places = Some(Arc::new(parts.places));
        // A network that cannot be built must not load as a map without roads.
        let network = step.roads.as_deref()?;
        roads::build(network, &document.base, &document.water).ok()?;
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

    /// The quads of [`Document::water_quads`] that belong to one chunk.
    pub fn chunk_water_quads(&self, key: ChunkKey) -> Vec<water::Quad> {
        let mut quads = Vec::new();
        water::chunk_quads(&self.water, &self.effective, key, &mut quads);
        quads
    }

    /// The ids of the rivers and of the lakes that a round brush moved along `points` touches.
    pub fn water_near(&self, points: &[[f64; 2]], radius: f64) -> (Vec<u64>, Vec<u64>) {
        let segments: Vec<_> = scatter::segments(points).collect();
        let near = |p: [f64; 2], reach: f64| {
            segments
                .iter()
                .any(|&(a, b)| water::to_segment(p, a, b).0 <= reach)
        };
        let rivers = self.rivers().filter(|river| {
            let reach = radius + river.width / 2.0;
            // Both ways round, so that a brush between two far points of the river counts.
            let along = river.points.windows(2).any(|w| match w {
                &[a, b] => points
                    .iter()
                    .any(|&p| water::to_segment(p, a, b).0 <= reach),
                _ => false,
            });
            along || river.points.iter().any(|&p| near(p, reach))
        });
        let cell = f64::from(self.base.cell_size());
        let lakes = self.lakes.keys().filter(|id| {
            let Some(fill) = self.fills.get(id) else {
                return false;
            };
            segments.iter().any(|&(a, b)| {
                let range = |axis: usize| {
                    let (low, high) = (a[axis].min(b[axis]), a[axis].max(b[axis]));
                    ((low - radius) / cell).ceil() as i32..=((high + radius) / cell).floor() as i32
                };
                range(1).any(|iz| {
                    range(0).any(|ix| {
                        let (key, index) = crate::terrain::locate(ix, iz);
                        let wet = fill.water.get(&key).is_some_and(|c| c.get(index).is_some());
                        let at = [f64::from(ix) * cell, f64::from(iz) * cell];
                        // The water layer reaches one sample into the shore; only what shows
                        // counts.
                        wet && water::to_segment(at, a, b).0 <= radius
                            && self
                                .water
                                .sample(ix, iz)
                                .zip(self.effective.sample(ix, iz))
                                .is_some_and(|(level, ground)| level > ground)
                    })
                })
            })
        });
        (rivers.map(|r| r.id).collect(), lakes.copied().collect())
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
        roads::solids(&self.roads.geometry, &mut solids);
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

    /// The road graph. Change it with the road commands.
    pub fn road_network(&self) -> &Network {
        &self.network
    }

    /// Heights, meshes and junction layouts derived from the road graph.
    pub fn road_geometry(&self) -> &RoadGeometry {
        &self.roads.geometry
    }

    /// What about the roads is not as asked, such as a slope over the limit.
    pub fn road_warnings(&self) -> &[RoadWarning] {
        &self.roads.warnings
    }

    /// The centre lines of the roads and paths with their heights, joined across junctions.
    pub fn road_lines(&self) -> Vec<atlascraft_roads::lines::Line> {
        atlascraft_roads::lines::lines(&self.network, &self.roads.geometry.profile)
    }

    /// What is painted over the ground and the roads.
    pub fn surfaces(&self) -> &Surfaces {
        &self.surfaces
    }

    /// The start, the bounds and the zones.
    pub fn places(&self) -> &Places {
        &self.places
    }

    /// The road meshes, split by the chunk each triangle's centre lies in.
    pub fn road_chunks(&self) -> impl Iterator<Item = (ChunkKey, &Meshes)> {
        self.roads
            .meshes
            .iter()
            .map(|(&key, meshes)| (key, &**meshes))
    }

    /// The road meshes of one chunk, if it has any.
    pub fn road_chunk_mesh(&self, key: ChunkKey) -> Option<&Meshes> {
        self.roads.meshes.get(&key).map(|meshes| &**meshes)
    }

    /// Whether a road surface comes within `margin` metres of a position, bridges included.
    pub fn on_road(&self, position: [f64; 2], margin: f64) -> bool {
        self.roads.surface.near(position, margin)
    }

    /// Applies one command and reports what changed. On an error nothing changes.
    pub fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let changes = match command {
            Command::Stroke(stroke) => return self.stroke(stroke),
            road if roads::is_road(road) => {
                let (network, created) = roads::edit(&self.network, road)?;
                // Refused before anything changes if it cannot be built.
                let layer = roads::build(&network, &self.carved, &self.water)?;
                self.prepared = Some(Arc::new(layer));
                let step = Step {
                    roads: Some(Arc::new(network)),
                    ..Step::default()
                };
                let mut changes = self.commit(step);
                changes.new_segments = created.segments;
                changes.new_nodes = created.nodes;
                changes
            }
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
            | Command::ScatterErase { .. }
            | Command::SurfacePaint { .. }
            | Command::SurfaceErase { .. } => self.edit(command)?,
            Command::StartSet { .. }
            | Command::StartRemove
            | Command::BoundsSet { .. }
            | Command::BoundsRemove
            | Command::ZoneAdd { .. }
            | Command::ZoneSet { .. }
            | Command::ZoneDelete { .. } => self.edit_places(command)?,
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
            // Handled by the guard above.
            _ => return Err(CommandError::OutOfRange("command")),
        };
        self.tail = None;
        Ok(changes)
    }

    /// What a road command would do, for the line being drawn.
    fn preview_roads(&self, command: &Command) -> Result<Preview, CommandError> {
        let (network, created) = roads::edit(&self.network, command)?;
        let layer = roads::build(&network, &self.carved, &self.water)?;
        let layers: Vec<&Layer> = self
            .sites
            .values()
            .filter_map(|s| s.layer.as_ref())
            .collect();
        let mut terrain = self.effective.clone();
        let mut changes = Changes {
            roads: true,
            new_segments: created.segments,
            new_nodes: created.nodes,
            ..Changes::default()
        };
        for key in roads::changed_chunks(&self.roads, &layer) {
            let (graded, bed) = roads::grade(&layer, &self.carved, &self.water, key);
            let mut ground = self.graded.clone();
            ground.replace(key, graded);
            let chunk = object::compose(&ground, key, &layers, bed.as_deref().map(Vec::as_slice));
            let old = self.effective.chunk(key).map(|c| &**c);
            if changes.compare(key, old, chunk.as_deref()) {
                terrain.replace(key, chunk);
            }
        }
        let mut meshes = Meshes::default();
        meshes.0.clone_from(&layer.geometry.meshes.0);
        Ok(Preview {
            terrain,
            changes,
            object: None,
            road_meshes: Some(meshes),
            road_network: Some(network),
            road_warnings: layer.warnings,
        })
    }

    /// What an object or road command would do, for the ghost shown while dragging or drawing.
    /// Refuses what [`Document::execute`] would refuse, and any other kind of command.
    pub fn preview(&self, command: &Command) -> Result<Preview, CommandError> {
        if roads::is_road(command) {
            return self.preview_roads(command);
        }
        let (id, object) = self.plan(command)?;
        let site = object.as_ref().map(|o| object::site(&self.graded, o));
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
            let bed = self.road_bed.get(&key).map(|b| b.as_slice());
            let chunk = object::compose(&self.graded, key, &layers, bed);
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
            road_meshes: None,
            road_network: None,
            road_warnings: Vec::new(),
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

        for (key, chunk) in step.surfaces {
            let old = self.surfaces.chunk(key).cloned();
            if old == chunk {
                continue;
            }
            self.surfaces.replace(key, chunk);
            replaced.surfaces.insert(key, old);
            changes.surfaces = true;
            // A chunk draws the cells that reach into the next one, and a road triangle may
            // stick out of the chunk it belongs to.
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let near = (key.0 + dx, key.1 + dz);
                    if dx < 1 && dz < 1 {
                        changes.remesh.insert(near);
                    }
                    if self.roads.meshes.contains_key(&near) {
                        changes.road_chunks.insert(near);
                    }
                }
            }
        }
        if let Some(places) = step.places.filter(|places| **places != *self.places) {
            replaced.places = Some(std::mem::replace(&mut self.places, places));
            changes.places = true;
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
            changes.squares.insert(key);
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
        self.prepared = None;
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
        // Chunks whose water changed.
        let mut watered = BTreeSet::new();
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
                watered.insert(key);
                changes.water = true;
                // Water is drawn with the chunk it belongs to and reaches into the one before.
                for dz in -1..=0 {
                    for dx in -1..=0 {
                        changes.remesh.insert((key.0 + dx, key.1 + dz));
                    }
                }
            }
        }

        // Roads follow the ground with the rivers, and their earthworks go on top of it.
        let network = step.roads.filter(|network| **network != *self.network);
        let rebuild = network.is_some()
            || ground
                .iter()
                .chain(&watered)
                .any(|key| self.roads.reads.contains(key));
        if let Some(network) = network {
            replaced.roads = Some(std::mem::replace(&mut self.network, network));
            changes.roads = true;
        }
        let mut regrade: BTreeSet<ChunkKey> = ground.union(&watered).copied().collect();
        regrade.extend(painted.iter().copied());
        // Embankments near water depend on the shore of the chunks around them too.
        let cell = self.base.cell_size();
        regrade.extend(roads::beside(&self.roads, cell, &regrade));
        if rebuild {
            // Edits are checked by building first, and loading builds too.
            let layer = self.prepared.take().unwrap_or_else(|| {
                let built = roads::build(&self.network, &self.carved, &self.water);
                Arc::new(built.unwrap_or_else(|error| roads::Layer {
                    warnings: vec![RoadWarning {
                        issue: roads::RoadIssue::Unbuildable,
                        message: format!("the roads cannot be built: {error}"),
                        segment: None,
                        node: None,
                        position: [0.0; 2],
                    }],
                    ..roads::Layer::default()
                }))
            });
            let old = std::mem::replace(&mut self.roads, layer);
            regrade.extend(roads::changed_chunks(&old, &self.roads));
            for key in old.meshes.keys().chain(self.roads.meshes.keys()) {
                if old.meshes.get(key) != self.roads.meshes.get(key) {
                    changes.road_chunks.insert(*key);
                }
            }
            if old.meshes != self.roads.meshes {
                changes.roads = true;
                // Painted instances give way to roads.
                changes.instances |= !self.scatter.is_empty();
            }
        }
        // Chunks whose ground under the objects changed.
        let mut ground = BTreeSet::new();
        let mut bedded = BTreeSet::new();
        for key in regrade {
            let (chunk, bed) = roads::grade(&self.roads, &self.carved, &self.water, key);
            if differing(self.graded.chunk(key).map(|c| &**c), chunk.as_deref()).is_some() {
                ground.insert(key);
            }
            self.graded.replace(key, chunk);
            let old = match bed {
                Some(bed) => self.road_bed.insert(key, Arc::clone(&bed)) != Some(bed),
                None => self.road_bed.remove(&key).is_some(),
            };
            if old {
                bedded.insert(key);
            }
        }

        // Effective chunks that may be out of date.
        let mut dirty = ground.clone();
        dirty.extend(painted.iter().copied());
        dirty.extend(bedded);
        for (id, object) in step.objects {
            let old = self.objects.get(&id).cloned();
            if old == object {
                continue;
            }
            if let Some(site) = self.sites.remove(&id) {
                dirty.extend(layer_chunks(&site));
            }
            for footprint in old.iter().chain(&object).map(|o| o.footprint()) {
                changes.squares.extend(scatter::squares_under(&footprint));
            }
            match object {
                Some(object) => {
                    let site = object::site(&self.graded, &object);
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
                let new = object::site(&self.graded, object);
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
            let bed = self.road_bed.get(&key).map(|b| b.as_slice());
            let chunk = object::compose(&self.graded, key, &layers, bed);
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
    pub(crate) roads: Network,
    pub(crate) surfaces: BTreeMap<ChunkKey, SurfaceChunk>,
    pub(crate) places: Places,
}
