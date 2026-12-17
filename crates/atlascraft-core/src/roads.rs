//! The road network of a map: its commands, and what it does to the ground.
//!
//! The network is part of the [`crate::Document`]; everything else here is derived from it and
//! from the ground. The ground is composed in this order, each layer over the one before and
//! none written into it: painted terrain, river beds, road earthworks, object foundations.
//!
//! - Roads follow the ground after the rivers, and cross rivers, lakes and the sea on bridges.
//!   Their earthworks never raise ground that is under water, and embankments slope down to
//!   the shore.
//! - Objects stand on the ground after the roads, and never change the road bed itself.
//! - Lakes are filled over the ground before the roads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use atlascraft_roads::conform::{Earthworks, Footprint, Grid, MAX_REACH, Shore};
use atlascraft_roads::graph::{
    CornerStyle, Elevation, Network, NodeId, NodeProperties, Roundabout, SegmentId, SegmentKind,
    Sidewalk, StrokeSpec, TrafficSide,
};
use atlascraft_roads::mesh::{Material, Meshes};
use atlascraft_roads::profile::{ProfileIssue, ProfileOptions};
use atlascraft_roads::scene::{self, RoadGeometry, Warning};
use atlascraft_roads::stroke::{self, Point, StreamlineOptions};
use serde::{Deserialize, Serialize};

use crate::command::{Command, CommandError, within};
use crate::object::Solid;
use crate::scatter::Footprints;
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES, Chunk, ChunkKey, MAX_COORDINATE, Terrain};

/// Thickness of a bridge deck for collisions, in metres.
const DECK_DEPTH: f32 = 0.6;
/// Largest rise within one collision piece of a deck, so that it can be walked up.
const DECK_STEP: f64 = 0.2;
/// Footprints that differ by less than this leave a chunk as it was.
const SAME: f64 = 0.005;

fn one_lane() -> u8 {
    1
}

fn default_radius() -> f64 {
    15.0
}

fn default_snap() -> f64 {
    4.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WalkName {
    Off,
    /// The map's default width.
    Default,
}

/// A sidewalk: `"off"`, `"default"` or a width in metres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Walk {
    Named(WalkName),
    Width(f64),
}

impl Default for Walk {
    fn default() -> Self {
        Self::Named(WalkName::Off)
    }
}

