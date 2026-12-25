//! The command line of AtlasCraft (craft-contrib RFC-0018) and its MCP server.
//!
//! [`tools`] defines the MCP tools, independently of what runs them. [`Backend`] runs them:
//! [`session::Session`] does so on its own map without a window, and [`live::Live`] sends the calls
//! to the running app while it allows agents.

mod export;
pub mod files;
pub mod link;
pub mod live;
pub mod session;
pub mod tools;
mod view;

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use atlascraft_core::{CellSize, Command as MapCommand, CommandError, Document, Library, Settings};
use atlascraft_export::{ExportError, Format};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::{Value, json};

pub use tools::Backend;

use crate::files::{FileError, Files};

/// Largest script file that is read.
const MAX_SCRIPT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Parser)]
#[command(name = "atlascraft-cli", version, propagate_version = true, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Serve the map tools to an agent over MCP on stdin and stdout.
    ///
    /// Both kinds of root are required, and no file outside them is read or written. Relative
    /// paths in tool calls are resolved against the first write root.
    ///
    /// While the AtlasCraft window is open with "Allow agents" on, the tools act on its map.
    Mcp(McpArgs),
    /// Apply a script of commands to a project.
    ///
    /// The script is a JSON array of commands (or an object with a "commands" array), for example
    /// [{"type":"stroke","mode":"raise","radius":8,"hardness":0.5,"shape":"circle",
    /// "strength":1,"points":[[0,0],[20,5]]}]. Command types: stroke, object_place, object_move,
    /// object_rotate, object_delete, river_add, river_delete, lake_add, lake_delete,
    /// brush_preset_create, brush_preset_delete, brush_paint, scatter_erase, road_draw,
    /// road_insert_node, road_move_node, road_delete_node, road_delete_segment,
    /// road_set_segment, road_set_node, road_roundabout, road_roundabout_remove, road_settings,
    /// surface_paint, surface_erase, start_set, start_remove, bounds_set, bounds_remove, zone_add,
    /// zone_set, zone_delete, begin_group, end_group, rollback_group, undo, redo. Nothing is saved unless every command succeeds.
    Run(RunArgs),
    /// Export a project for a game engine.
    ///
    /// unity writes RAW16 terrain tiles, splatmaps, GLB models and a C# importer; unreal writes a
    /// Landscape heightmap, weightmaps, GLB models and a Python importer; glb writes the whole map
    /// as one map.glb. The manifests for Unity and Unreal also hold the centre line and width of
    /// every road, the painted surfaces, the start, the bounds and the zones.
    Export(ExportArgs),
}

#[derive(Clone, Copy, ValueEnum)]
enum Engine {
    Unity,
    Unreal,
    Glb,
}

#[derive(Args)]
struct ExportArgs {
    /// What to export for.
    engine: Engine,
    /// Project to export.
    #[arg(long, value_name = "FILE")]
    project: PathBuf,
    /// Folder to write into; it is created if needed.
    #[arg(long, value_name = "DIR")]
    output: PathBuf,
    /// Allow writing into a folder that is not empty, replacing files of the same name.
    #[arg(long)]
    overwrite: bool,
    /// Unity only: largest number of samples along one side of a terrain tile, 2^n + 1 from 33
    /// to 4097 [default: 513].
    #[arg(long, value_name = "SAMPLES")]
    tile_size: Option<u32>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    roots: Roots,
}

#[derive(Args)]
struct Roots {
    /// Folder that may be read (repeatable). Write roots can be read too.
    #[arg(long = "automation-read-root", value_name = "DIR")]
    read: Vec<PathBuf>,
    /// Folder that may be written (repeatable).
    #[arg(long = "automation-write-root", value_name = "DIR")]
    write: Vec<PathBuf>,
}

