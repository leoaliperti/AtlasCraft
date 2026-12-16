//! Map data and editing logic of AtlasCraft. No UI or GPU dependencies.
//!
//! A [`Document`] is only changed by executing a [`Command`], so the GUI, the CLI and the MCP
//! server share one path and undo/redo works for all of them.

mod brush;
mod command;
pub mod demo;
mod document;
mod history;
mod pick;
pub mod preview;
mod project;
pub mod query;
pub mod terrain;

pub use command::{Command, CommandError, MAX_POINTS, Mode, RADIUS_RANGE, Shape, Stroke};
pub use document::{CellSize, Changes, Document, Settings};
pub use project::ProjectError;
pub use terrain::{Chunk, ChunkKey, Terrain};
