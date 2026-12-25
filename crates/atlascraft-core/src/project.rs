//! The `.atlas` project file: a ZIP with `project.json`, one `chunks/X_Z.bin` per chunk of
//! painted terrain, `objects.json`, `water.json` (river and lake rules), `brushes.json` (saved
//! presets), `scatter.json` and `scatter.bin` (painted instances) and `assets/<id>/` for each
//! asset in use. `roads.json` holds the road network, `surfaces/X_Z.bin` the painted surfaces of a
//! chunk and `places.json` the start, the bounds and the zones. Version 1 had no objects, version
//! 2 nothing after them, version 3 no roads and version 4 no surfaces or places; all are still
//! read.
//!
//! A chunk entry holds its samples row by row along X as little-endian `i32` centimetres, with
//! `i32::MIN` for void. A surface entry holds one [`Surface::code`] per sample in the same order,
//! 0 where nothing is painted. Files are untrusted: every size is limited and every value checked.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use atlascraft_roads::graph::{MAX_JSON_BYTES, Network};
use craft_zip::{Archive, Compression, Limits, Writer};
use serde::{Deserialize, Serialize};

use crate::asset::{
    Asset, Category, MAX_ASSETS, MAX_DESCRIPTION_BYTES, MAX_MODEL_BYTES, is_valid_id,
};
use crate::document::{MAX_ASSET_BYTES, Parts};
use crate::object::{MAX_OBJECTS, Object};
use crate::places::{MAX_CORNERS, MAX_ZONES, Places, Start, Zone};
use crate::scatter::{Align, Kind, MAX_SCATTERED, Preset, Stored, builtin_presets};
use crate::surface::SurfaceChunk;
use crate::terrain::{
    CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, MAX_CHUNKS, MAX_COORDINATE, MAX_HEIGHT, Terrain,
};
use crate::water::{Lake, MAX_LAKES, MAX_RIVERS, River};
use crate::{Document, Settings};