impl From<Walk> for Sidewalk {
    fn from(walk: Walk) -> Self {
        match walk {
            Walk::Named(WalkName::Off) => Self::Off,
            Walk::Named(WalkName::Default) => Self::Default,
            Walk::Width(width) => Self::Width(width),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoName {
    Auto,
}

/// A node height: `"auto"` (follow the ground) or metres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Height {
    Named(AutoName),
    Metres(f64),
}

impl From<Height> for Elevation {
    fn from(height: Height) -> Self {
        match height {
            Height::Named(AutoName::Auto) => Self::Auto,
            Height::Metres(metres) => Self::Fixed(metres),
        }
    }
}

/// A road or footpath drawn through points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoadDraw {
    /// World positions `[x, z]` in metres.
    pub points: Vec<[f64; 2]>,
    /// Lanes from the first point towards the last.
    #[serde(default = "one_lane")]
    pub forward: u8,
    /// Lanes back. Zero in one direction makes a one-way road.
    #[serde(default = "one_lane")]
    pub backward: u8,
    /// Makes a footpath of this width instead of a road.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_width: Option<f64>,
    #[serde(default)]
    pub level: i8,
    /// Treats the points as a hand-drawn line and replaces it with straights and arcs;
    /// `0..=1`, how strongly. Without it the road goes through the points as given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<f64>,
    /// Tightest curve the smoothing may make, in metres.
    #[serde(default = "default_radius")]
    pub min_radius: f64,
    /// Distance within which the ends join existing nodes and roads.
    #[serde(default = "default_snap")]
    pub snap: f64,
    #[serde(default)]
    pub sidewalk_left: Walk,
    #[serde(default)]
    pub sidewalk_right: Walk,
}

fn point([x, z]: [f64; 2]) -> Point {
    Point { x, z }
}

fn check_position(p: [f64; 2]) -> Result<Point, CommandError> {
    for value in p {
        within("position", value, -MAX_COORDINATE, MAX_COORDINATE)?;
    }
    Ok(point(p))
}

/// What a road command created.
#[derive(Debug, Default)]
pub(crate) struct Created {
    pub(crate) segments: Vec<u32>,
    pub(crate) nodes: Vec<u32>,
}

/// Whether the command changes the road network.
pub(crate) fn is_road(command: &Command) -> bool {
    matches!(
        command,
        Command::RoadDraw(_)
            | Command::RoadInsertNode { .. }
            | Command::RoadMoveNode { .. }
            | Command::RoadDeleteNode { .. }
            | Command::RoadDeleteSegment { .. }
            | Command::RoadSetSegment { .. }
            | Command::RoadSetNode { .. }
            | Command::RoadRoundabout { .. }
            | Command::RoadRoundaboutRemove { .. }
            | Command::RoadSettings { .. }
    )
}

/// The network a road command leaves behind.
pub(crate) fn edit(
    network: &Network,
    command: &Command,
) -> Result<(Network, Created), CommandError> {
    let mut net = network.clone();
    let mut created = Created::default();
    match command {
        Command::RoadDraw(draw) => {
            if draw.points.len() > atlascraft_roads::graph::MAX_STROKE_POINTS {
                return Err(CommandError::PointCount);
            }
            let mut points = Vec::with_capacity(draw.points.len());
            for &p in &draw.points {
                points.push(check_position(p)?);
            }
            if let Some(strength) = draw.smoothing {
                within("smoothing", strength, 0.0, 1.0)?;
                within("min_radius", draw.min_radius, 0.0, 1000.0)?;
                let options = StreamlineOptions {
                    strength,
                    min_radius: draw.min_radius,
                };
                let path = stroke::streamline(&points, &options);
                points = atlascraft_roads::graph::control_points(&path);
            }
            if points.len() < 2 {
                return Err(CommandError::RoadPoints);
            }
            let kind = match draw.path_width {
                Some(width) => SegmentKind::Path { width },
                None => SegmentKind::Road {
                    forward: draw.forward,
                    backward: draw.backward,
                },
            };
            let spec = StrokeSpec {
                kind,
                level: draw.level,
                snap: draw.snap,
                sidewalk_left: draw.sidewalk_left.into(),
                sidewalk_right: draw.sidewalk_right.into(),
            };
            created.segments = net
                .add_stroke(&points, &spec)?
                .iter()
                .map(|s| s.0)
                .collect();
            let old: BTreeSet<NodeId> = network.nodes().map(|(id, _)| id).collect();
            created.nodes = net
                .nodes()
                .filter(|(id, _)| !old.contains(id))
                .map(|(id, _)| id.0)
                .collect();
        }
        Command::RoadInsertNode { segment, point, to } => {
            let near = check_position(*point)?;
            let node = net.insert_node(SegmentId(*segment), near)?;
            if let Some(to) = *to {
                net.move_node(node, check_position(to)?)?;
            }
            created.nodes = vec![node.0];
        }
        Command::RoadMoveNode { node, position } => {
            net.move_node(NodeId(*node), check_position(*position)?)?;
        }
        Command::RoadDeleteNode { node } => net.delete_node(NodeId(*node))?,
        Command::RoadDeleteSegment { segment } => net.delete_segment(SegmentId(*segment))?,
        Command::RoadSetSegment {
            segment,
            forward,
            backward,
            path_width,
            level,
        } => {
            let id = SegmentId(*segment);
            let old = *net.segment(id)?;
            let lanes = match old.kind {
                SegmentKind::Road { forward, backward } => (forward, backward),
                SegmentKind::Path { .. } => (1, 1),
            };
            let kind = match path_width {
                Some(width) => SegmentKind::Path { width: *width },
                None if forward.is_some() || backward.is_some() => SegmentKind::Road {
                    forward: forward.unwrap_or(lanes.0),
                    backward: backward.unwrap_or(lanes.1),
                },
                None => old.kind,
            };
            net.set_segment(id, kind, level.unwrap_or(old.level))?;
        }
        Command::RoadSetNode {
            node,
            level,
            elevation,
            corner,
            sidewalk_left,
            sidewalk_right,
        } => {
            let id = NodeId(*node);
            let old = *net.node(id)?;
            net.set_node(
                id,
                NodeProperties {
                    level: level.unwrap_or(old.level),
                    elevation: elevation.map_or(old.elevation, Elevation::from),
                    corner: corner.unwrap_or(old.corner),
                    sidewalk_left: sidewalk_left.map_or(old.sidewalk_left, Sidewalk::from),
                    sidewalk_right: sidewalk_right.map_or(old.sidewalk_right, Sidewalk::from),
                },
            )?;
        }
        Command::RoadRoundabout {
            node,
            radius,
            opening,
            splitter_length,
            lanes,
        } => {
            let id = NodeId(*node);
            // What is not given stays as it was.
            let mut value = net
                .node(id)?
                .roundabout
                .unwrap_or_else(|| Roundabout::with_radius(*radius));
            value.radius = *radius;
            value.opening = opening.unwrap_or(value.opening);
            value.splitter_length = splitter_length.unwrap_or(value.splitter_length);
            value.lanes = lanes.or(value.lanes);
            net.set_roundabout(id, Some(value))?;
        }
        Command::RoadRoundaboutRemove { node } => {
            let id = NodeId(*node);
            if net.node(id)?.roundabout.is_none() {
                return Err(CommandError::NoRoundabout(*node));
            }
            net.set_roundabout(id, None)?;
        }
        Command::RoadSettings {
            default_sidewalk,
            max_slope_percent,
            traffic,
        } => {
            if let Some(width) = default_sidewalk {
                net.set_default_sidewalk(*width)?;
            }
            if let Some(percent) = *max_slope_percent {
                within("max_slope_percent", percent, 0.0, 100.0)?;
                net.set_max_slope((percent > 0.0).then_some(percent / 100.0))?;
            }
            if let Some(side) = *traffic {
                net.set_traffic(side);
            }
        }
        _ => return Err(CommandError::OutOfRange("command")),
    }
    Ok((net, created))
}

/// Re-exported for the fields of [`Command`].
pub type Corner = CornerStyle;
pub type Side = TrafficSide;

/// The kinds of [`RoadWarning`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoadIssue {
    TooSteep,
    PathNeedsFill,
    RoundaboutSkipped,
    CrampedJunction,
    ShortSegment,
    NoPillar,
    /// The whole network could not be built.
    Unbuildable,
}

