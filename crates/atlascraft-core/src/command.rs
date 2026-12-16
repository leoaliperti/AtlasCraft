//! The commands that change a document, as sent by the GUI, the CLI and MCP.
//!
//! ```json
//! {"type": "stroke", "mode": "raise", "radius": 8, "hardness": 0.5, "shape": "circle",
//!  "strength": 0.5, "points": [[0, 0], [20, 5]]}
//! {"type": "undo"}
//! ```

use serde::{Deserialize, Serialize};

use crate::terrain::{MAX_CHUNKS, MAX_COORDINATE, MAX_HEIGHT};

/// Smallest and largest brush radius in metres.
pub const RADIUS_RANGE: (f64, f64) = (0.25, 256.0);
/// Most points in one stroke command.
pub const MAX_POINTS: usize = 10_000;

/// One change to a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Paint with a brush.
    Stroke(Stroke),
    /// Put an asset on the map.
    ObjectPlace {
        /// Asset id.
        asset: String,
        /// World position `[x, z]` in metres.
        position: [f64; 2],
        /// Degrees around +Y: 0 faces +Z, 90 faces +X.
        #[serde(default)]
        yaw: f64,
        /// Whether the object may change the ground.
        #[serde(default = "adapts")]
        adapt_terrain: bool,
    },
    ObjectMove {
        id: u64,
        position: [f64; 2],
        /// Turns the object in the same step, as a drag can.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        yaw: Option<f64>,
    },
    ObjectRotate {
        id: u64,
        yaw: f64,
    },
    ObjectDelete {
        id: u64,
    },
    /// Start collecting the following commands into one undo step (a drag, an agent batch).
    BeginGroup,
    /// Close the group.
    EndGroup,
    /// Close the group and take back everything it did.
    RollbackGroup,
    Undo,
    Redo,
}

fn adapts() -> bool {
    true
}

/// What a brush does to the samples under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Adds height. Void samples start from sea level.
    Raise,
    /// Removes height. Void samples start from sea level.
    Lower,
    /// Averages painted samples with their neighbours; void stays void.
    Smooth,
    /// Moves towards one height. Void samples start from sea level.
    Flatten,
    /// Makes samples void. Ignores hardness and strength.
    Erase,
}

/// Outline of the brush.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Circle,
    Square,
}

/// A brush moved along a line. Dabs are applied at equal distances along it, so the result does
/// not depend on how densely the line was sampled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub mode: Mode,
    /// Metres from the centre to the edge.
    pub radius: f64,
    /// Part of the radius, `0..=1`, that works at full strength before fading out.
    pub hardness: f64,
    pub shape: Shape,
    /// `0..=1`. One dab raises or lowers by at most this many metres, or closes this fraction
    /// of the gap when smoothing or flattening.
    pub strength: f64,
    /// World positions `[x, z]` in metres.
    pub points: Vec<[f64; 2]>,
    /// Height that flatten aims for; by default the height under the first point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// This stroke goes on from the previous command, which was a stroke with the same brush.
    /// Lets a drag be sent piece by piece with the same result as in one piece.
    #[serde(default)]
    pub continues: bool,
}

/// Why a command was refused. A refused command changes nothing.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("{0} must be a finite number")]
    NotFinite(&'static str),
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    #[error("a stroke needs between 1 and {MAX_POINTS} points")]
    PointCount,
    #[error("the stroke is too large for one command; use a smaller radius or a shorter stroke")]
    StrokeTooLarge,
    #[error("the map would exceed {MAX_CHUNKS} chunks")]
    MapFull,
    #[error("there is no matching stroke to continue")]
    NothingToContinue,
    #[error("a group is already open")]
    GroupOpen,
    #[error("no group is open")]
    NoGroup,
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
    #[error("there is no asset {0:?}")]
    UnknownAsset(String),
    #[error("there is no object {0}")]
    UnknownObject(u64),
    #[error("the foundation asset {0:?} is missing or is not a foundation")]
    MissingFoundation(String),
    #[error("{0:?} is a foundation; it comes with the asset that stands on it")]
    FoundationAlone(String),
    #[error("the map cannot hold more objects")]
    TooManyObjects,
}

pub(crate) fn within(
    name: &'static str,
    value: f64,
    min: f64,
    max: f64,
) -> Result<(), CommandError> {
    if !value.is_finite() {
        Err(CommandError::NotFinite(name))
    } else if value < min || value > max {
        Err(CommandError::OutOfRange(name))
    } else {
        Ok(())
    }
}

impl Stroke {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        within("radius", self.radius, RADIUS_RANGE.0, RADIUS_RANGE.1)?;
        within("hardness", self.hardness, 0.0, 1.0)?;
        within("strength", self.strength, 0.0, 1.0)?;
        if let Some(height) = self.height {
            let max = f64::from(MAX_HEIGHT);
            within("height", f64::from(height), -max, max)?;
        }
        if self.points.is_empty() || self.points.len() > MAX_POINTS {
            return Err(CommandError::PointCount);
        }
        for value in self.points.iter().flatten() {
            within("points", *value, -MAX_COORDINATE, MAX_COORDINATE)?;
        }
        Ok(())
    }

    /// Whether `other` paints with the same brush.
    pub(crate) fn same_brush(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.radius == other.radius
            && self.hardness == other.hardness
            && self.shape == other.shape
            && self.strength == other.strength
            && self.height == other.height
    }
}