#[derive(Args)]
struct McpArgs {
    /// Never use the open window; work on a map of this process.
    #[arg(long)]
    headless: bool,
    /// Folder of the built-in assets [default: $ATLASCRAFT_LIBRARY, else assets/library beside
    /// the program or above it]. The open window uses its own.
    #[arg(long, value_name = "DIR")]
    library: Option<PathBuf>,
    #[command(flatten)]
    roots: Roots,
}

#[derive(Args)]
struct RunArgs {
    /// JSON file with the commands.
    script: PathBuf,
    /// Project to apply them to.
    #[arg(long, value_name = "FILE", required_unless_present = "new")]
    project: Option<PathBuf>,
    /// Start from an empty map instead of a project.
    #[arg(long, conflicts_with_all = ["project", "in_place"], requires = "output")]
    new: bool,
    /// Cell size of the new map in metres: 0.5, 1 or 2 [default: 1].
    #[arg(long, value_name = "METRES", requires = "new", value_parser = parse_cell_size)]
    cell_size: Option<CellSize>,
    /// Where to save the result; an existing file is refused.
    #[arg(long, value_name = "FILE", required_unless_present = "in_place")]
    output: Option<PathBuf>,
    /// Save over the project given with --project.
    #[arg(long, conflicts_with = "output")]
    in_place: bool,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
    /// Folder of the built-in assets [default: $ATLASCRAFT_LIBRARY, else assets/library beside
    /// the program or above it].
    #[arg(long, value_name = "DIR")]
    library: Option<PathBuf>,
    /// Folder of more asset folders, added to the built-in ones (repeatable). An asset with the
    /// id of an earlier one replaces it.
    #[arg(long, value_name = "DIR")]
    assets: Vec<PathBuf>,
    #[command(flatten)]
    roots: Roots,
}

fn parse_cell_size(text: &str) -> Result<CellSize, &'static str> {
    let metres: f32 = text.parse().map_err(|_| "not a number")?;
    CellSize::try_from(metres)
}

#[derive(Debug, thiserror::Error)]
enum CliError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error("invalid script: {0}")]
    Script(#[from] serde_json::Error),
    #[error("command {index} was refused: {source}; nothing was saved")]
    Command { index: usize, source: CommandError },
    #[error("cannot use the assets: {0}; nothing was saved")]
    Assets(String),
    #[error("the script leaves a group open; nothing was saved")]
    OpenGroup,
    #[error("{0} exists already; use --in-place to change a project, or another --output")]
    Exists(PathBuf),
    #[error("cannot talk to the client: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Export(#[from] ExportError<FileError>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Script {
    List(Vec<Value>),
    Object { commands: Vec<Value> },
}

/// Runs the tool and returns its exit code: 0 success, 1 failure, 2 usage error.
pub fn run(
    args: impl IntoIterator<Item = OsString>,
    input: impl BufRead,
    mut out: impl Write,
    mut err: impl Write,
) -> u8 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let text = error.render().to_string();
            // Nothing is left to report to if these streams are gone.
            let written = match error.use_stderr() {
                true => err.write_all(text.as_bytes()),
                false => out.write_all(text.as_bytes()),
            };
            return match written {
                Ok(()) => u8::try_from(error.exit_code()).unwrap_or(2),
                Err(_) => 1,
            };
        }
    };
    let result = match cli.command {
        Action::Mcp(args) => serve(&args, input, out),
        Action::Run(args) => apply(&args, out),
        Action::Export(args) => export_project(&args, out),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            // The exit code already says that it failed.
            let _ = writeln!(err, "error: {error}");
            1
        }
    }
}

fn serve(args: &McpArgs, input: impl BufRead, output: impl Write) -> Result<(), CliError> {
    let Roots { read, write } = &args.roots;
    let files = Files::confined(read, write)?;
    let library = Arc::new(Library::builtin(args.library.as_deref()));
    let session = session::Session::new(files, library);
    // Without a data folder no window can be found either.
    match link::agents_dir().filter(|_| !args.headless) {
        Some(dir) => {
            let live = live::Live::new(dir, read.clone(), write.clone(), session);
            tools::server(live).serve(input, output)?;
        }
        None => tools::server(session).serve(input, output)?,
    }
    Ok(())
}