/// Something about the roads that is not as asked.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RoadWarning {
    /// Which kind of thing it is, for interfaces that word it themselves.
    #[serde(skip)]
    pub issue: RoadIssue,
    pub message: String,
    pub segment: Option<u32>,
    pub node: Option<u32>,
    /// World `[x, z]` to look at.
    pub position: [f64; 2],
}

/// What is derived from the network over the ground.
#[derive(Debug, Default)]
pub(crate) struct Layer {
    pub(crate) geometry: RoadGeometry,
    pub(crate) warnings: Vec<RoadWarning>,
    /// The footprints that can change each chunk.
    pub(crate) chunks: BTreeMap<ChunkKey, Vec<Footprint>>,
    pub(crate) meshes: BTreeMap<ChunkKey, Arc<Meshes>>,
    /// Every paved surface seen from above, bridges included.
    pub(crate) surface: Footprints,
    /// Chunks of ground the geometry was worked out from.
    pub(crate) reads: BTreeSet<ChunkKey>,
}

/// The ground as roads see it.
struct Ground<'a> {
    ground: &'a Terrain,
    water: &'a Terrain,
}

impl atlascraft_roads::Terrain for Ground<'_> {
    fn height(&self, x: f64, z: f64) -> Option<f64> {
        self.ground.height_at(x as f32, z as f32).map(f64::from)
    }

    fn water(&self, x: f64, z: f64) -> Option<f64> {
        let ground = self.height(x, z)?;
        let inland = self.water.height_at(x as f32, z as f32).map(f64::from);
        // Ground below sea level is under the sea.
        inland
            .filter(|w| *w > ground)
            .or((ground < 0.0).then_some(0.0))
    }
}

