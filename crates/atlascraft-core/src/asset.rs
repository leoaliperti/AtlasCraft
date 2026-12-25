//! Asset descriptions and models (docs/asset-format.md). Folders and project entries are
//! untrusted: every size is limited and every value checked before an [`Asset`] exists.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_mesh::{Limits, Mat4, gltf, no_external};
use serde::{Deserialize, Serialize};

/// Largest `asset.json`.
pub const MAX_DESCRIPTION_BYTES: u64 = 64 * 1024;
/// Largest `model.glb`.
pub const MAX_MODEL_BYTES: u64 = 4 * 1024 * 1024;
/// Most assets in a library or a project.
pub const MAX_ASSETS: usize = 512;
/// Footprint vertices are within this distance of the origin, in metres.
pub const MAX_FOOTPRINT: f32 = 100.0;
/// Most vertices of a footprint.
pub const MAX_FOOTPRINT_POINTS: usize = 32;
const MAX_HEIGHT: f32 = 300.0;
const MAX_WIDTH: f64 = 200.0;
const MAX_TEXT: usize = 300;
/// The environment variable that names the built-in library.
pub const LIBRARY_ENV: &str = "ATLASCRAFT_LIBRARY";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Buildings,
    Vegetation,
    Street,
    Vehicles,
    Nature,
    Foundations,
}

impl Category {
    /// Most triangles a model of this category may have.
    pub fn triangle_budget(self) -> usize {
        match self {
            Self::Buildings | Self::Vehicles => 5_000,
            _ => 1_500,
        }
    }
}

/// What placing an asset does to the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainRule {
    /// Sits on the ground.
    None,
    /// Flattens the ground, cutting and filling.
    Adapt,
    /// A level base: the ground is cut where higher and a foundation fills the gap below.
    Foundation,
    /// Sunk into the ground.
    Embed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionRule {
    /// A solid prism over the footprint.
    #[default]
    Footprint,
    /// The model itself, for things one can go into or under: every triangle is solid over its
    /// own range of heights.
    Mesh,
    None,
}

/// The contents of `asset.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub id: String,
    /// Display names by language code; `en` is required.
    pub name: BTreeMap<String, String>,
    pub category: Category,
    /// Polygon on the ground, `[x, z]` metres around the origin.
    pub footprint: Vec<[f32; 2]>,
    pub height: f32,
    pub terrain: TerrainRule,
    #[serde(default)]
    pub foundation: Option<String>,
    #[serde(default)]
    pub embed_depth: f32,
    #[serde(default)]
    pub collision: CollisionRule,
    pub license: String,
    pub provenance: String,
}

/// One triangle of a model, in model space, with its flat sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Triangle {
    pub corners: [[f32; 3]; 3],
    pub color: [u8; 3],
}

/// Why an asset was refused: every problem found, each saying what to change.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{}", .0.join("; "))]
pub struct AssetError(pub Vec<String>);

fn refuse<T>(problem: impl Into<String>) -> Result<T, AssetError> {
    Err(AssetError(vec![problem.into()]))
}

/// A validated asset.
#[derive(Debug, PartialEq)]
pub struct Asset {
    info: Description,
    json: Vec<u8>,
    model: Vec<u8>,
    triangles: Vec<Triangle>,
}

