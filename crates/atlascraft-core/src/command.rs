//! The commands that change a document, as sent by the GUI, the CLI and MCP.
//!
//! ```json
//! {"type": "stroke", "mode": "raise", "radius": 8, "hardness": 0.5, "shape": "circle",
//!  "strength": 0.5, "points": [[0, 0], [20, 5]]}
//! {"type": "undo"}
//! ```

use serde::{Deserialize, Serialize};

use crate::places::{MAX_CORNERS, MAX_ZONE_NAME, MAX_ZONES};
use crate::roads::{Corner, Height, RoadDraw, Side, Walk};
use crate::scatter::{MAX_PAINTED, MAX_PRESET_ASSETS, MAX_PRESETS, MAX_SCATTERED, Preset};
use crate::surface::Surface;
use crate::terrain::{MAX_CHUNKS, MAX_COORDINATE, MAX_HEIGHT};
use crate::water::{LakeProblem, MAX_LAKES, MAX_RIVER_CUT, MAX_RIVER_POINTS};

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
    /// A river from its source (the first point) to its mouth.
    RiverAdd {
        points: Vec<[f64; 2]>,
        width: f64,
        depth: f64,
    },
    RiverDelete {
        id: u64,
    },
    /// Fill the basin around `point` up to `level`.
    LakeAdd {
        point: [f64; 2],
        level: f32,
    },
    LakeDelete {
        id: u64,
    },
    /// Save a brush preset in the project, replacing one of the same name.
    BrushPresetCreate(Preset),
    BrushPresetDelete {
        name: String,
    },
    /// Paint instances with a preset along a stroke.
    BrushPaint {
        preset: String,
        points: Vec<[f64; 2]>,
        radius: f64,
        #[serde(default)]
        seed: u64,
    },
    /// Remove painted instances, and objects painted with a preset, near a stroke.
    ScatterErase {
        points: Vec<[f64; 2]>,
        radius: f64,
        /// Only what this preset painted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preset: Option<String>,
    },
    /// Draw a road or footpath. It makes junctions where it meets roads of the same level.
    RoadDraw(RoadDraw),
    /// Split a segment with a new node at the point of it closest to `point`.
    RoadInsertNode {
        segment: u32,
        point: [f64; 2],
        /// Where the new node is then moved, to shape a curve in the same step.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<[f64; 2]>,
    },
    RoadMoveNode {
        node: u32,
        position: [f64; 2],
    },
    /// A node joining two roads is dissolved; otherwise its roads are removed with it.
    RoadDeleteNode {
        node: u32,
    },
    RoadDeleteSegment {
        segment: u32,
    },
    /// Changes what is given of one segment.
    RoadSetSegment {
        segment: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forward: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backward: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_width: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<i8>,
    },
    /// Changes what is given of one node.
    RoadSetNode {
        node: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<i8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elevation: Option<Height>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        corner: Option<Corner>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sidewalk_left: Option<Walk>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sidewalk_right: Option<Walk>,
    },
    /// Put a roundabout on a junction, or change the one there.
    RoadRoundabout {
        node: u32,
        radius: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opening: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        splitter_length: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lanes: Option<u8>,
    },
    RoadRoundaboutRemove {
        node: u32,
    },
    /// Settings of the whole road network; what is not given stays.
    RoadSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_sidewalk: Option<f64>,
        /// Steepest road grade in percent; 0 turns the limit off.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_slope_percent: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        traffic: Option<Side>,
    },
    /// Cover the ground, and the roads on it, with a surface along a stroke.
    SurfacePaint {
        surface: Surface,
        points: Vec<[f64; 2]>,
        radius: f64,
    },
    /// Take the painted surfaces off along a stroke.
    SurfaceErase {
        points: Vec<[f64; 2]>,
        radius: f64,
    },
    /// Set where play starts, replacing an earlier start.
    StartSet {
        position: [f64; 2],
        /// Degrees around +Y: 0 faces +Z, 90 faces +X.
        #[serde(default)]
        yaw: f64,
    },
    StartRemove,
    /// Set the outline that play should stay inside, replacing an earlier one.
    BoundsSet {
        points: Vec<[f64; 2]>,
    },
    BoundsRemove,
    /// Give an area a name.
    ZoneAdd {
        name: String,
        points: Vec<[f64; 2]>,
    },
    /// Changes what is given of one zone.
    ZoneSet {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        points: Option<Vec<[f64; 2]>>,
    },
    ZoneDelete {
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
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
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
    #[error("a river needs between 2 and {MAX_RIVER_POINTS} points")]
    RiverPoints,
    #[error("a river must be 1 m to 20 km long")]
    RiverLength,
    #[error("the map cannot hold more or longer rivers")]
    TooManyRivers,
    #[error("there is no river {0}")]
    UnknownRiver(u64),
    #[error(
        "the river would have to cut {0:.0} m into the ground, more than {MAX_RIVER_CUT} m; \
         water flows from the first point to the last, so draw it downhill or around the high ground"
    )]
    RiverCut(f32),
    #[error("there is no painted ground along the river")]
    RiverOffMap,
    #[error("a map holds at most {MAX_LAKES} lakes")]
    TooManyLakes,
    #[error("there is no lake {0}")]
    UnknownLake(u64),
    #[error("cannot make the lake: {0}")]
    Lake(#[from] LakeProblem),
    #[error(transparent)]
    Road(#[from] atlascraft_roads::graph::RoadError),
    #[error("a road needs at least two different points")]
    RoadPoints,
    #[error("there is no roundabout at node {0}")]
    NoRoundabout(u32),
    #[error("a preset name is 1 to 64 characters of a-z, 0-9 and _")]
    PresetName,
    #[error("a preset needs 1 to {MAX_PRESET_ASSETS} assets")]
    PresetAssets,
    #[error("{0:?} is a built-in preset; choose another name")]
    BuiltinPreset(String),
    #[error("a map holds at most {MAX_PRESETS} presets")]
    TooManyPresets,
    #[error("there is no brush preset {0:?}")]
    UnknownPreset(String),
    #[error(
        "one command would paint too much (limit {MAX_PAINTED} instances); use a smaller radius, \
         a shorter stroke or a lower density"
    )]
    PaintTooLarge,
    #[error("the map cannot hold more than {MAX_SCATTERED} instances or their assets")]
    TooManyInstances,
    #[error("an outline needs between 3 and {MAX_CORNERS} corners")]
    OutlineCorners,
    #[error("the outline must not cross or touch itself and must enclose at least 1 square metre")]
    OutlineShape,
    #[error(
        "a zone name is 1 to {MAX_ZONE_NAME} characters without line breaks or spaces around it"
    )]
    ZoneName,
    #[error("a map holds at most {MAX_ZONES} zones")]
    TooManyZones,
    #[error("there is no zone {0}")]
    UnknownZone(u64),
    #[error("the map has no start")]
    NoStart,
    #[error("the map has no bounds")]
    NoBounds,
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