fn warnings(network: &Network, geometry: &RoadGeometry) -> Vec<RoadWarning> {
    let at_node = |id: NodeId| {
        network
            .node(id)
            .map_or([0.0; 2], |n| [n.position.x, n.position.z])
    };
    let at_segment = |id: SegmentId| {
        network
            .centerline(id)
            .ok()
            .and_then(|line| line.get(line.len() / 2).copied())
            .map_or([0.0; 2], |p| [p.x, p.z])
    };
    let segment = |issue, id: SegmentId, message: String| RoadWarning {
        issue,
        message,
        segment: Some(id.0),
        node: None,
        position: at_segment(id),
    };
    let node = |issue, id: NodeId, message: String| RoadWarning {
        issue,
        message,
        segment: None,
        node: Some(id.0),
        position: at_node(id),
    };
    let issues = geometry.profile.issues.iter().map(|issue| match *issue {
        ProfileIssue::TooSteep {
            segment: id,
            grade,
            limit,
        } => segment(
            RoadIssue::TooSteep,
            id,
            format!(
                "segment {} is {:.1}% steep, over the {:.1}% limit: its fixed or end heights \
                 are too far apart for its length",
                id.0,
                grade * 100.0,
                limit * 100.0
            ),
        ),
        ProfileIssue::PathNeedsFill { segment: id, fill } => segment(
            RoadIssue::PathNeedsFill,
            id,
            format!(
                "footpath {} stands up to {fill:.1} m above the ground, which paths do not fill",
                id.0
            ),
        ),
    });
    let others = geometry.warnings.iter().map(|warning| match warning {
        Warning::RoundaboutSkipped { node: id, reason } => node(
            RoadIssue::RoundaboutSkipped,
            *id,
            format!(
                "the roundabout at node {} is drawn as a plain junction: {reason}",
                id.0
            ),
        ),
        Warning::SimplifiedJunction(id) => node(
            RoadIssue::CrampedJunction,
            *id,
            format!(
                "the roads at node {} are too cramped for proper corners",
                id.0
            ),
        ),
        Warning::CrowdedSegment(id) => segment(
            RoadIssue::ShortSegment,
            *id,
            format!(
                "segment {} is too short for the junctions at its ends",
                id.0
            ),
        ),
        Warning::PillarSkipped(id) => segment(
            RoadIssue::NoPillar,
            *id,
            format!(
                "part of the bridge of segment {} has no room for a pillar",
                id.0
            ),
        ),
    });
    issues.chain(others).collect()
}

fn chunk_of(value: f64, span: f64) -> i32 {
    (value / span).floor() as i32
}

/// Adds the chunks within `margin` of a box.
fn chunks_around(
    low: [f64; 2],
    high: [f64; 2],
    margin: f64,
    span: f64,
) -> impl Iterator<Item = ChunkKey> {
    let xs = chunk_of(low[0] - margin, span)..=chunk_of(high[0] + margin, span);
    let zs = chunk_of(low[1] - margin, span)..=chunk_of(high[1] + margin, span);
    zs.flat_map(move |z| xs.clone().map(move |x| (x, z)))
}