/// Whether `id` is `[a-z0-9_]{1,64}`.
pub fn is_valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Asset {
    /// Checks the contents of `asset.json` and `model.glb`.
    pub fn new(json: Vec<u8>, model: Vec<u8>) -> Result<Self, AssetError> {
        if json.len() as u64 > MAX_DESCRIPTION_BYTES {
            return refuse("asset.json is larger than 64 KiB");
        }
        if model.len() as u64 > MAX_MODEL_BYTES {
            return refuse("model.glb is larger than 4 MiB");
        }
        let info: Description = match serde_json::from_slice(&json) {
            Ok(info) => info,
            Err(error) => return refuse(format!("asset.json: {error}")),
        };
        let mut problems = check_description(&info);
        let triangles = match read_model(&model, info.category) {
            Ok(triangles) => triangles,
            Err(error) => {
                problems.extend(error.0);
                return Err(AssetError(problems));
            }
        };
        if problems.is_empty() {
            problems = check_shape(&info, &triangles);
        }
        match problems.is_empty() {
            true => Ok(Self {
                info,
                json,
                model,
                triangles,
            }),
            false => Err(AssetError(problems)),
        }
    }

    /// Reads an asset folder, whose name must be the asset's id.
    pub fn load(folder: &Path) -> Result<Self, AssetError> {
        let json = read_file(&folder.join("asset.json"), MAX_DESCRIPTION_BYTES)?;
        let model = read_file(&folder.join("model.glb"), MAX_MODEL_BYTES)?;
        let asset = Self::new(json, model)?;
        match folder.file_name().and_then(|n| n.to_str()) {
            Some(name) if name == asset.info.id => Ok(asset),
            _ => refuse(format!(
                "the folder must be named like the id {:?}",
                asset.info.id
            )),
        }
    }

    pub fn id(&self) -> &str {
        &self.info.id
    }

    pub fn info(&self) -> &Description {
        &self.info
    }

    /// The bytes of `asset.json`.
    pub fn json(&self) -> &[u8] {
        &self.json
    }

    /// The bytes of `model.glb`.
    pub fn model(&self) -> &[u8] {
        &self.model
    }

    /// The model as triangles with the node transforms applied.
    pub fn triangles(&self) -> &[Triangle] {
        &self.triangles
    }
}