/// Files for a command a person runs: giving either root confines it.
fn command_files(roots: &Roots) -> Result<Files, FileError> {
    match roots.read.is_empty() && roots.write.is_empty() {
        true => Ok(Files::unconfined()),
        false => Files::confined(&roots.read, &roots.write),
    }
}

fn export_project(args: &ExportArgs, mut out: impl Write) -> Result<(), CliError> {
    let files = command_files(&args.roots)?;
    let document = files.load(&args.project)?;
    let format = match args.engine {
        Engine::Unity => Format::Unity,
        Engine::Unreal => Format::Unreal,
        Engine::Glb => Format::Glb,
    };
    let (folder, report) = export::to_folder(
        &files,
        &document,
        format,
        &args.output,
        args.tile_size,
        args.overwrite,
    )?;
    if args.json {
        let report = json!({"folder": folder.display().to_string(), "report": report});
        writeln!(out, "{report}")?;
    } else {
        writeln!(
            out,
            "wrote {} files and {} objects to {}",
            report.files.len(),
            report.objects,
            folder.display()
        )?;
        for note in &report.notes {
            writeln!(out, "note: {note}")?;
        }
    }
    Ok(())
}

/// Adds every asset of a folder, or fails naming what is wrong with them.
fn add_assets(library: &mut Library, folder: &Path) -> Result<(), CliError> {
    let more = Library::load(folder);
    if !more.problems().is_empty() {
        let problems = more
            .problems()
            .iter()
            .map(|p| format!("{}: {}", p.folder, p.message))
            .collect::<Vec<_>>();
        return Err(CliError::Assets(problems.join("; ")));
    }
    for asset in more.assets() {
        library
            .insert(Arc::clone(asset))
            .map_err(|error| CliError::Assets(error.to_string()))?;
    }
    Ok(())
}

fn apply(args: &RunArgs, mut out: impl Write) -> Result<(), CliError> {
    let files = command_files(&args.roots)?;
    let script = files.read(&args.script, MAX_SCRIPT_BYTES)?;
    let values = match serde_json::from_slice(&script)? {
        Script::List(commands) | Script::Object { commands } => commands,
    };
    let commands = values
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<MapCommand>, _>>()?;
    let target = match (&args.output, &args.project) {
        (Some(output), _) if files.exists(output)? => {
            return Err(CliError::Exists(output.clone()));
        }
        (Some(output), _) => output,
        (None, Some(project)) => project,
        // The parser requires --output without --in-place, and --project with --in-place.
        (None, None) => return Err(FileError::NoPath.into()),
    };
    let mut document = match &args.project {
        Some(project) => files.load(project)?,
        None => Document::new(Settings {
            cell_size: args.cell_size.unwrap_or_default(),
        }),
    };
    let mut library = Library::builtin(args.library.as_deref());
    for folder in &args.assets {
        add_assets(&mut library, &files.readable(folder)?)?;
    }
    document.set_library(Arc::new(library));
    let mut open = false;
    for (index, command) in commands.iter().enumerate() {
        document
            .execute(command)
            .map_err(|source| CliError::Command { index, source })?;
        match command {
            MapCommand::BeginGroup => open = true,
            MapCommand::EndGroup | MapCommand::RollbackGroup => open = false,
            _ => {}
        }
    }
    if open {
        return Err(CliError::OpenGroup);
    }
    let saved = files.save(&document, target)?;
    if args.json {
        let report = json!({"commands": commands.len(), "saved": saved.display().to_string()});
        writeln!(out, "{report}")?;
    } else {
        writeln!(
            out,
            "applied {} commands and saved {}",
            commands.len(),
            saved.display()
        )?;
    }
    Ok(())
}