const FORMAT: &str = "atlascraft-project";
const VERSION: u32 = 5;
const ROADS: &str = "roads.json";
const PLACES: &str = "places.json";
const MAX_PLACES_BYTES: u64 = 64 * ((MAX_ZONES + 1) * (MAX_CORNERS + 8)) as u64;
const CHUNKS: &str = "chunks/";
const SURFACES: &str = "surfaces/";
const WATER: &str = "water.json";
const MAX_WATER_BYTES: u64 = 8 * 1024 * 1024;
const BRUSHES: &str = "brushes.json";
const MAX_BRUSHES_BYTES: u64 = 1024 * 1024;
const KINDS: &str = "scatter.json";
const MAX_KINDS_BYTES: u64 = 4 * 1024 * 1024;
const SCATTER: &str = "scatter.bin";
/// Kind, x, z, yaw and scale of one instance, little-endian.
const RECORD: usize = 14;
const OBJECTS: &str = "objects.json";
const MAX_OBJECTS_BYTES: u64 = 4 * 1024 * 1024;
const MANIFEST: &str = "project.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const CHUNK_BYTES: usize = CHUNK_LEN * size_of::<i32>();
const VOID: i32 = i32::MIN;
/// Largest file that is read at all.
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// Why a project could not be saved or loaded.
#[derive(Debug, thiserror::Error)]
pub enum ProjectError {
    #[error("cannot access the file: {0}")]
    Io(#[from] std::io::Error),
    #[error("the file is larger than a project can be")]
    TooLarge,
    #[error("invalid archive: {0}")]
    Archive(#[from] craft_zip::Error),
    #[error("not an AtlasCraft project")]
    NotProject,
    #[error("the project uses format version {0}, which this program cannot read")]
    Version(u32),
    #[error("invalid project settings: {0}")]
    Settings(#[from] serde_json::Error),
    #[error("invalid road network: {0}")]
    Roads(#[from] atlascraft_roads::graph::RoadError),
    #[error("invalid entry {0:?}")]
    Entry(String),
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    settings: Settings,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredObjects {
    next_id: u64,
    objects: Vec<StoredObject>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredObject {
    id: u64,
    asset: String,
    foundation: Option<String>,
    position: [f64; 2],
    yaw: f64,
    adapt_terrain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredWater {
    rivers: Vec<River>,
    lakes: Vec<Lake>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredBrushes {
    presets: Vec<Preset>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredKinds {
    kinds: Vec<StoredKind>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredKind {
    preset: String,
    asset: String,
    align: Align,
    avoid_water: bool,
    avoid_objects: bool,
}

/// The start, the bounds and the zones.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPlaces {
    start: Option<Start>,
    bounds: Option<Vec<[f64; 2]>>,
    zones: Vec<Zone>,
}

/// The asset id and file of an entry under `assets/`.
fn asset_entry(name: &str) -> Option<(&str, &str)> {
    let (id, file) = name.strip_prefix("assets/")?.split_once('/')?;
    (is_valid_id(id) && matches!(file, "asset.json" | "model.glb")).then_some((id, file))
}

/// What a project stores beside the painted ground, as read.
#[derive(Default)]
struct Read {
    objects: Option<StoredObjects>,
    water: StoredWater,
    brushes: StoredBrushes,
    kinds: StoredKinds,
    scatter: Vec<u8>,
    roads: Network,
    surfaces: BTreeMap<ChunkKey, SurfaceChunk>,
    places: StoredPlaces,
}

/// Builds the contents from their stored form and the embedded files, using every asset.
fn restore(
    read: Read,
    stored: &StoredObjects,
    files: &BTreeMap<(String, String), Vec<u8>>,
) -> Result<Parts, ProjectError> {
    let invalid = |what: &str| ProjectError::Entry(what.to_owned());
    let mut assets = BTreeMap::new();
    for ((id, file), json) in files {
        if file != "asset.json" {
            continue;
        }
        let name = format!("assets/{id}");
        let model = files
            .get(&(id.clone(), "model.glb".to_owned()))
            .ok_or_else(|| invalid(&name))?;
        let asset = Asset::new(json.clone(), model.clone())
            .map_err(|error| ProjectError::Entry(format!("{name}: {error}")))?;
        if asset.id() != id {
            return Err(invalid(&name));
        }
        assets.insert(id.clone(), Arc::new(asset));
    }
    if files.len() != assets.len() * 2 || stored.objects.len() > MAX_OBJECTS {
        return Err(invalid(OBJECTS));
    }
    let mut ids = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut objects = Vec::with_capacity(stored.objects.len());
    for object in &stored.objects {
        let mut find = |id: &str, foundation: bool| {
            used.insert(id.to_owned());
            assets
                .get(id)
                .filter(|a| (a.info().category == Category::Foundations) == foundation)
                .map(Arc::clone)
                .ok_or_else(|| invalid(OBJECTS))
        };
        let asset = find(&object.asset, false)?;
        let foundation = match &object.foundation {
            Some(id) => Some(find(id, true)?),
            None => None,
        };
        let valid = ids.insert(object.id)
            && object.id < stored.next_id
            && stored.next_id < u64::MAX
            && object.position.iter().all(|p| p.abs() <= MAX_COORDINATE)
            && (0.0..360.0).contains(&object.yaw);
        if !valid {
            return Err(invalid(OBJECTS));
        }
        objects.push(Object {
            id: object.id,
            asset,
            foundation,
            position: object.position,
            yaw: object.yaw,
            adapt_terrain: object.adapt_terrain,
            preset: object.preset.clone(),
        });
    }

    let StoredWater { rivers, lakes } = read.water;
    if rivers.len() > MAX_RIVERS || lakes.len() > MAX_LAKES {
        return Err(invalid(WATER));
    }
    let max_level = f64::from(MAX_HEIGHT);
    let mut fresh = |id: u64| ids.insert(id) && id < stored.next_id;
    for river in &rivers {
        if river.validate().is_err() || !fresh(river.id) {
            return Err(invalid(WATER));
        }
    }
    for lake in &lakes {
        let inside = lake.point.iter().all(|p| p.abs() <= MAX_COORDINATE)
            && f64::from(lake.level).abs() <= max_level;
        if !inside || !fresh(lake.id) {
            return Err(invalid(WATER));
        }
    }

    let mut places = Places {
        start: read.places.start,
        bounds: read.places.bounds,
        zones: BTreeMap::new(),
    };
    for zone in read.places.zones {
        if !fresh(zone.id) {
            return Err(invalid(PLACES));
        }
        places.zones.insert(zone.id, zone);
    }
    if places.validate().is_err() {
        return Err(invalid(PLACES));
    }

    let mut names: BTreeSet<String> = builtin_presets().into_iter().map(|p| p.name).collect();
    for preset in &read.brushes.presets {
        if preset.validate().is_err() || !names.insert(preset.name.clone()) {
            return Err(invalid(BRUSHES));
        }
    }

    let mut kinds = Vec::new();
    for kind in read.kinds.kinds {
        used.insert(kind.asset.clone());
        let asset = assets
            .get(&kind.asset)
            .filter(|a| a.info().category != Category::Foundations)
            .map(Arc::clone)
            .ok_or_else(|| invalid(KINDS))?;
        kinds.push(Kind {
            preset: kind.preset,
            asset,
            align: kind.align,
            avoid_water: kind.avoid_water,
            avoid_objects: kind.avoid_objects,
        });
    }
    let mut scatter: BTreeMap<(i32, i32), Vec<Stored>> = BTreeMap::new();
    let (records, rest) = read.scatter.as_chunks::<RECORD>();
    if !rest.is_empty() || records.len() > MAX_SCATTERED {
        return Err(invalid(SCATTER));
    }
    let limit = (MAX_COORDINATE * 1.01 * 100.0) as u32;
    for &[k0, k1, x0, x1, x2, x3, z0, z1, z2, z3, y0, y1, s0, s1] in records {
        let instance = Stored {
            kind: u16::from_le_bytes([k0, k1]),
            x: i32::from_le_bytes([x0, x1, x2, x3]),
            z: i32::from_le_bytes([z0, z1, z2, z3]),
            yaw: u16::from_le_bytes([y0, y1]),
            scale: u16::from_le_bytes([s0, s1]),
        };
        if usize::from(instance.kind) >= kinds.len()
            || instance.x.unsigned_abs() > limit
            || instance.z.unsigned_abs() > limit
        {
            return Err(invalid(SCATTER));
        }
        scatter.entry(instance.cell()).or_default().push(instance);
    }
    if used.len() != assets.len() {
        return Err(invalid("assets nothing uses"));
    }
    Ok(Parts {
        objects,
        rivers,
        lakes,
        presets: read.brushes.presets,
        kinds,
        scatter,
        next_id: stored.next_id,
        roads: read.roads,
        surfaces: read.surfaces,
        places,
    })
}

fn chunk_name(folder: &str, (x, z): ChunkKey) -> String {
    format!("{folder}{x}_{z}.bin")
}

/// The key of a chunk entry in `folder`. Only the one spelling `chunk_name` writes is accepted.
fn chunk_key(folder: &str, name: &str, cell_size: f32) -> Option<ChunkKey> {
    let (x, z) = name
        .strip_prefix(folder)?
        .strip_suffix(".bin")?
        .split_once('_')?;
    let key: ChunkKey = (x.parse().ok()?, z.parse().ok()?);
    // One chunk of slack for the brush reaching past the outermost stroke point.
    let chunk_metres = f64::from(CHUNK_SAMPLES) * f64::from(cell_size);
    let limit = (MAX_COORDINATE / chunk_metres).ceil() as u32 + 8;
    let inside = key.0.unsigned_abs() <= limit && key.1.unsigned_abs() <= limit;
    (inside && chunk_name(folder, key) == name).then_some(key)
}

fn encode(chunk: &Chunk) -> Vec<u8> {
    (0..CHUNK_LEN)
        .flat_map(|i| {
            let value = chunk
                .get(i)
                .map_or(VOID, |height| (height * 100.0).round() as i32);
            value.to_le_bytes()
        })
        .collect()
}

fn decode(bytes: &[u8]) -> Option<Chunk> {
    if bytes.len() != CHUNK_BYTES {
        return None;
    }
    let limit = (MAX_HEIGHT * 100.0) as u32;
    let mut chunk = Chunk::void();
    let (values, _) = bytes.as_chunks();
    for (i, value) in values.iter().enumerate() {
        match i32::from_le_bytes(*value) {
            VOID => {}
            cm if cm.unsigned_abs() <= limit => chunk.set(i, Some(cm as f32 / 100.0)),
            _ => return None,
        }
    }
    (!chunk.is_void()).then_some(chunk)
}

impl Document {
    /// Writes the project, replacing `path` only once the new file is complete.
    pub fn save(&self, path: &Path) -> Result<(), ProjectError> {
        craft_atomic::atomic_write(path, &self.to_bytes()?)?;
        Ok(())
    }

    /// Reads a project. The history starts empty.
    pub fn load(path: &Path) -> Result<Self, ProjectError> {
        let file = std::fs::File::open(path)?;
        // Reserving the known size stops the buffer doubling past the limit.
        let length = file.metadata()?.len().min(MAX_FILE_BYTES + 1);
        let mut file = file.take(MAX_FILE_BYTES + 1);
        let mut bytes = Vec::with_capacity(length as usize);
        file.read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    /// The contents of the project file.
    pub fn to_bytes(&self) -> Result<Vec<u8>, ProjectError> {
        let manifest = Manifest {
            format: FORMAT.to_owned(),
            version: VERSION,
            settings: self.settings(),
        };
        let mut writer = Writer::new();
        let json = serde_json::to_vec_pretty(&manifest)?;
        writer.add(MANIFEST, &json, Compression::Deflated)?;
        for (key, chunk) in self.base_terrain().chunks() {
            let name = chunk_name(CHUNKS, key);
            writer.add(&name, &encode(chunk), Compression::Deflated)?;
        }
        for (key, chunk) in self.surfaces().chunks() {
            let name = chunk_name(SURFACES, key);
            writer.add(&name, chunk.codes(), Compression::Deflated)?;
        }
        let stored = StoredObjects {
            next_id: self.next_id(),
            objects: self
                .objects()
                .map(|o| StoredObject {
                    id: o.id,
                    asset: o.asset.id().to_owned(),
                    foundation: o.foundation.as_ref().map(|f| f.id().to_owned()),
                    position: o.position,
                    yaw: o.yaw,
                    adapt_terrain: o.adapt_terrain,
                    preset: o.preset.clone(),
                })
                .collect(),
        };
        let json = serde_json::to_vec(&stored)?;
        writer.add(OBJECTS, &json, Compression::Deflated)?;
        let water = StoredWater {
            rivers: self.rivers().cloned().collect(),
            lakes: self.lakes().cloned().collect(),
        };
        let json = serde_json::to_vec(&water)?;
        writer.add(WATER, &json, Compression::Deflated)?;
        let brushes = StoredBrushes {
            presets: self.presets().cloned().collect(),
        };
        let json = serde_json::to_vec(&brushes)?;
        writer.add(BRUSHES, &json, Compression::Deflated)?;
        // Only the kinds in use are written, numbered anew.
        let mut numbers: HashMap<*const Kind, u16> = HashMap::new();
        let mut kinds = StoredKinds::default();
        let mut records = Vec::with_capacity(self.instance_count() * RECORD);
        for (instance, kind) in self.stored_instances() {
            let number = *numbers.entry(Arc::as_ptr(kind)).or_insert_with(|| {
                kinds.kinds.push(StoredKind {
                    preset: kind.preset.clone(),
                    asset: kind.asset.id().to_owned(),
                    align: kind.align,
                    avoid_water: kind.avoid_water,
                    avoid_objects: kind.avoid_objects,
                });
                // There are no more kinds than the map has numbers for.
                (kinds.kinds.len() - 1) as u16
            });
            records.extend(number.to_le_bytes());
            records.extend(instance.x.to_le_bytes());
            records.extend(instance.z.to_le_bytes());
            records.extend(instance.yaw.to_le_bytes());
            records.extend(instance.scale.to_le_bytes());
        }
        let json = serde_json::to_vec(&kinds)?;
        writer.add(KINDS, &json, Compression::Deflated)?;
        writer.add(SCATTER, &records, Compression::Deflated)?;
        let roads = self.road_network().to_json()?;
        writer.add(ROADS, roads.as_bytes(), Compression::Deflated)?;
        let places = StoredPlaces {
            start: self.places().start(),
            bounds: self.places().bounds().map(<[_]>::to_vec),
            zones: self.places().zones().cloned().collect(),
        };
        let json = serde_json::to_vec(&places)?;
        writer.add(PLACES, &json, Compression::Deflated)?;
        // Only the assets in use are embedded.
        let assets: BTreeMap<&str, &Arc<Asset>> = self
            .objects()
            .flat_map(|o| std::iter::once(&o.asset).chain(&o.foundation))
            .chain(self.live_kinds().map(|k| &k.asset))
            .map(|a| (a.id(), a))
            .collect();
        for (id, asset) in assets {
            let json = format!("assets/{id}/asset.json");
            writer.add(&json, asset.json(), Compression::Deflated)?;
            let model = format!("assets/{id}/model.glb");
            writer.add(&model, asset.model(), Compression::Deflated)?;
        }
        Ok(writer.finish()?)
    }

    /// Reads the contents of a project file.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProjectError> {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(ProjectError::TooLarge);
        }
        let limits = Limits {
            max_entries: (2 * MAX_CHUNKS + 2 * MAX_ASSETS) as u64 + 8,
            max_total_bytes: (MAX_CHUNKS * (CHUNK_BYTES + CHUNK_LEN) + MAX_ASSET_BYTES) as u64
                + MAX_ASSETS as u64 * MAX_DESCRIPTION_BYTES
                + MAX_MANIFEST_BYTES
                + MAX_OBJECTS_BYTES
                + MAX_WATER_BYTES
                + MAX_BRUSHES_BYTES
                + MAX_KINDS_BYTES
                + MAX_JSON_BYTES as u64
                + MAX_PLACES_BYTES
                + (MAX_SCATTERED * RECORD) as u64,
        };
        let mut archive = Archive::open(bytes, limits)?;
        if archive.has_duplicate_names() {
            return Err(ProjectError::Entry("duplicate names".to_owned()));
        }
        let json = archive
            .read(MANIFEST, MAX_MANIFEST_BYTES)?
            .ok_or(ProjectError::NotProject)?;
        // The version is checked before the rest, which a newer format may have changed.
        let header: Header = serde_json::from_slice(&json)?;
        if header.format != FORMAT {
            return Err(ProjectError::NotProject);
        }
        if !(1..=VERSION).contains(&header.version) {
            return Err(ProjectError::Version(header.version));
        }
        let manifest: Manifest = serde_json::from_slice(&json)?;
        let mut terrain = Terrain::new(manifest.settings.cell_size.into());
        let mut read = Read::default();
        let mut files = BTreeMap::new();
        let mut asset_bytes = 0;
        for index in 0..archive.len() {
            let name = archive
                .raw_entry_name(index)?
                .ok_or(ProjectError::NotProject)?;
            if name == MANIFEST {
                continue;
            }
            // Anything unknown is refused: saving again would silently drop it.
            let invalid = || ProjectError::Entry(name.clone());
            if manifest.version >= 2 && name == OBJECTS {
                let data = archive
                    .read(&name, MAX_OBJECTS_BYTES)?
                    .ok_or_else(invalid)?;
                read.objects = Some(serde_json::from_slice::<StoredObjects>(&data)?);
                continue;
            }
            let extra = match name.as_str() {
                WATER => Some(MAX_WATER_BYTES),
                BRUSHES => Some(MAX_BRUSHES_BYTES),
                KINDS => Some(MAX_KINDS_BYTES),
                SCATTER => Some((MAX_SCATTERED * RECORD) as u64),
                _ => None,
            };
            if manifest.version >= 3
                && let Some(limit) = extra
            {
                let data = archive.read(&name, limit)?.ok_or_else(invalid)?;
                match name.as_str() {
                    WATER => read.water = serde_json::from_slice(&data)?,
                    BRUSHES => read.brushes = serde_json::from_slice(&data)?,
                    KINDS => read.kinds = serde_json::from_slice(&data)?,
                    _ => read.scatter = data,
                }
                continue;
            }
            if manifest.version >= 4 && name == ROADS {
                let data = archive
                    .read(&name, MAX_JSON_BYTES as u64)?
                    .ok_or_else(invalid)?;
                let json = std::str::from_utf8(&data).map_err(|_| invalid())?;
                read.roads = Network::from_json(json)?;
                continue;
            }
            if manifest.version >= 5 && name == PLACES {
                let data = archive.read(&name, MAX_PLACES_BYTES)?.ok_or_else(invalid)?;
                read.places = serde_json::from_slice(&data)?;
                continue;
            }
            if manifest.version >= 5
                && let Some(key) = chunk_key(SURFACES, &name, terrain.cell_size())
            {
                let data = archive.read(&name, CHUNK_LEN as u64)?.ok_or_else(invalid)?;
                let chunk = SurfaceChunk::from_codes(data).ok_or_else(invalid)?;
                read.surfaces.insert(key, chunk);
                continue;
            }
            if manifest.version >= 2
                && let Some((id, file)) = asset_entry(&name)
            {
                let limit = match file {
                    "asset.json" => MAX_DESCRIPTION_BYTES,
                    _ => MAX_MODEL_BYTES,
                };
                let data = archive.read(&name, limit)?.ok_or_else(invalid)?;
                asset_bytes += data.len();
                if files.len() >= 2 * MAX_ASSETS || asset_bytes > MAX_ASSET_BYTES {
                    return Err(ProjectError::TooLarge);
                }
                files.insert((id.to_owned(), file.to_owned()), data);
                continue;
            }
            let key = chunk_key(CHUNKS, &name, terrain.cell_size()).ok_or_else(invalid)?;
            let data = archive
                .read(&name, CHUNK_BYTES as u64)?
                .ok_or_else(invalid)?;
            let chunk = decode(&data).ok_or_else(invalid)?;
            terrain.replace(key, Some(Arc::new(chunk)));
        }
        let stored = match read.objects.take() {
            Some(stored) => stored,
            None if manifest.version == 1 => StoredObjects {
                next_id: 1,
                objects: Vec::new(),
            },
            None => return Err(ProjectError::Entry(OBJECTS.to_owned())),
        };
        let parts = restore(read, &stored, &files)?;
        Self::from_parts(manifest.settings, terrain, parts).ok_or(ProjectError::TooLarge)
    }
}
