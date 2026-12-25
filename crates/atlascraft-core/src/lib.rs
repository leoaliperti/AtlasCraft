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
pub mod places;
pub mod preview;
mod project;
pub mod query;
pub mod roads;
pub mod scatter;
pub mod surface;
pub mod terrain;
pub mod water;

pub use asset::{Asset, AssetError, Library};
/// The road model and geometry, for renderers and exporters.
pub use atlascraft_roads as road_model;
pub use command::{Command, CommandError, MAX_POINTS, Mode, RADIUS_RANGE, Shape, Stroke};
pub use document::{CellSize, Changes, Document, Preview, Settings};
pub use object::{Foundation, MAX_OBJECTS, Object, Placed, Solid, to_world};
pub use places::{Places, Start, Zone};
pub use project::ProjectError;
pub use roads::{RoadDraw, RoadIssue, RoadWarning};
pub use scatter::{Kind, PaintReport, Preset, Scattered};
pub use surface::{Surface, Surfaces};
pub use terrain::{Chunk, ChunkKey, Terrain};
pub use water::{Lake, River};