/// Works out the geometry of a network over the ground (painted, with rivers) and its water.
pub(crate) fn build(
    network: &Network,
    ground: &Terrain,
    water: &Terrain,
) -> Result<Layer, CommandError> {
    let options = ProfileOptions {
        max_slope: network.max_slope(),
    };
    let geometry = scene::build(network, &Ground { ground, water }, options)?;
    let cell = f64::from(ground.cell_size());
    let span = cell * f64::from(CHUNK_SAMPLES);
    let mut layer = Layer {
        warnings: warnings(network, &geometry),
        ..Layer::default()
    };
    for footprint in &geometry.earthworks.footprints {
        let xs = footprint.triangle.map(|p| p[0]);
        let zs = footprint.triangle.map(|p| p[2]);
        let low = [xs[0].min(xs[1]).min(xs[2]), zs[0].min(zs[1]).min(zs[2])];
        let high = [xs[0].max(xs[1]).max(xs[2]), zs[0].max(zs[1]).max(zs[2])];
        for key in chunks_around(low, high, MAX_REACH, span) {
            layer.chunks.entry(key).or_default().push(*footprint);
        }
    }
    let mut meshes: BTreeMap<ChunkKey, Meshes> = BTreeMap::new();
    for (&material, mesh) in &geometry.meshes.0 {
        let (triangles, _) = mesh.indices.as_chunks::<3>();
        for triangle in triangles {
            let Some(corners) = corners(&mesh.positions, triangle) else {
                continue;
            };
            let centre = [0, 2].map(|a| (corners[0][a] + corners[1][a] + corners[2][a]) / 3.0);
            let key = (chunk_of(centre[0], span), chunk_of(centre[1], span));
            let part = meshes
                .entry(key)
                .or_default()
                .0
                .entry(material)
                .or_default();
            for p in corners {
                part.indices.push(part.positions.len() as u32);
                part.positions.push(p);
                let at = [p[0], p[2]];
                layer.reads.extend(chunks_around(at, at, 2.0 * cell, span));
            }
            let flat = matches!(
                material,
                Material::Marking | Material::Concrete | Material::Skirt
            );
            if !flat {
                layer
                    .surface
                    .add(corners.iter().map(|p| [p[0], p[2]]).collect());
            }
        }
    }
    layer.meshes = meshes.into_iter().map(|(k, m)| (k, Arc::new(m))).collect();
    layer.geometry = geometry;
    Ok(layer)
}

fn corners(positions: &[[f64; 3]], triangle: &[u32; 3]) -> Option<[[f64; 3]; 3]> {
    let [a, b, c] = triangle.map(|i| positions.get(i as usize).copied());
    Some([a?, b?, c?])
}

/// Chunks whose earthworks differ between two layers.
pub(crate) fn changed_chunks(old: &Layer, new: &Layer) -> BTreeSet<ChunkKey> {
    let same = |a: &[Footprint], b: &[Footprint]| {
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                a.cut_only == b.cut_only
                    && a.triangle
                        .iter()
                        .flatten()
                        .zip(b.triangle.iter().flatten())
                        .all(|(a, b)| (a - b).abs() < SAME)
            })
    };
    old.chunks
        .keys()
        .chain(new.chunks.keys())
        .filter(|key| match (old.chunks.get(key), new.chunks.get(key)) {
            (Some(a), Some(b)) => !same(a, b),
            _ => true,
        })
        .copied()
        .collect()
}

/// Which samples of a chunk are road bed.
pub(crate) type Bed = Arc<Vec<bool>>;

/// Height of the water standing on a sample of ground, the sea included.
fn standing(ground: f32, water: Option<f32>) -> Option<f32> {
    water
        .filter(|w| *w > ground)
        .or((ground < 0.0).then_some(0.0))
}

