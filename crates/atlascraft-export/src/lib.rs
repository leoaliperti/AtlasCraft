//! Writes a map in the forms game engines read. No UI or GPU dependencies.
//!
//! [`export`] hands every file (a relative path with `/` and its bytes) to the caller, which
//! decides where it may be written.
//!
//! # Coordinates
//!
//! AtlasCraft is right-handed, in metres: +X east, +Y up, +Z south. A yaw of 0 makes the front of
//! a model face +Z; positive yaws turn it towards +X. All three outputs keep the picture seen
//! from above: nothing is mirrored.
//!
//! | | position of `(x, y, z)` | yaw of `a` degrees |
//! |---|---|---|
//! | glTF | `(x, y, z)` | `a` |
//! | Unity (left-handed, Y up, metres, +Z north) | `(x, y, -z)` | `180 - a` |
//! | Unreal (left-handed, Z up, centimetres, +Y south) | `(100x, 100z, 100y)` | `-a` |
//!
//! The yaws account for how each engine's glTF importer turns the model itself: glTFast negates X,
//! Unreal swaps Y and Z. The importer scripts compare the bounds of every imported model with the
//! expected ones and warn if an importer behaves differently.
//!
//! # Ground
//!
//! Never-painted ground is the sea bed, [`SEA_BED_DEPTH`] metres below the lowest of sea level
//! and the painted ground, and a separate water surface covers it at the height of the editor's
//! sea. Rivers and lakes are a second water mesh (`inland-water`). Roads and bridges are one
//! model per chunk (`road-network_X_Z`) with a material per
//! surface, `surface-<name>` where one is painted over them. Material weights follow the slope and
//! height rules of the editor's viewport; painted ground has a layer per surface for Unreal and
//! its colour in the GLB.
//!
//! # Data for the game
//!
//! The manifests for Unity and Unreal also hold the centre line and width of every road, the
//! grid of painted surfaces, the start, the bounds and the zones, in the engine's coordinates.

mod game;
mod ground;
mod map_glb;
mod scene;
mod unity;
mod unreal;

use atlascraft_core::Document;
use serde::{Deserialize, Serialize};

pub use ground::{SEA_BED_DEPTH, SEA_SURFACE};

/// What to export for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// RAW16 terrain tiles, splatmaps, GLB models and a C# editor importer.
    Unity,
    /// A Landscape heightmap, weightmaps, GLB models and a Python editor importer.
    Unreal,
    /// The whole map as one self-contained GLB file.
    Glb,
}

/// Samples along one side of a Unity terrain tile if nothing else is asked.
pub const DEFAULT_TILE_SIZE: u32 = 513;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Largest number of samples along one side of a Unity tile: 2^n + 1, from 33 to 4097.
    /// Small maps get a smaller tile.
    pub tile_size: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tile_size: DEFAULT_TILE_SIZE,
        }
    }
}

/// What an export wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Relative paths of the files.
    pub files: Vec<String>,
    /// Objects and painted instances of the map in the export.
    pub objects: usize,
    /// What differs from the map, or needs the user's attention.
    pub notes: Vec<String>,
}

/// Why a map could not be exported. `E` is the error of the caller's writer.
#[derive(Debug, thiserror::Error)]
pub enum ExportError<E: std::error::Error + 'static> {
    #[error("the map has no painted ground to export")]
    Empty,
    #[error("tile_size must be 2^n + 1 from 33 to 4097")]
    TileSize,
    #[error("the map is too large for this export: {0}")]
    TooLarge(&'static str),
    #[error(transparent)]
    Write(E),
    #[error("cannot build the export: {0}")]
    Encode(#[from] EncodeError),
}

/// A file could not be encoded.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error(transparent)]
    Png(#[from] png::EncodingError),
    #[error(transparent)]
    Mesh(#[from] craft_mesh::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// The caller's writer: a relative path and the contents of the file.
type Writer<'a, E> = dyn FnMut(&str, &[u8]) -> Result<(), E> + 'a;

/// Hands files to the caller and records them.
struct Output<'a, E> {
    write: &'a mut Writer<'a, E>,
    report: Report,
}

impl<E: std::error::Error + 'static> Output<'_, E> {
    fn file(&mut self, path: &str, bytes: &[u8]) -> Result<(), ExportError<E>> {
        (self.write)(path, bytes).map_err(ExportError::Write)?;
        self.report.files.push(path.to_owned());
        Ok(())
    }

    fn json(&mut self, path: &str, value: &impl Serialize) -> Result<(), ExportError<E>> {
        let bytes = serde_json::to_vec_pretty(value).map_err(EncodeError::from)?;
        self.file(path, &bytes)
    }
}

/// Exports the effective ground and the objects of `document`, handing every file to `write`.
pub fn export<E: std::error::Error + 'static>(
    document: &Document,
    format: Format,
    options: Options,
    mut write: impl FnMut(&str, &[u8]) -> Result<(), E>,
) -> Result<Report, ExportError<E>> {
    let ground = ground::Ground::new(document).ok_or(ExportError::Empty)?;
    let mut out = Output {
        write: &mut write,
        report: Report {
            objects: document.object_count() + document.instances().count(),
            ..Report::default()
        },
    };
    // Roads that are not as asked are exported as they are, and said so.
    out.report.notes.extend(
        document
            .road_warnings()
            .iter()
            .map(|warning| format!("Roads: {}.", warning.message)),
    );
    match format {
        Format::Unity => unity::export(document, &ground, options, &mut out)?,
        Format::Unreal => unreal::export(document, &ground, &mut out)?,
        Format::Glb => map_glb::export(document, &ground, &mut out)?,
    }
    Ok(out.report)
}