/// The contents of a regular file of at most `limit` bytes; links are refused.
fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, AssetError> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let fail = |error: std::io::Error| AssetError(vec![format!("cannot read {name}: {error}")]);
    if !std::fs::symlink_metadata(path).map_err(fail)?.is_file() {
        return refuse(format!("{name} is not a regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(fail)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    match bytes.len() as u64 > limit {
        true => refuse(format!("{name} is larger than {limit} bytes")),
        false => Ok(bytes),
    }
}

fn check_description(info: &Description) -> Vec<String> {
    let mut problems = Vec::new();
    let mut require = |ok: bool, problem: &str| {
        if !ok {
            problems.push(format!("asset.json: {problem}"));
        }
    };
    let short = |text: &str| !text.trim().is_empty() && text.len() <= MAX_TEXT;
    require(is_valid_id(&info.id), "id must be [a-z0-9_]{1,64}");
    require(
        info.name.contains_key("en")
            && info.name.len() <= 32
            && info.name.iter().all(|(k, v)| short(k) && short(v)),
        "name needs an \"en\" entry; every name must be 1 to 300 bytes",
    );
    require(
        short(&info.license),
        "license must be given (1 to 300 bytes)",
    );
    require(
        short(&info.provenance),
        "provenance must be given (1 to 300 bytes)",
    );
    require(
        info.height > 0.0 && info.height <= MAX_HEIGHT,
        "height must be more than 0 and at most 300 m",
    );
    require(
        info.embed_depth >= 0.0 && info.embed_depth <= MAX_HEIGHT,
        "embed_depth must be 0 to 300 m",
    );
    require(
        info.foundation.as_deref().is_none_or(is_valid_id),
        "foundation must be an asset id or null",
    );
    let points = &info.footprint;
    require(
        (3..=MAX_FOOTPRINT_POINTS).contains(&points.len())
            && points.iter().flatten().all(|c| c.abs() <= MAX_FOOTPRINT)
            && is_simple(points),
        "footprint must be a simple polygon of 3 to 32 [x, z] points within 100 m of the origin",
    );
    problems
}

/// Whether the polygon has an area and no two of its edges cross.
fn is_simple(points: &[[f32; 2]]) -> bool {
    let count = points.len();
    let edge = |i: usize| Some((*points.get(i)?, *points.get((i + 1) % count)?));
    let side = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let area: f32 = (0..count)
        .filter_map(edge)
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum();
    let crosses = |i: usize, j: usize| {
        let (Some((a, b)), Some((c, d))) = (edge(i), edge(j)) else {
            return false;
        };
        side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
    };
    area.abs() > 1e-3 && !(0..count).any(|i| (i + 1..count).any(|j| crosses(i, j)))
}

fn linear_to_srgb(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

fn transform(m: &Mat4, [x, y, z]: [f64; 3]) -> [f32; 3] {
    [0, 1, 2].map(|row| {
        let at = |i: usize| m.get(i).copied().unwrap_or(0.0);
        (at(row) * x + at(4 + row) * y + at(8 + row) * z + at(12 + row)) as f32
    })
}

fn read_model(bytes: &[u8], category: Category) -> Result<Vec<Triangle>, AssetError> {
    if !gltf::is_glb(bytes) {
        return refuse("model.glb is not a binary glTF (GLB) file");
    }
    let limits = Limits {
        max_vertices: 100_000,
        max_triangles: 100_000,
        max_meshes: 1_000,
        max_parts: 1_000,
        max_materials: 256,
        max_nodes: 1_000,
        max_data_bytes: 4 * MAX_MODEL_BYTES as usize,
        max_extras: 256,
        max_morph_targets: 0,
        ..Limits::default()
    };
    let invalid = |error: craft_mesh::Error| AssetError(vec![format!("model.glb: {error}")]);
    let scene = gltf::read(bytes, &limits, &mut no_external).map_err(invalid)?;
    scene.validate().map_err(invalid)?;
    if !scene.external.is_empty() {
        return refuse("model.glb must be self-contained; it refers to other files");
    }
    if !(scene.cameras.is_empty() && scene.lights.is_empty() && scene.animations.is_empty())
        || !scene.skins.is_empty()
    {
        return refuse("model.glb must have no cameras, lights, animations or skins");
    }
    let instances = scene.instances(&limits).map_err(invalid)?;
    let count = instances.iter().fold(0usize, |sum, (mesh, _)| {
        sum.saturating_add(
            scene
                .meshes
                .get(*mesh)
                .map_or(0, craft_mesh::Mesh::triangle_count),
        )
    });
    let budget = category.triangle_budget();
    if count == 0 || count > budget {
        return refuse(format!(
            "model.glb has {count} triangles; this category needs 1 to {budget}"
        ));
    }
    let mut triangles = Vec::with_capacity(count);
    for (index, matrix) in instances {
        let Some(mesh) = scene.meshes.get(index) else {
            continue;
        };
        let unified = mesh.unified();
        for (part, list) in mesh.parts.iter().zip(&unified.parts) {
            let base = part
                .material
                .and_then(|i| scene.materials.get(i))
                .map_or([0.8, 0.8, 0.8, 1.0], |m| m.base_color);
            for corners in list {
                let mut positions = [[0.0; 3]; 3];
                let mut color = [0.0f32; 3];
                for (slot, &vertex) in positions.iter_mut().zip(corners) {
                    let vertex = vertex as usize;
                    let Some(&position) = unified.positions.get(vertex) else {
                        return refuse("model.glb: a vertex index is out of range");
                    };
                    *slot = transform(&matrix, position);
                    let tint = unified.colors.get(vertex).copied().unwrap_or([1.0; 4]);
                    for i in 0..3 {
                        color[i] += base[i] * tint[i] / 3.0;
                    }
                }
                triangles.push(Triangle {
                    corners: positions,
                    color: color.map(linear_to_srgb),
                });
            }
        }
    }
    if triangles.iter().any(|t| {
        t.corners
            .iter()
            .flatten()
            .any(|c| !c.is_finite() || c.abs() > 1e4)
    }) {
        return refuse("model.glb has coordinates that are not finite or absurdly large");
    }
    Ok(triangles)
}

/// Lowest and highest corner of the points, or zeros for none.
fn bounds(points: impl Iterator<Item = [f32; 3]>) -> ([f32; 3], [f32; 3]) {
    points
        .fold(None, |found: Option<([f32; 3], [f32; 3])>, p| {
            let (low, high) = found.unwrap_or((p, p));
            Some((
                [0, 1, 2].map(|i| low[i].min(p[i])),
                [0, 1, 2].map(|i| high[i].max(p[i])),
            ))
        })
        .unwrap_or_default()
}

/// Size and origin of the model, against the rules and the description.
fn check_shape(info: &Description, triangles: &[Triangle]) -> Vec<String> {
    let corners = || triangles.iter().flat_map(|t| t.corners);
    let (low, high) = bounds(corners());
    let size = [0, 1, 2].map(|i| high[i] - low[i]);
    let mut problems = Vec::new();
    let described = format!(
        "bounds are x {:.2}..{:.2}, y {:.2}..{:.2}, z {:.2}..{:.2} m",
        low[0], high[0], low[1], high[1], low[2], high[2]
    );
    if info.category == Category::Foundations {
        let wanted = [(-0.5, 0.5), (-1.0, 0.0), (-0.5, 0.5)];
        if (0..3)
            .any(|i| (low[i] - wanted[i].0).abs() > 0.02 || (high[i] - wanted[i].1).abs() > 0.02)
        {
            problems.push(format!(
                "model.glb: a foundation is a 1 x 1 x 1 m block with the origin at the centre of \
                 its top face (x and z -0.5..0.5, y -1..0); {described}"
            ));
        }
        return problems;
    }
    let width = f64::from(size[0].max(size[2]));
    if width > MAX_WIDTH || size[1] > MAX_HEIGHT || size.iter().all(|s| *s < 0.05) {
        problems.push(format!(
            "model.glb: implausible size (units are metres, at most 200 m wide and 300 m tall); \
             {described}"
        ));
    }
    if low[1].abs() > 0.05 {
        problems.push(format!(
            "model.glb: the origin must be on the ground, at the bottom of the model (lowest y \
             = 0); {described}"
        ));
    }
    // The base is what touches the ground; an overhanging arm or crown may be off centre.
    let base = bounds(corners().filter(|p| p[1] <= low[1] + 0.1));
    let centred = |(a, b): ([f32; 3], [f32; 3])| {
        [0, 2].into_iter().all(|i| {
            let tolerance = (0.05 * (high[i] - low[i])).max(0.1);
            ((a[i] + b[i]) / 2.0).abs() <= tolerance
        })
    };
    if !centred(base) && !centred((low, high)) {
        problems.push(format!(
            "model.glb: the origin must be at the centre of the base in x and z; {described}"
        ));
    }
    if (high[1] - info.height).abs() > (0.1 * info.height).max(0.25) {
        problems.push(format!(
            "asset.json: height is {} but the top of the model is at y = {:.2}",
            info.height, high[1]
        ));
    }
    let outside = info.footprint.iter().any(|p| {
        [(p[0], 0), (p[1], 2)].into_iter().any(|(value, axis)| {
            let margin = (0.5 * size[axis]).max(2.0);
            value < low[axis] - margin || value > high[axis] + margin
        })
    });
    if outside {
        problems.push(format!(
            "asset.json: the footprint reaches far outside the model; {described}"
        ));
    }
    problems
}

/// A folder of a library that was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub folder: String,
    pub message: String,
}

/// The assets that can be placed, by id.
#[derive(Clone, Debug, Default)]
pub struct Library {
    assets: BTreeMap<String, Arc<Asset>>,
    problems: Vec<Problem>,
}

impl Library {
    /// Reads every asset folder in `dir`. Refused folders are listed in [`Library::problems`].
    pub fn load(dir: &Path) -> Self {
        let mut library = Self::default();
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                library.problem(dir, format!("cannot read the library: {error}"));
                return library;
            }
        };
        let mut folders: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        folders.sort();
        for folder in folders {
            match Asset::load(&folder) {
                Ok(asset) => {
                    if let Err(error) = library.insert(Arc::new(asset)) {
                        library.problem(&folder, error.to_string());
                    }
                }
                Err(error) => library.problem(&folder, error.to_string()),
            }
        }
        library
    }

    /// The built-in library: [`find`] applied to no explicit folder, or an empty one.
    pub fn builtin(explicit: Option<&Path>) -> Self {
        find(explicit).map_or_else(Self::default, |dir| Self::load(&dir))
    }

    fn problem(&mut self, folder: &Path, message: String) {
        let folder = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.problems.push(Problem { folder, message });
    }

    /// Adds or replaces an asset.
    pub fn insert(&mut self, asset: Arc<Asset>) -> Result<(), AssetError> {
        if self.assets.len() >= MAX_ASSETS && !self.assets.contains_key(asset.id()) {
            return refuse("the library is full (512 assets)");
        }
        self.assets.insert(asset.id().to_owned(), asset);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Asset>> {
        self.assets.get(id)
    }

    /// The assets in the order of their ids.
    pub fn assets(&self) -> impl Iterator<Item = &Arc<Asset>> {
        self.assets.values()
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }
}

/// The folder of the built-in library: `explicit` (a command-line flag), else the folder named by
/// `ATLASCRAFT_LIBRARY`, else `assets/library` beside the executable or above it, which finds
/// the repository's library for a build inside it.
pub fn find(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_owned());
    }
    if let Some(dir) = std::env::var_os(LIBRARY_ENV).filter(|v| !v.is_empty()) {
        return Some(dir.into());
    }
    std::env::current_exe()
        .ok()?
        .ancestors()
        .skip(1)
        .map(|dir| dir.join("assets").join("library"))
        .find(|dir| dir.is_dir())
}
