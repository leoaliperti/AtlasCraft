//! The `.atlas` project file: a ZIP with `project.json`, one `chunks/X_Z.bin` per chunk of
//! painted terrain, `objects.json` and `assets/<id>/` for each asset the objects use. Version 1
//! had no objects and is still read.
//!
//! A chunk entry holds its samples row by row along X as little-endian `i32` centimetres, with
//! `i32::MIN` for void. Files are untrusted: every size is limited and every value checked.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use craft_zip::{Archive, Compression, Limits, Writer};
use serde::{Deserialize, Serialize};

use crate::asset::{
    Asset, Category, MAX_ASSETS, MAX_DESCRIPTION_BYTES, MAX_MODEL_BYTES, is_valid_id,
};
use crate::document::MAX_ASSET_BYTES;
use crate::object::{MAX_OBJECTS, Object};
use crate::terrain::{
    CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, MAX_CHUNKS, MAX_COORDINATE, MAX_HEIGHT, Terrain,
};
use crate::{Document, Settings};

const FORMAT: &str = "atlascraft-project";
const VERSION: u32 = 2;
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
}

/// The asset id and file of an entry under `assets/`.
fn asset_entry(name: &str) -> Option<(&str, &str)> {
    let (id, file) = name.strip_prefix("assets/")?.split_once('/')?;
    (is_valid_id(id) && matches!(file, "asset.json" | "model.glb")).then_some((id, file))
}

/// Builds the objects from their stored form and the embedded files, using every asset.
fn restore(
    stored: &StoredObjects,
    files: &BTreeMap<(String, String), Vec<u8>>,
) -> Result<Vec<Object>, ProjectError> {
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
        });
    }
    if used.len() != assets.len() {
        return Err(invalid("assets no object uses"));
    }
    Ok(objects)
}

fn chunk_name((x, z): ChunkKey) -> String {
    format!("chunks/{x}_{z}.bin")
}

/// The key of a chunk entry. Only the one spelling `chunk_name` writes is accepted.
fn chunk_key(name: &str, cell_size: f32) -> Option<ChunkKey> {
    let (x, z) = name
        .strip_prefix("chunks/")?
        .strip_suffix(".bin")?
        .split_once('_')?;
    let key: ChunkKey = (x.parse().ok()?, z.parse().ok()?);
    // One chunk of slack for the brush reaching past the outermost stroke point.
    let chunk_metres = f64::from(CHUNK_SAMPLES) * f64::from(cell_size);
    let limit = (MAX_COORDINATE / chunk_metres).ceil() as u32 + 8;
    let inside = key.0.unsigned_abs() <= limit && key.1.unsigned_abs() <= limit;
    (inside && chunk_name(key) == name).then_some(key)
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
            writer.add(&chunk_name(key), &encode(chunk), Compression::Deflated)?;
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
                })
                .collect(),
        };
        let json = serde_json::to_vec(&stored)?;
        writer.add(OBJECTS, &json, Compression::Deflated)?;
        // Only the assets in use are embedded.
        let assets: BTreeMap<&str, &Arc<Asset>> = self
            .objects()
            .flat_map(|o| std::iter::once(&o.asset).chain(&o.foundation))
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
            max_entries: (MAX_CHUNKS + 2 * MAX_ASSETS) as u64 + 2,
            max_total_bytes: (MAX_CHUNKS * CHUNK_BYTES + MAX_ASSET_BYTES) as u64
                + MAX_ASSETS as u64 * MAX_DESCRIPTION_BYTES
                + MAX_MANIFEST_BYTES
                + MAX_OBJECTS_BYTES,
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
        let mut stored = None;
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
                stored = Some(serde_json::from_slice::<StoredObjects>(&data)?);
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
            let key = chunk_key(&name, terrain.cell_size()).ok_or_else(invalid)?;
            let data = archive
                .read(&name, CHUNK_BYTES as u64)?
                .ok_or_else(invalid)?;
            let chunk = decode(&data).ok_or_else(invalid)?;
            terrain.replace(key, Some(Arc::new(chunk)));
        }
        let stored = match stored {
            Some(stored) => stored,
            None if manifest.version == 1 => StoredObjects {
                next_id: 1,
                objects: Vec::new(),
            },
            None => return Err(ProjectError::Entry(OBJECTS.to_owned())),
        };
        let objects = restore(&stored, &files)?;
        Self::from_parts(manifest.settings, terrain, objects, stored.next_id)
            .ok_or(ProjectError::TooLarge)
    }
}
