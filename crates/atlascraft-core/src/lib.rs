//! Map data and editing logic of AtlasCraft. No UI or GPU dependencies.
//!
//! A [`Document`] is only changed by executing a [`Command`], so the GUI, the CLI and the MCP
//! server share one path and undo/redo works for all of them.

pub mod asset;
mod brush;
mod command;
pub mod demo;
mod document;
mod history;
mod object;
mod pick;
pub mod preview;
mod project;
pub mod query;
pub mod scatter;
pub mod terrain;
pub mod water;

pub use asset::{Asset, AssetError, Library};
pub use command::{Command, CommandError, MAX_POINTS, Mode, RADIUS_RANGE, Shape, Stroke};
pub use document::{CellSize, Changes, Document, Preview, Settings};
pub use object::{Foundation, MAX_OBJECTS, Object, Placed, Solid, to_world};
pub use project::ProjectError;
pub use scatter::{Kind, PaintReport, Preset, Scattered};
pub use terrain::{Chunk, ChunkKey, Terrain};
pub use water::{Lake, River};