/// The nearest water to each sample of a chunk, as far as an embankment reaches. Empty when
/// there is no water around.
fn shores(ground: &Terrain, water: &Terrain, key: ChunkKey) -> Vec<Option<Shore>> {
    let cell = f64::from(ground.cell_size());
    let margin = (MAX_REACH / cell).ceil() as i32;
    let side = CHUNK_SAMPLES + 2 * margin;
    let first = [key.0, key.1].map(|k| k * CHUNK_SAMPLES - margin);
    let mut nearest: Vec<Option<Shore>> = vec![None; (side * side) as usize];
    let mut any = false;
    for (i, slot) in nearest.iter_mut().enumerate() {
        let (ix, iz) = (first[0] + i as i32 % side, first[1] + i as i32 / side);
        let level = ground
            .sample(ix, iz)
            .and_then(|h| standing(h, water.sample(ix, iz)));
        if let Some(level) = level {
            any = true;
            *slot = Some(Shore {
                distance: 0.0,
                level: f64::from(level),
            });
        }
    }
    if !any {
        return Vec::new();
    }
    // Two sweeps carry the nearest water over the grid, forwards and then backwards.
    let earlier: [(i32, i32); 4] = [(-1, 0), (-1, -1), (0, -1), (1, -1)];
    for turn in [1, -1] {
        for step in 0..side * side {
            let i = if turn > 0 {
                step
            } else {
                side * side - 1 - step
            };
            let (x, z) = (i % side, i / side);
            for (dx, dz) in earlier {
                let (nx, nz) = (x + turn * dx, z + turn * dz);
                if !(0..side).contains(&nx) || !(0..side).contains(&nz) {
                    continue;
                }
                let Some(mut found) = nearest.get((nz * side + nx) as usize).copied().flatten()
                else {
                    continue;
                };
                found.distance += cell * f64::from(dx * dx + dz * dz).sqrt();
                if let Some(slot) = nearest.get_mut(i as usize)
                    && found.distance <= MAX_REACH
                    && slot.is_none_or(|old| found.distance < old.distance)
                {
                    *slot = Some(found);
                }
            }
        }
    }
    (0..CHUNK_LEN as i32)
        .map(|i| {
            let (x, z) = (i % CHUNK_SAMPLES + margin, i / CHUNK_SAMPLES + margin);
            nearest.get((z * side + x) as usize).copied().flatten()
        })
        .collect()
}

/// The chunks whose grading can change with the ground or the water of `changed`: the road
/// chunks within an embankment's reach of one of them.
pub(crate) fn beside(layer: &Layer, cell: f32, changed: &BTreeSet<ChunkKey>) -> Vec<ChunkKey> {
    let span = f64::from(cell) * f64::from(CHUNK_SAMPLES);
    let reach = (MAX_REACH / span).ceil() as i32;
    layer
        .chunks
        .keys()
        .filter(|road| {
            changed
                .iter()
                .any(|key| (key.0 - road.0).abs() <= reach && (key.1 - road.1).abs() <= reach)
        })
        .copied()
        .collect()
}

/// One chunk of `ground` with the road earthworks applied, and the road bed in it. Ground under
/// water is never raised.
pub(crate) fn grade(
    layer: &Layer,
    ground: &Terrain,
    water: &Terrain,
    key: ChunkKey,
) -> (Option<Arc<Chunk>>, Option<Bed>) {
    let Some(chunk) = ground.chunk(key) else {
        return (None, None);
    };
    let Some(footprints) = layer.chunks.get(&key) else {
        return (Some(Arc::clone(chunk)), None);
    };
    let works = Earthworks {
        footprints: footprints.clone(),
        ..layer.geometry.earthworks
    };
    let cell = f64::from(ground.cell_size());
    let span = cell * f64::from(CHUNK_SAMPLES);
    let grid = Grid {
        origin: point([f64::from(key.0) * span, f64::from(key.1) * span]),
        spacing: cell,
        side: CHUNK_SAMPLES as usize,
    };
    let heights: Vec<f64> = (0..CHUNK_LEN)
        .map(|i| chunk.get(i).map_or(f64::NAN, f64::from))
        .collect();
    let surface = water.chunk(key);
    let shores = shores(ground, water, key);
    let mut graded: Option<Chunk> = None;
    let mut bed = vec![false; CHUNK_LEN];
    for (i, sample) in works.grade(grid, &heights, &shores).into_iter().enumerate() {
        let Some(old) = chunk.get(i) else {
            continue;
        };
        let new = sample.height as f32;
        let wet = standing(old, surface.and_then(|w| w.get(i))).is_some();
        if wet && new > old {
            continue;
        }
        if let Some(slot) = bed.get_mut(i) {
            *slot = sample.bed;
        }
        if new != old {
            graded
                .get_or_insert_with(|| (**chunk).clone())
                .set(i, Some(new));
        }
    }
    let bed = bed.contains(&true).then(|| Arc::new(bed));
    (
        Some(graded.map_or_else(|| Arc::clone(chunk), Arc::new)),
        bed,
    )
}

