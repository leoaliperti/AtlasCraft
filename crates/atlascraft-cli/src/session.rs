//! What the tools do to a map. The map is one held by this process without a window
//! ([`Session`]), or the one open in the desktop app, which implements [`MapHost`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use atlascraft_core::asset::{Category, MAX_DESCRIPTION_BYTES, MAX_MODEL_BYTES};
use atlascraft_core::preview::{self, Picture};
use atlascraft_core::road_model::graph::{Elevation, NodeId, SegmentKind, Sidewalk};
use atlascraft_core::scatter::builtin_presets;
use atlascraft_core::{
    Asset, AssetError, CellSize, Changes, Command, CommandError, Document, Library, Mode, Placed,
    Settings, query,
};
use atlascraft_export::{ExportError, Format, Report};
use craft_mcp_server::{image_result, text_result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::export;
use crate::files::{FileError, Files};
use crate::tools::{self, Backend, MAX_BATCH, MAX_GRID, MAX_REPEAT};
use crate::view::{self, ViewError};

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Command(#[from] CommandError),
    #[error("command {index} was refused: {source}; nothing was changed")]
    Batch { index: usize, source: CommandError },
    #[error("command {index} is invalid: {source}; nothing was changed")]
    BatchSyntax {
        index: usize,
        source: serde_json::Error,
    },
    #[error("invalid arguments: {0}")]
    Arguments(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("the map has unsaved changes; save it first or set discard_unsaved")]
    Unsaved,
    #[error("the open map has unsaved changes of the user; they must be saved first")]
    UnsavedInWindow,
    #[error("{0}")]
    Refused(String),
    #[error("{0} exists already; set overwrite to replace it")]
    Exists(PathBuf),
    #[error(transparent)]
    View(#[from] ViewError),
    #[error(transparent)]
    Export(#[from] ExportError<FileError>),
    #[error("the asset was refused: {0}")]
    Asset(#[from] AssetError),
    #[error("cannot encode the picture: {0}")]
    Png(#[from] png::EncodingError),
}

/// What a tool answers with.
pub enum Reply {
    Data(Value),
    Image(Vec<u8>, Value),
}

/// The map the tools act on, and what is particular to where it is held.
pub trait MapHost {
    fn document(&self) -> &Document;
    fn execute(&mut self, command: &Command) -> Result<Changes, CommandError>;
    /// Gives the map the assets that new objects can be made of.
    fn use_library(&mut self, library: &Arc<Library>);
    /// The file the map came from or was last saved to.
    fn path(&self) -> Option<&Path>;
    fn is_unsaved(&self) -> bool;
    fn replace(&mut self, document: Document, path: Option<PathBuf>);
    /// The map was just written to `path`.
    fn saved(&mut self, path: PathBuf);
    /// `"headless"` or `"window"`, reported by `map_summary`.
    fn kind(&self) -> &'static str;
    /// Whether a tool may throw away unsaved changes when asked to.
    fn may_discard(&self) -> bool {
        true
    }
    /// Whether undo or redo may be applied now; the error says why not.
    fn may_step(&self, _command: &Command) -> Result<(), String> {
        Ok(())
    }
    /// What the person at the window sees.
    fn camera_view(&self) -> Result<Reply, String> {
        Err("there is no open window: AtlasCraft runs headless".to_owned())
    }
}

/// A map held by this process.
#[derive(Default)]
struct Headless {
    document: Document,
    path: Option<PathBuf>,
    unsaved: bool,
}

impl MapHost for Headless {
    fn document(&self) -> &Document {
        &self.document
    }

    fn execute(&mut self, command: &Command) -> Result<Changes, CommandError> {
        let changes = self.document.execute(command)?;
        self.unsaved |= !changes.is_empty();
        Ok(changes)
    }

    fn use_library(&mut self, library: &Arc<Library>) {
        self.document.set_library(Arc::clone(library));
    }

    fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn is_unsaved(&self) -> bool {
        self.unsaved
    }

    fn replace(&mut self, document: Document, path: Option<PathBuf>) {
        *self = Self {
            document,
            path,
            unsaved: false,
        };
    }

    fn saved(&mut self, path: PathBuf) {
        self.path = Some(path);
        self.unsaved = false;
    }

    fn kind(&self) -> &'static str {
        "headless"
    }
}

/// The tools on a map of this process.
pub struct Session {
    files: Files,
    library: Arc<Library>,
    map: Headless,
}

impl Session {
    pub fn new(files: Files, library: Arc<Library>) -> Self {
        Self {
            files,
            library,
            map: Headless::default(),
        }
    }

    /// Whether closing the session would lose changes.
    pub fn has_unsaved_changes(&self) -> bool {
        self.map.unsaved
    }
}

/// The MCP tool result of one call on `map`, with file access limited to `files`. Imported assets
/// are added to `library`.
pub fn call(
    map: &mut dyn MapHost,
    files: &Files,
    library: &mut Arc<Library>,
    name: &str,
    args: &Value,
) -> Value {
    map.use_library(library);
    tool_result(
        Call {
            map,
            files,
            library,
        }
        .run(name, args),
    )
}

/// The MCP tool result of `map_export` on `document`. An export only reads the map, so a window
/// can run it on a copy, away from the thread that draws.
pub fn export_call(document: &Document, files: &Files, args: &Value) -> Value {
    tool_result(parse(args).and_then(|args| export_to_folder(files, document, &args)))
}

/// Exports `document` into `folder`, which must be empty or not exist yet, as the export button of
/// the desktop app does.
pub fn export_map(
    document: &Document,
    files: &Files,
    format: Format,
    folder: &Path,
) -> Result<(PathBuf, Report), ExportError<FileError>> {
    export::to_folder(files, document, format, folder, None, false)
}

fn export_to_folder(
    files: &Files,
    document: &Document,
    args: &ExportArgs,
) -> Result<Reply, ToolError> {
    let (folder, report) = export::to_folder(
        files,
        document,
        args.format,
        &args.path,
        args.tile_size,
        args.overwrite == Some(true),
    )?;
    Ok(Reply::Data(json!({
        "folder": folder.display().to_string(),
        "file_count": report.files.len(),
        "objects": report.objects,
        "notes": report.notes,
    })))
}

fn tool_result(reply: Result<Reply, ToolError>) -> Value {
    match reply {
        Ok(Reply::Data(data)) => text_result(data.to_string(), false),
        Ok(Reply::Image(png, info)) => image_result(&png, "image/png", info.to_string()),
        Err(error) => text_result(error.to_string(), true),
    }
}

/// A picture of the map through the camera of a window, described by `info`.
pub fn camera_picture(
    document: &Document,
    eye: [f64; 3],
    target: [f64; 3],
    fov_y: f64,
    size: [u32; 2],
    mut info: Value,
) -> Result<Reply, String> {
    let args = view::ViewArgs::new(eye, target, fov_y, size);
    let (picture, rendered) = view::render(document, &args).map_err(|error| error.to_string())?;
    info["camera"] = rendered;
    let png = png_bytes(&picture).map_err(|error| error.to_string())?;
    Ok(Reply::Image(png, info))
}

struct Call<'a> {
    map: &'a mut dyn MapHost,
    files: &'a Files,
    library: &'a mut Arc<Library>,
}

#[derive(Deserialize)]
struct NewArgs {
    cell_size: Option<CellSize>,
    discard_unsaved: Option<bool>,
}

#[derive(Deserialize)]
struct OpenArgs {
    path: PathBuf,
    discard_unsaved: Option<bool>,
}

#[derive(Deserialize)]
struct SaveArgs {
    path: Option<PathBuf>,
    overwrite: Option<bool>,
}

#[derive(Deserialize)]
struct ExportArgs {
    format: Format,
    path: PathBuf,
    overwrite: Option<bool>,
    tile_size: Option<u32>,
}

#[derive(Deserialize)]
struct HeightsArgs {
    min_x: f64,
    min_z: f64,
    max_x: f64,
    max_z: f64,
    columns: Option<u64>,
    rows: Option<u64>,
}

#[derive(Deserialize)]
struct BatchArgs {
    commands: Vec<Value>,
}

#[derive(Deserialize)]
struct TopArgs {
    min_x: Option<f64>,
    min_z: Option<f64>,
    max_x: Option<f64>,
    max_z: Option<f64>,
    size: Option<u32>,
}

#[derive(Deserialize)]
struct ListAssetsArgs {
    category: Option<atlascraft_core::asset::Category>,
}

#[derive(Deserialize)]
struct RoundaboutArgs {
    node: Option<u32>,
    position: Option<[f64; 2]>,
    radius: Option<f64>,
    opening: Option<f64>,
    splitter_length: Option<f64>,
    lanes: Option<u8>,
    remove: Option<bool>,
}

#[derive(Deserialize)]
struct ImportArgs {
    path: PathBuf,
}

#[derive(Deserialize)]
struct AreaArgs {
    min_x: Option<f64>,
    min_z: Option<f64>,
    max_x: Option<f64>,
    max_z: Option<f64>,
}

/// The rules for new assets, as the repository documents them.
const ASSET_GUIDE: &str = include_str!("../../../docs/asset-format.md");

/// How `asset_import` applies the rules.
const IMPORT_NOTES: &str = "\n## Importing\n\nPut model.glb and asset.json in a folder named like the id, \
inside a read root, and call asset_import with that folder. Also checked: the lowest point is at y = 0 \
(within 5 cm), the base is centred on x = z = 0, `height` matches the top of the model, the footprint \
is a simple polygon of 3 to 32 points near the model, the model has no external files, and the files \
are at most 64 KiB (asset.json) and 4 MiB (model.glb). Foundations have 1 500 triangles at most.\n";

/// Adds the asset in `folder` to `library`, as the `asset_import` tool does and the desktop app
/// does for its Import button. The folder must be named like the asset's id, and a foundation must
/// be one the map already has. Returns the report of the asset. The caller gives the map the
/// library once this succeeds.
pub fn import_asset(
    document: &Document,
    library: &mut Arc<Library>,
    files: &Files,
    folder: &Path,
) -> Result<Value, ToolError> {
    let folder = files.readable(folder)?;
    let json = files.read(&folder.join("asset.json"), MAX_DESCRIPTION_BYTES)?;
    let model = files.read(&folder.join("model.glb"), MAX_MODEL_BYTES)?;
    let asset = Asset::new(json, model)?;
    if folder.file_name().and_then(|n| n.to_str()) != Some(asset.id()) {
        return Err(AssetError(vec![format!(
            "the folder must be named like the id {:?}",
            asset.id()
        )])
        .into());
    }
    if let Some(foundation) = &asset.info().foundation
        && document
            .asset(foundation)
            .is_none_or(|a| a.info().category != Category::Foundations)
    {
        return Err(CommandError::MissingFoundation(foundation.clone()).into());
    }
    let replaced = library.get(asset.id()).is_some();
    let in_use = document.objects().any(|o| {
        o.asset.id() == asset.id() || o.foundation.as_ref().is_some_and(|f| f.id() == asset.id())
    });
    let mut report = asset_json(&asset);
    Arc::make_mut(library).insert(Arc::new(asset))?;
    report["replaced"] = json!(replaced);
    if in_use {
        report["note"] = json!(
            "objects on the map use this id and keep their version, as do new objects, until they are all deleted"
        );
    }
    Ok(report)
}

fn asset_json(asset: &Asset) -> Value {
    let info = asset.info();
    let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
    for point in &info.footprint {
        for axis in 0..2 {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    json!({
        "id": info.id,
        "name": info.name.get("en"),
        "category": info.category,
        "footprint_size_m": [round(high[0] - low[0]), round(high[1] - low[1])],
        "height_m": round(info.height),
        "terrain": info.terrain,
        "foundation": info.foundation,
        "triangles": asset.triangles().len(),
    })
}

fn object_json(placed: &Placed) -> Value {
    let object = &placed.object;
    json!({
        "id": object.id,
        "asset": object.asset.id(),
        "position": object.position,
        "y": round(placed.y),
        "yaw": object.yaw,
        "adapt_terrain": object.adapt_terrain,
        "foundation_depth_m": placed.foundation.as_ref().map(|f| round(f.depth)),
    })
}

fn parse<T: DeserializeOwned>(args: &Value) -> Result<T, ToolError> {
    Ok(T::deserialize(args)?)
}

/// Both corners must be finite, in order and within the map's limits.
fn area(min: [f64; 2], max: [f64; 2]) -> Result<(), ToolError> {
    let limit = atlascraft_core::terrain::MAX_COORDINATE * 1.1;
    let valid = (0..2).all(|i| min[i] >= -limit && max[i] <= limit && max[i] - min[i] >= 1.0);
    match valid {
        true => Ok(()),
        false => Err(ToolError::Invalid(
            "each maximum must be at least 1 m above its minimum, within 100000 m of the origin",
        )),
    }
}

fn png_bytes(picture: &Picture) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, picture.width, picture.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&picture.rgb)?;
    writer.finish()?;
    Ok(bytes)
}

impl Call<'_> {
    fn run(&mut self, name: &str, args: &Value) -> Result<Reply, ToolError> {
        match name {
            "map_new" => {
                let args: NewArgs = parse(args)?;
                self.may_replace(args.discard_unsaved)?;
                let cell_size = args.cell_size.unwrap_or_default();
                self.map
                    .replace(Document::new(Settings { cell_size }), None);
                Ok(Reply::Data(self.summary()))
            }
            "map_open" => {
                let args: OpenArgs = parse(args)?;
                self.may_replace(args.discard_unsaved)?;
                // Kept as a real path: the window saves to it from another folder.
                let path = self.files.readable(&args.path)?;
                let document = self.files.load(&path)?;
                self.map.replace(document, Some(path));
                Ok(Reply::Data(self.summary()))
            }
            "map_save" => self.save(parse(args)?),
            "map_export" => export_to_folder(self.files, self.map.document(), &parse(args)?),
            "map_summary" => Ok(Reply::Data(self.summary())),
            "map_heights" => self.heights(&parse(args)?),
            "brush_stroke" => self.brush(args),
            "batch" => {
                let args: BatchArgs = parse(args)?;
                if args.commands.is_empty() || args.commands.len() > MAX_BATCH {
                    return Err(ToolError::Invalid("a batch needs 1 to 200 commands"));
                }
                let commands = args
                    .commands
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| match tools::command(value) {
                        Ok(
                            Command::BeginGroup
                            | Command::EndGroup
                            | Command::RollbackGroup
                            | Command::Undo
                            | Command::Redo,
                        ) => Err(ToolError::Invalid("a batch holds only commands that edit")),
                        Ok(command) => Ok(command),
                        Err(source) => Err(ToolError::BatchSyntax { index, source }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.grouped(&commands)
            }
            "asset_list" => Ok(Reply::Data(self.assets(&parse(args)?))),
            "asset_guide" => Ok(Reply::Data(
                json!({"guide": format!("{ASSET_GUIDE}{IMPORT_NOTES}")}),
            )),
            "asset_import" => self.import(&parse(args)?),
            "object_place" | "object_move" | "object_rotate" | "object_delete" => {
                self.edit_object(name, args)
            }
            "object_list" => self.objects(&parse(args)?),
            "river_add"
            | "river_delete"
            | "lake_add"
            | "lake_delete"
            | "brush_preset_create"
            | "brush_preset_delete"
            | "brush_paint"
            | "scatter_erase"
            | "surface_paint"
            | "surface_erase"
            | "start_set"
            | "start_remove"
            | "bounds_set"
            | "bounds_remove"
            | "zone_add"
            | "zone_set"
            | "zone_delete" => self.single(name, args),
            "place_list" => Ok(Reply::Data(self.places())),
            "road_draw" => self.single(name, args),
            "road_edit" => self.road_edit(args),
            "road_list" => self.road_list(&parse(args)?),
            "roundabout" => self.roundabout(parse(args)?),
            "road_settings" => self.road_settings(args),
            "river_list" => Ok(Reply::Data(self.rivers())),
            "lake_list" => Ok(Reply::Data(self.lakes())),
            "brush_preset_list" => Ok(Reply::Data(self.presets())),
            "undo" => self.history(&Command::Undo),
            "redo" => self.history(&Command::Redo),
            "render_top" => self.render_top(&parse(args)?),
            "render_view" => {
                let (picture, info) = view::render(self.map.document(), &parse(args)?)?;
                Ok(Reply::Image(png_bytes(&picture)?, info))
            }
            "camera_view" => self.map.camera_view().map_err(ToolError::Refused),
            _ => Err(ToolError::Invalid("unknown tool")),
        }
    }

    fn may_replace(&self, discard: Option<bool>) -> Result<(), ToolError> {
        match (self.map.is_unsaved(), self.map.may_discard()) {
            (true, false) => Err(ToolError::UnsavedInWindow),
            (true, true) if discard != Some(true) => Err(ToolError::Unsaved),
            _ => Ok(()),
        }
    }

    fn save(&mut self, args: SaveArgs) -> Result<Reply, ToolError> {
        let current = self.map.path().map(Path::to_owned);
        let path = args.path.clone().or_else(|| current.clone());
        let path = path.ok_or(FileError::NoPath)?;
        let own = args.path.is_none()
            || current.is_some_and(|current| self.files.same_target(&current, &path));
        if !own && args.overwrite != Some(true) && self.files.exists(&path)? {
            return Err(ToolError::Exists(path));
        }
        let written = self.files.save(self.map.document(), &path)?;
        let saved = written.display().to_string();
        self.map.saved(written);
        Ok(Reply::Data(json!({"saved": saved})))
    }

    fn summary(&self) -> Value {
        let terrain = self.map.document().terrain();
        let cell = f64::from(terrain.cell_size());
        let painted = query::summary(terrain).map(|s| {
            let square = cell * cell;
            json!({
                "min_x": s.min[0], "min_z": s.min[1], "max_x": s.max[0], "max_z": s.max[1],
                "land_area_m2": (s.painted_samples - s.underwater_samples) as f64 * square,
                "underwater_area_m2": s.underwater_samples as f64 * square,
                "min_height": round(s.min_height),
                "max_height": round(s.max_height),
                "highest_at": s.highest,
            })
        });
        json!({
            "cell_size": cell,
            "session": self.map.kind(),
            "file": self.map.path().map(Path::display).map(|p| p.to_string()),
            "unsaved_changes": self.map.is_unsaved(),
            "painted": painted,
            "objects": self.map.document().object_count(),
            "instances": self.map.document().instance_count(),
            "rivers": self.map.document().rivers().count(),
            "lakes": self.map.document().lakes().count(),
            "road_segments": self.map.document().road_network().segments().count(),
            "road_warnings": self.map.document().road_warnings().len(),
            "dry_lakes": self.dry_lakes(),
            "painted_surfaces_m2": self.map.document().surfaces().areas(),
            "zones": self.map.document().places().zones().count(),
        })
    }

    fn places(&self) -> Value {
        let places = self.map.document().places();
        json!({"start": places.start(), "bounds": places.bounds(), "zones": places.zones().collect::<Vec<_>>()})
    }

    /// Lakes that hold no water as the ground is now.
    fn dry_lakes(&self) -> Vec<Value> {
        let document = self.map.document();
        document
            .lakes()
            .filter_map(|lake| {
                let problem = document.lake_problem(lake.id)?.to_string();
                Some(json!({"id": lake.id, "problem": problem}))
            })
            .collect()
    }

    fn rivers(&self) -> Value {
        let document = self.map.document();
        let rivers: Vec<Value> = document
            .rivers()
            .map(|river| {
                let profile = document.river_profile(river.id).unwrap_or_default();
                json!({
                    "id": river.id,
                    "points": river.points,
                    "width": river.width,
                    "depth": river.depth,
                    "source_water_level": profile.first().map(|s| round(s.surface)),
                    "mouth_water_level": profile.last().map(|s| round(s.surface)),
                })
            })
            .collect();
        json!({"rivers": rivers})
    }

    fn lakes(&self) -> Value {
        let document = self.map.document();
        let lakes: Vec<Value> = document
            .lakes()
            .map(|lake| {
                json!({
                    "id": lake.id,
                    "point": lake.point,
                    "level": round(lake.level),
                    "area_m2": document.lake_area(lake.id),
                    "problem": document.lake_problem(lake.id).map(ToString::to_string),
                })
            })
            .collect();
        json!({"lakes": lakes})
    }

    fn presets(&self) -> Value {
        let builtin = builtin_presets();
        let saved: Vec<_> = self.map.document().presets().collect();
        let painted: Vec<Value> = {
            let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
            for instance in self.map.document().instances() {
                *counts.entry(&instance.kind.preset).or_default() += 1;
            }
            counts
                .into_iter()
                .map(|(preset, shown)| json!({"preset": preset, "instances_shown": shown}))
                .collect()
        };
        json!({"saved": saved, "builtin": builtin, "on_map": painted})
    }

    /// One command as one undo step.
    fn single(&mut self, name: &str, args: &Value) -> Result<Reply, ToolError> {
        let mut fields: Map<String, Value> = parse(args)?;
        fields.retain(|_, value| !value.is_null());
        fields.insert("type".to_owned(), json!(name));
        let command = tools::command(Value::Object(fields))?;
        let mut reply =
            self.grouped(std::slice::from_ref(&command))
                .map_err(|error| match error {
                    ToolError::Batch { source, .. } => ToolError::Command(source),
                    other => other,
                })?;
        let id = match command {
            Command::RiverAdd { .. } => self.map.document().rivers().map(|r| r.id).max(),
            Command::LakeAdd { .. } => self.map.document().lakes().map(|l| l.id).max(),
            _ => None,
        };
        if let Some(id) = id
            && let Reply::Data(data) = &mut reply
        {
            data["id"] = json!(id);
        }
        Ok(reply)
    }

    fn heights(&self, args: &HeightsArgs) -> Result<Reply, ToolError> {
        area([args.min_x, args.min_z], [args.max_x, args.max_z])?;
        let count = |n: Option<u64>| {
            let n = n.unwrap_or(17);
            match (2..=MAX_GRID).contains(&n) {
                true => Ok(n),
                false => Err(ToolError::Invalid("columns and rows must be 2 to 64")),
            }
        };
        let axis = |low: f64, high: f64, n: u64| -> Vec<f64> {
            (0..n)
                .map(|i| low + (high - low) * i as f64 / (n - 1) as f64)
                .collect()
        };
        let x = axis(args.min_x, args.max_x, count(args.columns)?);
        let z = axis(args.min_z, args.max_z, count(args.rows)?);
        let terrain = self.map.document().terrain();
        let heights: Vec<Vec<Option<f64>>> = z
            .iter()
            .map(|&z| {
                x.iter()
                    .map(|&x| query::nearest_height(terrain, x, z).map(round))
                    .collect()
            })
            .collect();
        Ok(Reply::Data(json!({"x": x, "z": z, "heights": heights})))
    }

    fn brush(&mut self, args: &Value) -> Result<Reply, ToolError> {
        let mut fields: Map<String, Value> = parse(args)?;
        let repeat = match fields.remove("repeat") {
            None | Some(Value::Null) => 1,
            Some(value) => value
                .as_u64()
                .filter(|n| (1..=MAX_REPEAT).contains(n))
                .ok_or(ToolError::Invalid("repeat must be 1 to 100"))?,
        };
        fields.retain(|_, value| !value.is_null());
        let flatten = fields.get("mode") == Some(&json!(Mode::Flatten));
        for (key, value) in [
            ("type", json!("stroke")),
            ("hardness", json!(0.5)),
            ("shape", json!("circle")),
            ("strength", json!(if flatten { 1.0 } else { 0.5 })),
        ] {
            fields.entry(key).or_insert(value);
        }
        let mut command = tools::command(Value::Object(fields))?;
        // Repeats of a flatten aim for the same height as the first pass.
        if let Command::Stroke(stroke) = &mut command
            && stroke.mode == Mode::Flatten
            && stroke.height.is_none()
            && let Some(&[x, z]) = stroke.points.first()
        {
            let under = self.map.document().terrain().height_at(x as f32, z as f32);
            stroke.height = Some(under.unwrap_or(0.0));
        }
        let commands = vec![command; repeat as usize];
        self.grouped(&commands).map_err(|error| match error {
            ToolError::Batch { source, .. } => ToolError::Command(source),
            other => other,
        })
    }

    /// Applies the commands as one undo step, or none of them.
    fn grouped(&mut self, commands: &[Command]) -> Result<Reply, ToolError> {
        self.map.execute(&Command::BeginGroup)?;
        let mut total = Changes::default();
        let mut placed = Vec::new();
        let mut painted = Vec::new();
        let mut zones = Vec::new();
        for (index, command) in commands.iter().enumerate() {
            match self.map.execute(command) {
                Ok(changes) => {
                    if matches!(command, Command::ObjectPlace { .. }) {
                        placed.extend(changes.objects.iter().next_back().copied());
                    }
                    total.chunks.extend(changes.chunks);
                    total.objects.extend(changes.objects);
                    total.water |= changes.water;
                    total.instances |= changes.instances;
                    total.presets |= changes.presets;
                    total.roads |= changes.roads;
                    total.surfaces |= changes.surfaces;
                    total.places |= changes.places;
                    zones.extend(changes.new_zone);
                    total.new_segments.extend(changes.new_segments);
                    total.new_nodes.extend(changes.new_nodes);
                    painted.extend(changes.painted);
                }
                Err(source) => {
                    self.map.execute(&Command::RollbackGroup)?;
                    return Err(ToolError::Batch { index, source });
                }
            }
        }
        self.map.execute(&Command::EndGroup)?;
        let mut reply = self.changed(&total);
        if let Reply::Data(data) = &mut reply
            && total.roads
        {
            data["new_segments"] = json!(total.new_segments);
            data["new_nodes"] = json!(total.new_nodes);
        }
        if !placed.is_empty()
            && let Reply::Data(data) = &mut reply
        {
            data["placed"] = json!(placed);
        }
        if !zones.is_empty()
            && let Reply::Data(data) = &mut reply
        {
            data["new_zones"] = json!(zones);
        }
        if !painted.is_empty()
            && let Reply::Data(data) = &mut reply
        {
            data["painted"] = json!(painted);
        }
        Ok(reply)
    }

    fn history(&mut self, command: &Command) -> Result<Reply, ToolError> {
        self.map.may_step(command).map_err(ToolError::Refused)?;
        let changes = self.map.execute(command)?;
        Ok(self.changed(&changes))
    }

    fn changed(&self, changes: &Changes) -> Reply {
        Reply::Data(json!({
            "terrain_changed": !changes.chunks.is_empty(),
            "objects_changed": changes.objects,
            "water_changed": changes.water,
            "instances_changed": changes.instances,
            "presets_changed": changes.presets,
            "roads_changed": changes.roads,
            "surfaces_changed": changes.surfaces,
            "places_changed": changes.places,
            "road_warnings": self.warnings(),
            "map": self.summary(),
        }))
    }

    fn warnings(&self) -> Value {
        let all = self.map.document().road_warnings();
        json!(all.iter().take(MAX_WARNINGS).collect::<Vec<_>>())
    }

    fn road_edit(&mut self, args: &Value) -> Result<Reply, ToolError> {
        let mut fields: Map<String, Value> = parse(args)?;
        let action = fields.remove("action");
        let action = action
            .as_ref()
            .and_then(Value::as_str)
            .filter(|a| tools::ROAD_EDITS.contains(a))
            .ok_or(ToolError::Invalid("unknown road_edit action"))?;
        self.single(&format!("road_{action}"), &Value::Object(fields))
    }

    fn road_settings(&mut self, args: &Value) -> Result<Reply, ToolError> {
        let fields: Map<String, Value> = parse(args)?;
        if fields.values().all(Value::is_null) {
            return Ok(Reply::Data(self.settings()));
        }
        self.single("road_settings", args)
    }

    fn settings(&self) -> Value {
        let network = self.map.document().road_network();
        json!({
            "max_slope_percent": network.max_slope().map_or(0.0, |s| s * 100.0),
            "default_sidewalk": network.default_sidewalk(),
            "traffic": network.traffic(),
        })
    }

    fn roundabout(&mut self, args: RoundaboutArgs) -> Result<Reply, ToolError> {
        let node = match (args.node, args.position) {
            (Some(node), None) => node,
            (None, Some([x, z])) => {
                let network = self.map.document().road_network();
                network
                    .nodes()
                    .filter(|(id, node)| network.arms(*id).len() > 2 || node.roundabout.is_some())
                    .map(|(id, node)| (id, (node.position.x - x).hypot(node.position.z - z)))
                    .filter(|(_, distance)| *distance <= 15.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(id, _)| id.0)
                    .ok_or(ToolError::Invalid(
                        "there is no junction within 15 m of position",
                    ))?
            }
            _ => return Err(ToolError::Invalid("give node or position")),
        };
        let command = match (args.remove == Some(true), args.radius) {
            (true, _) => Command::RoadRoundaboutRemove { node },
            (false, radius) => {
                let network = self.map.document().road_network();
                let old = network.node(NodeId(node)).ok().and_then(|n| n.roundabout);
                Command::RoadRoundabout {
                    node,
                    radius: radius
                        .or(old.map(|r| r.radius))
                        .ok_or(ToolError::Invalid("a new roundabout needs a radius"))?,
                    opening: args.opening,
                    splitter_length: args.splitter_length,
                    lanes: args.lanes,
                }
            }
        };
        let mut reply =
            self.grouped(std::slice::from_ref(&command))
                .map_err(|error| match error {
                    ToolError::Batch { source, .. } => ToolError::Command(source),
                    other => other,
                })?;
        if let Reply::Data(data) = &mut reply {
            data["node"] = json!(node);
        }
        Ok(reply)
    }

    fn road_list(&self, args: &AreaArgs) -> Result<Reply, ToolError> {
        let within = match (args.min_x, args.min_z, args.max_x, args.max_z) {
            (Some(x0), Some(z0), Some(x1), Some(z1)) => Some(([x0, z0], [x1, z1])),
            (None, None, None, None) => None,
            _ => return Err(ToolError::Invalid("give all four edges or none")),
        };
        let document = self.map.document();
        let network = document.road_network();
        let profile = &document.road_geometry().profile;
        let inside = |id: NodeId| {
            network.node(id).is_ok_and(|n| {
                within.is_none_or(|(min, max)| {
                    let p = [n.position.x, n.position.z];
                    (0..2).all(|i| (min[i]..=max[i]).contains(&p[i]))
                })
            })
        };
        let metres = |v: f64| (v * 100.0).round() / 100.0;
        let walk = |sidewalk: Sidewalk| match sidewalk {
            Sidewalk::Off => json!("off"),
            Sidewalk::Default => json!("default"),
            Sidewalk::Width(width) => json!(width),
        };
        let mut nodes = network.nodes().filter(|(id, _)| inside(*id));
        let listed: Vec<Value> = nodes
            .by_ref()
            .take(MAX_LISTED)
            .map(|(id, node)| {
                json!({
                    "id": id.0,
                    "position": [metres(node.position.x), metres(node.position.z)],
                    "height": profile.nodes.get(&id).copied().map(metres),
                    "level": node.level,
                    "elevation": match node.elevation {
                        Elevation::Auto => json!("auto"),
                        Elevation::Fixed(height) => json!(height),
                    },
                    "corner": node.corner,
                    "sidewalk_left": walk(node.sidewalk_left),
                    "sidewalk_right": walk(node.sidewalk_right),
                    "roundabout": node.roundabout,
                    "segments": network.arms(id).iter().map(|s| s.0).collect::<Vec<_>>(),
                })
            })
            .collect();
        let mut segments = network
            .segments()
            .filter(|(_, s)| inside(s.a) || inside(s.b));
        let lines: Vec<Value> = segments
            .by_ref()
            .take(MAX_LISTED)
            .map(|(id, segment)| {
                let points = profile.segments.get(&id).map_or(&[][..], Vec::as_slice);
                let grade = points
                    .windows(2)
                    .filter_map(|w| match w {
                        [a, b] if b.distance - a.distance > 0.1 => {
                            Some((b.height - a.height).abs() / (b.distance - a.distance))
                        }
                        _ => None,
                    })
                    .fold(0.0, f64::max);
                let mut data = json!({
                    "id": id.0,
                    "a": segment.a.0,
                    "b": segment.b.0,
                    "level": segment.level,
                    "length": points.last().map(|p| metres(p.distance)),
                    "height_a": points.first().map(|p| metres(p.height)),
                    "height_b": points.last().map(|p| metres(p.height)),
                    "max_grade_percent": metres(grade * 100.0),
                });
                match segment.kind {
                    SegmentKind::Road { forward, backward } => {
                        data["forward"] = json!(forward);
                        data["backward"] = json!(backward);
                    }
                    SegmentKind::Path { width } => data["path_width"] = json!(width),
                }
                data
            })
            .collect();
        let roads: Vec<Value> = document
            .road_lines()
            .iter()
            .filter(|line| {
                line.segments.iter().any(|id| {
                    let ends = network.segment(*id).map(|s| inside(s.a) || inside(s.b));
                    ends.unwrap_or(false)
                })
            })
            .take(MAX_LISTED)
            .map(|line| {
                json!({
                    "segments": line.segments.iter().map(|s| s.0).collect::<Vec<_>>(),
                    "width": line.kind.width(),
                    "length": metres(line.length()),
                    "closed": line.closed,
                })
            })
            .collect();
        Ok(Reply::Data(json!({
            "roads": roads,
            "nodes": listed,
            "segments": lines,
            "not_listed": {"nodes": nodes.count(), "segments": segments.count()},
            "settings": self.settings(),
            "warnings": self.warnings(),
        })))
    }

    /// One object command as one undo step.
    fn edit_object(&mut self, name: &str, args: &Value) -> Result<Reply, ToolError> {
        let mut fields: Map<String, Value> = parse(args)?;
        fields.retain(|_, value| !value.is_null());
        fields.insert("type".to_owned(), json!(name));
        let command = tools::command(Value::Object(fields))?;
        // A group makes it an undo step that the window attributes to its author.
        self.map.execute(&Command::BeginGroup)?;
        let result = self.map.execute(&command);
        self.map.execute(&Command::EndGroup)?;
        let changes = result?;
        let id = match command {
            Command::ObjectMove { id, .. }
            | Command::ObjectRotate { id, .. }
            | Command::ObjectDelete { id } => Some(id),
            // A new object has the highest id of all.
            _ => self.map.document().objects().map(|o| o.id).max(),
        };
        let object = id.and_then(|id| self.map.document().placed(id));
        Ok(Reply::Data(json!({
            "id": id,
            "object": object.as_ref().map(object_json),
            "terrain_changed": !changes.chunks.is_empty(),
        })))
    }

    fn assets(&self, args: &ListAssetsArgs) -> Value {
        let document = self.map.document();
        let mut ids: BTreeSet<&str> = self.library.assets().map(|a| a.id()).collect();
        for object in document.objects() {
            ids.insert(object.asset.id());
            ids.extend(object.foundation.as_ref().map(|f| f.id()));
        }
        let assets: Vec<Value> = ids
            .into_iter()
            .filter_map(|id| document.asset(id))
            .filter(|a| args.category.is_none_or(|c| a.info().category == c))
            .map(|a| asset_json(a))
            .collect();
        let refused: Vec<Value> = self
            .library
            .problems()
            .iter()
            .map(|p| json!({"folder": p.folder, "problem": p.message}))
            .collect();
        json!({"assets": assets, "refused": refused})
    }

    fn import(&mut self, args: &ImportArgs) -> Result<Reply, ToolError> {
        let report = import_asset(self.map.document(), self.library, self.files, &args.path)?;
        self.map.use_library(self.library);
        Ok(Reply::Data(json!({"imported": report})))
    }

    fn objects(&self, args: &AreaArgs) -> Result<Reply, ToolError> {
        let within = match (args.min_x, args.min_z, args.max_x, args.max_z) {
            (Some(x0), Some(z0), Some(x1), Some(z1)) => Some(([x0, z0], [x1, z1])),
            (None, None, None, None) => None,
            _ => return Err(ToolError::Invalid("give all four edges or none")),
        };
        let mut found = self.map.document().placements().filter(|p| {
            within.is_none_or(|(min, max)| {
                (0..2).all(|i| (min[i]..=max[i]).contains(&p.object.position[i]))
            })
        });
        let objects: Vec<Value> = found
            .by_ref()
            .take(MAX_LISTED)
            .map(|p| object_json(&p))
            .collect();
        Ok(Reply::Data(json!({
            "objects": objects,
            "not_listed": found.count(),
        })))
    }

    fn render_top(&self, args: &TopArgs) -> Result<Reply, ToolError> {
        let document = self.map.document();
        let (min, max) = match (args.min_x, args.min_z, args.max_x, args.max_z) {
            (Some(x0), Some(z0), Some(x1), Some(z1)) => ([x0, z0], [x1, z1]),
            (None, None, None, None) => {
                let (min, max) = view::extent(document).unwrap_or(([-64.0; 2], [64.0; 2]));
                // A square around the painted ground with some sea.
                let half = ((max[0] - min[0]).max(max[1] - min[1]) * 0.55).max(16.0);
                let centre = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
                (centre.map(|c| c - half), centre.map(|c| c + half))
            }
            _ => return Err(ToolError::Invalid("give all four edges or none")),
        };
        area(min, max)?;
        let size = args.size.unwrap_or(768);
        if !(64..=1600).contains(&size) {
            return Err(ToolError::Invalid("size must be 64 to 1600"));
        }
        let span = [max[0] - min[0], max[1] - min[1]];
        let pixels = span.map(|s| {
            (f64::from(size) * s / span[0].max(span[1]))
                .round()
                .max(1.0)
        });
        let [width, height] = pixels.map(|p| p as u32);
        let mut picture = preview::top_down(
            document.terrain(),
            min,
            max,
            width,
            height,
            Some(document.water()),
            Some(document.surfaces()),
        );
        preview::draw_roads(&mut picture, min, max, document);
        // At least a pixel and a half wide, so that small instances do not vanish.
        let dot = (0.75 * (max[0] - min[0]) / f64::from(width.max(1))) as f32;
        for instance in document.instances() {
            let info = instance.kind.asset.info();
            let size = info
                .footprint
                .iter()
                .map(|p| p[0].hypot(p[1]))
                .fold(0.0, f32::max);
            // Crowns are wider than the footprint of a trunk.
            let radius = (size * instance.scale).max(info.height * instance.scale / 6.0);
            let radius = radius.max(dot);
            let [x, z] = instance.position.map(|v| v as f32);
            let diamond = [
                [x - radius, z],
                [x, z - radius],
                [x + radius, z],
                [x, z + radius],
            ];
            let color = view::category_color(info.category);
            preview::draw_footprint(&mut picture, min, max, &diamond, color);
        }
        for placed in document.placements() {
            let footprint: Vec<[f32; 2]> = placed
                .object
                .footprint()
                .iter()
                .map(|p| p.map(|c| c as f32))
                .collect();
            let color = view::category_color(placed.object.asset.info().category);
            preview::draw_footprint(&mut picture, min, max, &footprint, color);
        }
        preview::draw_places(&mut picture, min, max, document.places());
        let info = json!({
            "min_x": min[0], "min_z": min[1], "max_x": max[0], "max_z": max[1],
            "width": picture.width, "height": picture.height,
            "grid_spacing_m": picture.grid_spacing,
        });
        Ok(Reply::Image(png_bytes(&picture)?, info))
    }
}

/// Most objects, road nodes or road segments in one answer.
const MAX_LISTED: usize = 500;
/// Most road warnings in one answer.
const MAX_WARNINGS: usize = 20;

/// Centimetres are as precise as projects store heights.
fn round(height: f32) -> f64 {
    (f64::from(height) * 100.0).round() / 100.0
}

impl Backend for Session {
    fn call(&mut self, name: &str, args: &Value) -> Value {
        call(&mut self.map, &self.files, &mut self.library, name, args)
    }

    fn describe(&self) -> String {
        format!("File access: {}.", self.files.describe())
    }
}
