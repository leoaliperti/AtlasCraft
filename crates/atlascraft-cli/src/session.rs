//! The tools run on a map held by this process, without a window.

use std::path::{Path, PathBuf};

use atlascraft_core::preview::{self, Picture};
use atlascraft_core::{CellSize, Command, CommandError, Document, Mode, Settings, query};
use craft_mcp_server::{image_result, text_result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::files::{FileError, Files};
use crate::tools::{self, Backend, MAX_BATCH, MAX_GRID, MAX_REPEAT};
use crate::view::{self, ViewError};

#[derive(Debug, thiserror::Error)]
enum ToolError {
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
    #[error("{0} exists already; set overwrite to replace it")]
    Exists(PathBuf),
    #[error(transparent)]
    View(#[from] ViewError),
    #[error("cannot encode the picture: {0}")]
    Png(#[from] png::EncodingError),
}

/// What a tool answers with.
enum Reply {
    Data(Value),
    Image(Vec<u8>, Value),
}

pub struct Session {
    files: Files,
    document: Document,
    /// The file the map came from or was last saved to.
    path: Option<PathBuf>,
    unsaved: bool,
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

impl Session {
    pub fn new(files: Files) -> Self {
        Self {
            files,
            document: Document::default(),
            path: None,
            unsaved: false,
        }
    }

    fn run(&mut self, name: &str, args: &Value) -> Result<Reply, ToolError> {
        match name {
            "map_new" => {
                let args: NewArgs = parse(args)?;
                self.may_replace(args.discard_unsaved)?;
                let cell_size = args.cell_size.unwrap_or_default();
                self.replace(Document::new(Settings { cell_size }), None);
                Ok(Reply::Data(self.summary()))
            }
            "map_open" => {
                let args: OpenArgs = parse(args)?;
                self.may_replace(args.discard_unsaved)?;
                let document = self.files.load(&args.path)?;
                self.replace(document, Some(args.path));
                Ok(Reply::Data(self.summary()))
            }
            "map_save" => self.save(parse(args)?),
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
                        Ok(command @ Command::Stroke(_)) => Ok(command),
                        Ok(_) => Err(ToolError::Invalid("a batch holds only stroke commands")),
                        Err(source) => Err(ToolError::BatchSyntax { index, source }),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.grouped(&commands)
            }
            "undo" => self.history(&Command::Undo),
            "redo" => self.history(&Command::Redo),
            "render_top" => self.render_top(&parse(args)?),
            "render_view" => {
                let (picture, info) = view::render(self.document.terrain(), &parse(args)?)?;
                Ok(Reply::Image(png_bytes(&picture)?, info))
            }
            _ => Err(ToolError::Invalid("unknown tool")),
        }
    }

    fn may_replace(&self, discard: Option<bool>) -> Result<(), ToolError> {
        match self.unsaved && discard != Some(true) {
            true => Err(ToolError::Unsaved),
            false => Ok(()),
        }
    }

    fn replace(&mut self, document: Document, path: Option<PathBuf>) {
        self.document = document;
        self.path = path;
        self.unsaved = false;
    }

    fn save(&mut self, args: SaveArgs) -> Result<Reply, ToolError> {
        let own = args.path.is_none() || args.path == self.path;
        let path = args.path.or_else(|| self.path.clone());
        let path = path.ok_or(FileError::NoPath)?;
        if !own && args.overwrite != Some(true) && self.files.exists(&path)? {
            return Err(ToolError::Exists(path));
        }
        let written = self.files.save(&self.document, &path)?;
        self.path = Some(path);
        self.unsaved = false;
        Ok(Reply::Data(json!({"saved": written.display().to_string()})))
    }

    fn summary(&self) -> Value {
        let terrain = self.document.terrain();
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
            "file": self.path.as_deref().map(Path::display).map(|p| p.to_string()),
            "unsaved_changes": self.unsaved,
            "painted": painted,
        })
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
        let terrain = self.document.terrain();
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
            let under = self.document.terrain().height_at(x as f32, z as f32);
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
        self.document.execute(&Command::BeginGroup)?;
        let mut changed = false;
        for (index, command) in commands.iter().enumerate() {
            match self.document.execute(command) {
                Ok(changes) => changed |= !changes.chunks.is_empty(),
                Err(source) => {
                    self.document.execute(&Command::RollbackGroup)?;
                    return Err(ToolError::Batch { index, source });
                }
            }
        }
        self.document.execute(&Command::EndGroup)?;
        Ok(self.changed(changed))
    }

    fn history(&mut self, command: &Command) -> Result<Reply, ToolError> {
        let changes = self.document.execute(command)?;
        Ok(self.changed(!changes.chunks.is_empty()))
    }

    fn changed(&mut self, changed: bool) -> Reply {
        self.unsaved |= changed;
        Reply::Data(json!({"terrain_changed": changed, "map": self.summary()}))
    }

    fn render_top(&self, args: &TopArgs) -> Result<Reply, ToolError> {
        let terrain = self.document.terrain();
        let (min, max) = match (args.min_x, args.min_z, args.max_x, args.max_z) {
            (Some(x0), Some(z0), Some(x1), Some(z1)) => ([x0, z0], [x1, z1]),
            (None, None, None, None) => {
                let (min, max) =
                    query::summary(terrain).map_or(([-64.0; 2], [64.0; 2]), |s| (s.min, s.max));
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
        let picture = preview::top_down(terrain, min, max, pixels[0] as u32, pixels[1] as u32);
        let info = json!({
            "min_x": min[0], "min_z": min[1], "max_x": max[0], "max_z": max[1],
            "width": picture.width, "height": picture.height,
            "grid_spacing_m": picture.grid_spacing,
        });
        Ok(Reply::Image(png_bytes(&picture)?, info))
    }
}

/// Centimetres are as precise as projects store heights.
fn round(height: f32) -> f64 {
    (f64::from(height) * 100.0).round() / 100.0
}

impl Backend for Session {
    fn call(&mut self, name: &str, args: &Value) -> Value {
        match self.run(name, args) {
            Ok(Reply::Data(data)) => text_result(data.to_string(), false),
            Ok(Reply::Image(png, info)) => image_result(&png, "image/png", info.to_string()),
            Err(error) => text_result(error.to_string(), true),
        }
    }

    fn describe(&self) -> String {
        format!("File access: {}.", self.files.describe())
    }
}