/// How far a road may be for a thing to turn towards it, in metres.
const FACING_REACH: f64 = 40.0;
/// Side of the squares road pieces are looked up in.
const LINE_SQUARE: f64 = 48.0;

/// A straight piece of a centre line.
type Piece = ([f64; 2], [f64; 2]);

/// The centre lines of the roads, for finding the nearest one.
pub(crate) struct RoadLines {
    squares: BTreeMap<(i32, i32), Vec<Piece>>,
}

impl RoadLines {
    pub(crate) fn new(geometry: &RoadGeometry) -> Self {
        let mut squares: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for points in geometry.profile.segments.values() {
            for pair in points.windows(2) {
                let &[a, b] = pair else { continue };
                let (a, b) = ([a.point.x, a.point.z], [b.point.x, b.point.z]);
                let low = [a[0].min(b[0]), a[1].min(b[1])];
                let high = [a[0].max(b[0]), a[1].max(b[1])];
                for key in chunks_around(low, high, 0.0, LINE_SQUARE) {
                    squares.entry(key).or_default().push((a, b));
                }
            }
        }
        Self { squares }
    }

    /// The yaw, in degrees, that turns the front of a thing at `p` to the nearest road.
    pub(crate) fn facing(&self, p: [f64; 2]) -> Option<f64> {
        chunks_around(p, p, FACING_REACH, LINE_SQUARE)
            .filter_map(|key| self.squares.get(&key))
            .flatten()
            .map(|&(a, b)| {
                let along = [b[0] - a[0], b[1] - a[1]];
                let long = (along[0] * along[0] + along[1] * along[1]).max(f64::MIN_POSITIVE);
                let t =
                    (((p[0] - a[0]) * along[0] + (p[1] - a[1]) * along[1]) / long).clamp(0.0, 1.0);
                let to = [a[0] + along[0] * t - p[0], a[1] + along[1] * t - p[1]];
                (to[0].hypot(to[1]), to)
            })
            .filter(|(distance, _)| *distance <= FACING_REACH)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, [x, z])| x.atan2(z).to_degrees().rem_euclid(360.0))
    }
}

/// Splits a deck triangle until each piece is nearly level, and adds them as solids.
fn deck(triangle: [[f64; 3]; 3], depth: u8, into: &mut Vec<Solid>) {
    let [a, b, c] = triangle;
    let low = a[1].min(b[1]).min(c[1]);
    let high = a[1].max(b[1]).max(c[1]);
    if high - low > DECK_STEP && depth < 4 {
        let mid = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|i| (p[i] + q[i]) * 0.5);
        let (ab, bc, ca) = (mid(a, b), mid(b, c), mid(c, a));
        for piece in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
            deck(piece, depth + 1, into);
        }
        return;
    }
    let top = ((a[1] + b[1] + c[1]) / 3.0) as f32;
    into.push(Solid {
        polygon: triangle.map(|p| [p[0] as f32, p[2] as f32]).to_vec(),
        bottom: top - DECK_DEPTH,
        top,
    });
}

/// Bridge decks and pillars, for collisions. Roads on the ground are walked on as ground.
pub(crate) fn solids(geometry: &RoadGeometry, into: &mut Vec<Solid>) {
    for &triangle in &geometry.decks {
        deck(triangle, 0, into);
    }
    for pillar in &geometry.pillars {
        let (p, h) = (pillar.centre, pillar.half);
        let polygon = [(-h, -h), (h, -h), (h, h), (-h, h)]
            .map(|(x, z)| [(p.x + x) as f32, (p.z + z) as f32])
            .to_vec();
        into.push(Solid {
            polygon,
            bottom: pillar.bottom as f32,
            top: pillar.top as f32,
        });
    }
}
