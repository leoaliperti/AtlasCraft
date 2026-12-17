//! The editable road graph: nodes, segments and the editing operations.
//!
//! Every operation is atomic: on error the network is left unchanged.
//! Loading validates the same limits as editing, so a hostile project file
//! cannot create a network the editor could not.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::geom::{self, add, dist, dot, scale, sub, unit};
use crate::roundabout;
use crate::stroke::{self, Point};

/// Width of one traffic lane in metres.
pub const LANE_WIDTH: f64 = 3.25;
/// Narrowest and widest footpath in metres.
pub const PATH_WIDTHS: std::ops::RangeInclusive<f64> = 0.9..=3.25;
/// Sidewalk width in metres unless the network or a node says otherwise.
pub const SIDEWALK_WIDTH: f64 = 1.5;
/// Accepted sidewalk widths in metres.
pub const SIDEWALK_WIDTHS: std::ops::RangeInclusive<f64> = 0.5..=10.0;
/// Accepted slope limits, as rise over run.
pub const MAX_SLOPES: std::ops::RangeInclusive<f64> = 0.001..=1.0;
/// Most lanes per direction.
pub const MAX_LANES: u8 = 3;

pub const MAX_NODES: usize = 20_000;
pub const MAX_SEGMENTS: usize = 40_000;
pub const MAX_ARMS: usize = 12;
pub const MAX_STROKE_POINTS: usize = 2_000;
/// Largest absolute x or z coordinate.
pub const MAX_COORDINATE: f64 = 1_000_000.0;
/// Largest absolute fixed elevation.
pub const MAX_ELEVATION: f64 = 20_000.0;
pub const MAX_LEVEL: i8 = 8;
/// Shortest and longest distance between the two nodes of a segment.
pub const SEGMENT_LENGTHS: std::ops::RangeInclusive<f64> = 1.0..=5_000.0;
/// Summed node-to-node length of all segments, in metres.
pub const MAX_TOTAL_LENGTH: f64 = 500_000.0;
/// Largest accepted size of a serialized network.
pub const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Arms of a node must be at least this many degrees apart.
pub const MIN_ARM_ANGLE_DEGREES: f64 = 15.0;
/// Largest snapping distance in metres.
pub const MAX_SNAP: f64 = 20.0;

/// Spacing of the polylines used to measure and intersect centre lines.
const CURVE_STEP: f64 = 2.0;
/// A footpath node this close to a road centre line is attached to that road.
const ON_LINE: f64 = 0.25;
/// Room left between two pavements that still counts as touching.
const JOIN_MARGIN: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SegmentId(pub u32);

/// Height of a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Elevation {
    /// Follows the terrain (plus the level offset).
    #[default]
    Auto,
    /// Absolute height in metres.
    Fixed(f64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// The road curves through the node; junction corners are rounded.
    #[default]
    Smooth,
    /// Sharp corner. Choosing it on a node with two arms makes them meet at 90 degrees.
    Square,
}

/// Sidewalk on one side of the road at a node. Left and right refer to the
/// direction from `a` to `b` of the segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Sidewalk {
    #[default]
    Off,
    /// The network-wide default width.
    Default,
    Width(f64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficSide {
    #[default]
    Right,
    Left,
}

/// A roundabout replacing the junction at a node.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Roundabout {
    /// Radius of the middle of the circulating carriageway.
    pub radius: f64,
    /// Width of the splitter island where it meets the ring.
    pub opening: f64,
    /// Distance from the ring at which arms start to split.
    pub splitter_length: f64,
    /// Ring lanes; `None` takes the widest entry.
    pub lanes: Option<u8>,
}

impl Roundabout {
    pub fn with_radius(radius: f64) -> Self {
        Self {
            radius,
            opening: 4.0,
            splitter_length: 12.0,
            lanes: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub position: Point,
    pub level: i8,
    pub elevation: Elevation,
    pub corner: CornerStyle,
    pub sidewalk_left: Sidewalk,
    pub sidewalk_right: Sidewalk,
    pub roundabout: Option<Roundabout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SegmentKind {
    /// `forward` lanes go from `a` to `b`; zero in one direction means one-way.
    Road {
        forward: u8,
        backward: u8,
    },
    Path {
        width: f64,
    },
}

impl SegmentKind {
    /// Width of the paved surface, sidewalks excluded.
    pub fn width(&self) -> f64 {
        match *self {
            Self::Road { forward, backward } => f64::from(forward + backward) * LANE_WIDTH,
            Self::Path { width } => width,
        }
    }

    pub fn is_path(&self) -> bool {
        matches!(self, Self::Path { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub a: NodeId,
    pub b: NodeId,
    pub kind: SegmentKind,
    /// Level of the segment away from its ends; only equal levels cross.
    pub level: i8,
}

impl Segment {
    pub fn other(&self, node: NodeId) -> NodeId {
        if self.a == node { self.b } else { self.a }
    }
}

/// Editable properties of a node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeProperties {
    pub level: i8,
    pub elevation: Elevation,
    pub corner: CornerStyle,
    pub sidewalk_left: Sidewalk,
    pub sidewalk_right: Sidewalk,
}

/// How a new stroke is added.
#[derive(Debug, Clone, Copy)]
pub struct StrokeSpec {
    pub kind: SegmentKind,
    pub level: i8,
    /// Distance within which the stroke joins existing nodes and roads.
    pub snap: f64,
    pub sidewalk_left: Sidewalk,
    pub sidewalk_right: Sidewalk,
}

impl StrokeSpec {
    pub fn new(kind: SegmentKind) -> Self {
        Self {
            kind,
            level: 0,
            snap: 4.0,
            sidewalk_left: Sidewalk::Off,
            sidewalk_right: Sidewalk::Off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RoadError {
    #[error("unknown node")]
    UnknownNode,
    #[error("unknown segment")]
    UnknownSegment,
    #[error("invalid value: {0}")]
    Invalid(&'static str),
    #[error("limit exceeded: {0}")]
    Limit(&'static str),
    #[error("two roads would leave a node almost on top of each other")]
    ArmsTooClose,
    #[error("roundabout does not fit: {0}")]
    Roundabout(&'static str),
    #[error("cannot read the road network: {0}")]
    Format(String),
}

#[derive(Debug, Clone, Deserialize)]
struct RawNetwork {
    nodes: BTreeMap<NodeId, Node>,
    segments: BTreeMap<SegmentId, Segment>,
    next_node: u32,
    next_segment: u32,
    traffic: TrafficSide,
    default_sidewalk: f64,
    #[serde(default)]
    max_slope: Option<f64>,
}

/// A footpath node lying `share` of the way along the centre line of `road`.
struct Anchor {
    node: NodeId,
    road: SegmentId,
    curve: [Point; 4],
    share: f64,
}

/// The road graph of a map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawNetwork")]
pub struct Network {
    nodes: BTreeMap<NodeId, Node>,
    segments: BTreeMap<SegmentId, Segment>,
    next_node: u32,
    next_segment: u32,
    traffic: TrafficSide,
    default_sidewalk: f64,
    /// Steepest grade (rise over run) roads may have; the ground is cut and filled for it.
    max_slope: Option<f64>,
    #[serde(skip)]
    adjacency: BTreeMap<NodeId, Vec<SegmentId>>,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::new(),
            segments: BTreeMap::new(),
            next_node: 0,
            next_segment: 0,
            traffic: TrafficSide::Right,
            default_sidewalk: SIDEWALK_WIDTH,
            max_slope: None,
            adjacency: BTreeMap::new(),
        }
    }
}

impl TryFrom<RawNetwork> for Network {
    type Error = RoadError;

    fn try_from(raw: RawNetwork) -> Result<Self, RoadError> {
        if raw.nodes.len() > MAX_NODES || raw.segments.len() > MAX_SEGMENTS {
            return Err(RoadError::Limit("network size"));
        }
        if raw.nodes.keys().any(|id| id.0 >= raw.next_node)
            || raw.segments.keys().any(|id| id.0 >= raw.next_segment)
        {
            return Err(RoadError::Invalid("id counter"));
        }
        check_sidewalk(Sidewalk::Width(raw.default_sidewalk))?;
        check_max_slope(raw.max_slope)?;
        let mut net = Network {
            max_slope: raw.max_slope,
            next_node: raw.next_node,
            next_segment: raw.next_segment,
            traffic: raw.traffic,
            default_sidewalk: raw.default_sidewalk,
            nodes: raw.nodes,
            ..Network::default()
        };
        for node in net.nodes.values() {
            check_node(node)?;
        }
        let mut total = 0.0;
        for (id, segment) in raw.segments {
            check_kind(segment.kind)?;
            check_level(segment.level)?;
            let (a, b) = (net.node(segment.a)?, net.node(segment.b)?);
            let length = dist(a.position, b.position);
            if segment.a == segment.b || !SEGMENT_LENGTHS.contains(&length) {
                return Err(RoadError::Invalid("segment length"));
            }
            total += length;
            net.link(id, segment);
        }
        if total > MAX_TOTAL_LENGTH || net.adjacency.values().any(|a| a.len() > MAX_ARMS) {
            return Err(RoadError::Limit("network size"));
        }
        // Older files joined footpaths to roads at shared nodes.
        net.separate_paths()?;
        Ok(net)
    }
}

fn check_point(p: Point) -> Result<(), RoadError> {
    let ok = |v: f64| v.is_finite() && v.abs() <= MAX_COORDINATE;
    if ok(p.x) && ok(p.z) {
        Ok(())
    } else {
        Err(RoadError::Invalid("coordinate"))
    }
}

fn check_level(level: i8) -> Result<(), RoadError> {
    if (-MAX_LEVEL..=MAX_LEVEL).contains(&level) {
        Ok(())
    } else {
        Err(RoadError::Invalid("level"))
    }
}

fn check_sidewalk(sidewalk: Sidewalk) -> Result<(), RoadError> {
    match sidewalk {
        Sidewalk::Width(w) if !SIDEWALK_WIDTHS.contains(&w) => {
            Err(RoadError::Invalid("sidewalk width"))
        }
        _ => Ok(()),
    }
}

fn check_max_slope(slope: Option<f64>) -> Result<(), RoadError> {
    match slope {
        Some(s) if !MAX_SLOPES.contains(&s) => Err(RoadError::Invalid("maximum slope")),
        _ => Ok(()),
    }
}

fn check_kind(kind: SegmentKind) -> Result<(), RoadError> {
    match kind {
        SegmentKind::Road { forward, backward }
            if forward > MAX_LANES || backward > MAX_LANES || forward + backward == 0 =>
        {
            Err(RoadError::Invalid("lane count"))
        }
        SegmentKind::Path { width } if !PATH_WIDTHS.contains(&width) => {
            Err(RoadError::Invalid("path width"))
        }
        _ => Ok(()),
    }
}

fn check_roundabout(r: &Roundabout) -> Result<(), RoadError> {
    if !(r.radius.is_finite() && r.radius > 0.0 && r.radius <= 200.0) {
        return Err(RoadError::Invalid("roundabout radius"));
    }
    if !(0.0..=15.0).contains(&r.opening) || !(3.0..=60.0).contains(&r.splitter_length) {
        return Err(RoadError::Invalid("splitter island size"));
    }
    if r.lanes.is_some_and(|l| l == 0 || l > MAX_LANES) {
        return Err(RoadError::Invalid("lane count"));
    }
    Ok(())
}

fn check_node(node: &Node) -> Result<(), RoadError> {
    check_point(node.position)?;
    check_level(node.level)?;
    if let Elevation::Fixed(h) = node.elevation
        && !(h.is_finite() && h.abs() <= MAX_ELEVATION)
    {
        return Err(RoadError::Invalid("elevation"));
    }
    check_sidewalk(node.sidewalk_left)?;
    check_sidewalk(node.sidewalk_right)?;
    node.roundabout.as_ref().map_or(Ok(()), check_roundabout)
}

/// Control points for [`Network::add_stroke`] from a streamlined path: line
/// ends, plus points along each arc no more than 30 degrees apart.
pub fn control_points(path: &[stroke::Segment]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    let mut push = |p: Point| {
        if out
            .last()
            .is_none_or(|&l| dist(l, p) >= *SEGMENT_LENGTHS.start())
        {
            out.push(p);
        }
    };
    for piece in path {
        match *piece {
            stroke::Segment::Line { from, to } => {
                push(from);
                push(to);
            }
            stroke::Segment::Arc {
                center,
                radius,
                start_angle,
                sweep,
            } => {
                let steps = (sweep.abs() / 30f64.to_radians()).ceil().clamp(1.0, 24.0);
                for i in 0..=steps as u32 {
                    let a = start_angle + sweep * f64::from(i) / steps;
                    push(geom::polar(center, radius, a));
                }
            }
        }
    }
    out
}

impl Network {
    pub fn new(traffic: TrafficSide) -> Self {
        Self {
            traffic,
            ..Self::default()
        }
    }

    /// Reads a network, refusing oversized or invalid input.
    pub fn from_json(json: &str) -> Result<Self, RoadError> {
        if json.len() > MAX_JSON_BYTES {
            return Err(RoadError::Limit("file size"));
        }
        serde_json::from_str(json).map_err(|e| RoadError::Format(e.to_string()))
    }

    pub fn to_json(&self) -> Result<String, RoadError> {
        serde_json::to_string(self).map_err(|e| RoadError::Format(e.to_string()))
    }

    pub fn traffic(&self) -> TrafficSide {
        self.traffic
    }

    pub fn set_traffic(&mut self, traffic: TrafficSide) {
        self.traffic = traffic;
    }

    pub fn default_sidewalk(&self) -> f64 {
        self.default_sidewalk
    }

    pub fn set_default_sidewalk(&mut self, width: f64) -> Result<(), RoadError> {
        check_sidewalk(Sidewalk::Width(width))?;
        self.default_sidewalk = width;
        Ok(())
    }

    pub fn max_slope(&self) -> Option<f64> {
        self.max_slope
    }

    pub fn set_max_slope(&mut self, slope: Option<f64>) -> Result<(), RoadError> {
        check_max_slope(slope)?;
        self.max_slope = slope;
        Ok(())
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes.iter().map(|(&id, n)| (id, n))
    }

    pub fn segments(&self) -> impl Iterator<Item = (SegmentId, &Segment)> {
        self.segments.iter().map(|(&id, s)| (id, s))
    }

    pub fn node(&self, id: NodeId) -> Result<&Node, RoadError> {
        self.nodes.get(&id).ok_or(RoadError::UnknownNode)
    }

    pub fn segment(&self, id: SegmentId) -> Result<&Segment, RoadError> {
        self.segments.get(&id).ok_or(RoadError::UnknownSegment)
    }

    /// Segments meeting at a node.
    pub fn arms(&self, node: NodeId) -> &[SegmentId] {
        self.adjacency.get(&node).map_or(&[], Vec::as_slice)
    }

    fn chord(&self, from: NodeId, to: NodeId) -> Point {
        match (self.nodes.get(&from), self.nodes.get(&to)) {
            (Some(a), Some(b)) => unit(sub(b.position, a.position)),
            _ => geom::pt(1.0, 0.0),
        }
    }

    /// Direction in which `segment` leaves `node`.
    pub(crate) fn tangent(&self, node: NodeId, segment: SegmentId) -> Point {
        let Some(s) = self.segments.get(&segment) else {
            return geom::pt(1.0, 0.0);
        };
        let own = self.chord(node, s.other(node));
        let smooth = self
            .nodes
            .get(&node)
            .is_some_and(|n| n.corner == CornerStyle::Smooth && n.roundabout.is_none());
        if !smooth {
            return own;
        }
        // The arm that best continues `id` straight on, if any does.
        let partner = |id: SegmentId, dir: Point| {
            self.arms(node)
                .iter()
                .filter(|&&o| o != id)
                .filter_map(|&o| {
                    let other = self.segments.get(&o)?;
                    let d = self.chord(node, other.other(node));
                    Some((o, d, dot(dir, d)))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2))
        };
        let Some((other, direction, cos)) = partner(segment, own) else {
            return own;
        };
        let through = self.arms(node).len() == 2
            || (cos < -0.7 && partner(other, direction).is_some_and(|p| p.0 == segment));
        if through {
            unit(sub(own, direction))
        } else {
            own
        }
    }

    /// Centre line of a segment with the directions its cross-sections follow. Segments
    /// that continue into each other share the direction at their common node.
    pub(crate) fn path(&self, id: SegmentId) -> Result<geom::Path, RoadError> {
        let s = self.segment(id)?;
        let (start, end) = (self.tangent(s.a, id), geom::neg(self.tangent(s.b, id)));
        Ok(geom::Path::new(self.centerline(id)?, start, end))
    }

    /// Centre line of a segment from `a` to `b`, as a polyline.
    pub fn centerline(&self, id: SegmentId) -> Result<Vec<Point>, RoadError> {
        self.polyline(id, CURVE_STEP)
    }

    fn curve(&self, id: SegmentId) -> Result<[Point; 4], RoadError> {
        let s = self.segment(id)?;
        let (p, q) = (self.node(s.a)?.position, self.node(s.b)?.position);
        let third = dist(p, q) / 3.0;
        Ok([
            p,
            add(p, scale(self.tangent(s.a, id), third)),
            add(q, scale(self.tangent(s.b, id), third)),
            q,
        ])
    }

    pub(crate) fn polyline(&self, id: SegmentId, step: f64) -> Result<Vec<Point>, RoadError> {
        let c = self.curve(id)?;
        let n = (dist(c[0], c[3]) * 1.2 / step).ceil().clamp(2.0, 4_000.0) as u32;
        Ok((0..=n)
            .map(|i| geom::cubic(c, f64::from(i) / f64::from(n)))
            .collect())
    }

    /// Sidewalk widths (left, right) of `segment` where it reaches `node`.
    pub(crate) fn sidewalk_widths(&self, segment: SegmentId, node: NodeId) -> (f64, f64) {
        let (Some(s), Some(n)) = (self.segments.get(&segment), self.nodes.get(&node)) else {
            return (0.0, 0.0);
        };
        if s.kind.is_path() {
            return (0.0, 0.0);
        }
        let width = |w: Sidewalk| match w {
            Sidewalk::Off => 0.0,
            Sidewalk::Default => self.default_sidewalk,
            Sidewalk::Width(w) => w,
        };
        let (left, right) = (width(n.sidewalk_left), width(n.sidewalk_right));
        // Two segments drawn head to head see each other's sides mirrored.
        let arms = self.arms(node);
        let mirrored = arms.len() == 2
            && arms[0].min(arms[1]) != segment
            && self
                .segments
                .get(&arms[0].min(arms[1]))
                .is_some_and(|r| (r.a == node) == (s.a == node));
        if mirrored {
            (right, left)
        } else {
            (left, right)
        }
    }

    fn link(&mut self, id: SegmentId, segment: Segment) {
        self.segments.insert(id, segment);
        for node in [segment.a, segment.b] {
            self.adjacency.entry(node).or_default().push(id);
        }
    }

    fn unlink(&mut self, id: SegmentId) -> Option<Segment> {
        let segment = self.segments.remove(&id)?;
        for node in [segment.a, segment.b] {
            if let Some(list) = self.adjacency.get_mut(&node) {
                list.retain(|&s| s != id);
            }
        }
        Some(segment)
    }

    fn connected(&self, a: NodeId, b: NodeId, level: i8) -> bool {
        self.arms(a).iter().any(|id| {
            self.segments
                .get(id)
                .is_some_and(|s| s.level == level && s.other(a) == b)
        })
    }

    /// Adds a segment unless it would be a loop or a duplicate.
    fn connect(&mut self, segment: Segment) -> Result<Option<SegmentId>, RoadError> {
        if segment.a == segment.b || self.connected(segment.a, segment.b, segment.level) {
            return Ok(None);
        }
        if self.segments.len() >= MAX_SEGMENTS {
            return Err(RoadError::Limit("segments"));
        }
        if [segment.a, segment.b]
            .iter()
            .any(|&n| self.arms(n).len() >= MAX_ARMS)
        {
            return Err(RoadError::Limit("roads at one node"));
        }
        let id = SegmentId(self.next_segment);
        self.next_segment = self
            .next_segment
            .checked_add(1)
            .ok_or(RoadError::Limit("ids"))?;
        self.link(id, segment);
        Ok(Some(id))
    }

    fn new_node(&mut self, node: Node) -> Result<NodeId, RoadError> {
        check_node(&node)?;
        if self.nodes.len() >= MAX_NODES {
            return Err(RoadError::Limit("nodes"));
        }
        let id = NodeId(self.next_node);
        self.next_node = self
            .next_node
            .checked_add(1)
            .ok_or(RoadError::Limit("ids"))?;
        self.nodes.insert(id, node);
        Ok(id)
    }

    /// Replaces `id` with two segments meeting at `node`.
    fn split_at(&mut self, id: SegmentId, node: NodeId) -> Result<Vec<SegmentId>, RoadError> {
        let Some(s) = self.unlink(id) else {
            return Err(RoadError::UnknownSegment);
        };
        let first = self.connect(Segment { b: node, ..s })?;
        let second = self.connect(Segment { a: node, ..s })?;
        Ok(first.into_iter().chain(second).collect())
    }

    /// A node on segment `id` at `position`, with inherited properties.
    fn node_on(&mut self, id: SegmentId, position: Point) -> Result<NodeId, RoadError> {
        let s = *self.segment(id)?;
        let (a, b) = (*self.node(s.a)?, *self.node(s.b)?);
        let t = (dist(a.position, position) / dist(a.position, b.position).max(1e-9)).min(1.0);
        let blend = |left: bool| {
            let (wa, wb) = (self.sidewalk_widths(id, s.a), self.sidewalk_widths(id, s.b));
            let (wa, wb) = if left { (wa.0, wb.0) } else { (wa.1, wb.1) };
            let (sa, sb) = if left {
                (a.sidewalk_left, b.sidewalk_left)
            } else {
                (a.sidewalk_right, b.sidewalk_right)
            };
            let w = wa + (wb - wa) * t;
            if sa == sb {
                sa
            } else if w < *SIDEWALK_WIDTHS.start() {
                Sidewalk::Off
            } else {
                Sidewalk::Width(w)
            }
        };
        let node = Node {
            position,
            level: s.level,
            elevation: Elevation::Auto,
            corner: CornerStyle::Smooth,
            sidewalk_left: blend(true),
            sidewalk_right: blend(false),
            roundabout: None,
        };
        self.new_node(node)
    }

    fn on_level(&self, node: NodeId, level: i8) -> bool {
        self.nodes.get(&node).is_some_and(|n| n.level == level)
            || self
                .arms(node)
                .iter()
                .any(|s| self.segments.get(s).is_some_and(|s| s.level == level))
    }

    /// Whether a footpath (`path`) or a road may use this node: the two never share one.
    /// A node without segments is still free.
    fn takes(&self, node: NodeId, path: bool) -> bool {
        let arms = self.arms(node);
        arms.is_empty()
            || arms.iter().any(|s| {
                self.segments
                    .get(s)
                    .is_some_and(|s| s.kind.is_path() == path)
            })
    }

    /// Gives the footpaths of every node shared with a road a node of their own, in place.
    fn separate_paths(&mut self) -> Result<(), RoadError> {
        let mixed: Vec<NodeId> = self
            .adjacency
            .keys()
            .copied()
            .filter(|&n| !self.arms(n).is_empty() && self.takes(n, true) && self.takes(n, false))
            .collect();
        for id in mixed {
            let node = *self.node(id)?;
            let own = self.new_node(Node {
                corner: CornerStyle::Smooth,
                sidewalk_left: Sidewalk::Off,
                sidewalk_right: Sidewalk::Off,
                roundabout: None,
                ..node
            })?;
            for arm in self.arms(id).to_vec() {
                if !self.segment(arm)?.kind.is_path() {
                    continue;
                }
                if let Some(mut s) = self.unlink(arm) {
                    if s.a == id {
                        s.a = own;
                    } else {
                        s.b = own;
                    }
                    self.link(arm, s);
                }
            }
        }
        Ok(())
    }

    /// Half the widest road (or footpath, when `path`) using a node on `level`.
    fn half_at(&self, node: NodeId, level: i8, path: bool) -> Option<f64> {
        self.arms(node)
            .iter()
            .filter_map(|id| self.segments.get(id))
            .filter(|s| s.level == level && s.kind.is_path() == path)
            .map(|s| s.kind.width() * 0.5)
            .reduce(f64::max)
    }

    /// Where an end of a stroke at `p` belongs when its pavement would touch what is already
    /// there, with the distance that counted as touching. Pavements are far wider than the
    /// snapping distance, and two that overlap without joining get different heights.
    fn pull(&self, p: Point, spec: &StrokeSpec) -> Result<Option<(Point, f64)>, RoadError> {
        let path = spec.kind.is_path();
        let node = self
            .nodes
            .iter()
            .filter_map(|(&id, n)| {
                let half = self.half_at(id, spec.level, path)?;
                // Nothing may join a roundabout inside its ring.
                let ring = n.roundabout.map_or(0.0, |r| r.radius + JOIN_MARGIN);
                let reach = join_reach(spec.snap, spec.kind, half).max(ring);
                let gap = dist(n.position, p);
                (gap <= reach).then_some((gap, n.position, reach))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, position, reach)) = node {
            return Ok(Some((position, reach)));
        }
        let mut best: Option<(f64, Point, f64, Segment)> = None;
        for (&id, s) in &self.segments {
            if s.level != spec.level || s.kind.is_path() != path {
                continue;
            }
            let reach = join_reach(spec.snap, spec.kind, s.kind.width() * 0.5);
            if !bounds_near(&self.curve(id)?, p, p, reach) {
                continue;
            }
            let (gap, _, foot) = geom::project(&self.polyline(id, CURVE_STEP)?, p);
            if gap <= reach && best.is_none_or(|b| gap < b.0) {
                best = Some((gap, foot, reach, *s));
            }
        }
        let Some((_, foot, reach, s)) = best else {
            return Ok(None);
        };
        // A junction does not fit right beside a node: use the node.
        let (a, b) = (self.node(s.a)?.position, self.node(s.b)?.position);
        let end = if dist(a, foot) <= dist(b, foot) { a } else { b };
        let target = if dist(end, foot) <= reach { end } else { foot };
        Ok(Some((target, reach)))
    }

    /// The points of a stroke with its two ends moved onto what they touch.
    fn pulled(&self, points: &[Point], spec: &StrokeSpec) -> Result<Vec<Point>, RoadError> {
        let mut out = points.to_vec();
        let Some(last) = out.len().checked_sub(1).filter(|&l| l > 0) else {
            return Ok(out);
        };
        let start = self.pull(points[0], spec)?;
        let end = self.pull(points[last], spec)?;
        // Points between an end and the place it moved to would double back.
        let kept = |i: usize, p: Point| {
            i == 0
                || i == last
                || [start, end]
                    .iter()
                    .flatten()
                    .all(|&(to, reach)| dist(to, p) > reach)
        };
        if let Some((to, _)) = start {
            out[0] = to;
        }
        if let Some((to, _)) = end {
            out[last] = to;
        }
        Ok(out
            .into_iter()
            .enumerate()
            .filter(|&(i, p)| kept(i, p))
            .map(|(_, p)| p)
            .collect())
    }

    /// The point on the centre line of the nearest road whose pavement or sidewalk is within
    /// `snap` of `p`.
    fn road_foot(&self, p: Point, level: i8, snap: f64) -> Result<Option<Point>, RoadError> {
        let mut best: Option<(f64, Point)> = None;
        for (&id, s) in &self.segments {
            if s.level != level || s.kind.is_path() {
                continue;
            }
            let (from, to) = (self.sidewalk_widths(id, s.a), self.sidewalk_widths(id, s.b));
            let half = s.kind.width() * 0.5 + from.0.max(from.1).max(to.0).max(to.1);
            if !bounds_near(&self.curve(id)?, p, p, half + snap) {
                continue;
            }
            let (gap, _, foot) = geom::project(&self.polyline(id, CURVE_STEP)?, p);
            if gap - half <= snap && best.is_none_or(|b| gap < b.0) {
                best = Some((gap, foot));
            }
        }
        Ok(best.map(|b| b.1))
    }

    /// Footpath nodes lying on a road centre line.
    fn anchors(&self) -> Result<Vec<Anchor>, RoadError> {
        let mut out = Vec::new();
        for (&node, n) in &self.nodes {
            if !self.takes(node, true) {
                continue;
            }
            for (&road, s) in &self.segments {
                if s.level != n.level || s.kind.is_path() {
                    continue;
                }
                let curve = self.curve(road)?;
                if !bounds_near(&curve, n.position, n.position, ON_LINE) {
                    continue;
                }
                let line = self.polyline(road, CURVE_STEP)?;
                let (gap, along, _) = geom::project(&line, n.position);
                if gap <= ON_LINE {
                    out.push(Anchor {
                        node,
                        road,
                        curve,
                        share: along / geom::length_of(&line).max(1e-9),
                    });
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Whether the segments at a node still have acceptable lengths and spacing.
    fn fits(&self, node: NodeId) -> bool {
        let min_cos = MIN_ARM_ANGLE_DEGREES.to_radians().cos();
        let mut dirs: Vec<(i8, Point)> = Vec::new();
        for id in self.arms(node) {
            let Some(s) = self.segments.get(id) else {
                continue;
            };
            let other = s.other(node);
            let (Ok(a), Ok(b)) = (self.node(node), self.node(other)) else {
                return false;
            };
            let dir = self.chord(node, other);
            if !SEGMENT_LENGTHS.contains(&dist(a.position, b.position))
                || dirs
                    .iter()
                    .any(|d| d.0 == s.level && dot(d.1, dir) > min_cos)
            {
                return false;
            }
            dirs.push((s.level, dir));
        }
        true
    }

    /// Moves a footpath node if its segments allow it: a road edit is never refused for a path.
    fn try_place(&mut self, id: NodeId, position: Point) {
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        let old = std::mem::replace(&mut n.position, position);
        if !self.fits(id)
            && let Some(n) = self.nodes.get_mut(&id)
        {
            n.position = old;
        }
    }

    /// Moves footpath ends along with the road centre lines they lay on.
    fn follow(&mut self, anchors: &[Anchor]) -> Result<(), RoadError> {
        for anchor in anchors {
            if !self.segments.contains_key(&anchor.road) || self.curve(anchor.road)? == anchor.curve
            {
                continue;
            }
            let line = self.polyline(anchor.road, CURVE_STEP)?;
            let (point, _) = geom::frame_at(&line, anchor.share * geom::length_of(&line));
            self.try_place(anchor.node, point);
        }
        Ok(())
    }

    /// Puts followed footpath ends exactly back on a road after its junctions changed.
    fn settle(&mut self, anchors: &[Anchor]) -> Result<(), RoadError> {
        for anchor in anchors {
            let Ok(node) = self.node(anchor.node).copied() else {
                continue;
            };
            let mut best: Option<(f64, Point)> = None;
            for (&id, s) in &self.segments {
                if s.level != node.level
                    || s.kind.is_path()
                    || !bounds_near(&self.curve(id)?, node.position, node.position, 1.0)
                {
                    continue;
                }
                let (gap, _, foot) = geom::project(&self.polyline(id, CURVE_STEP)?, node.position);
                if gap <= 1.0 && best.is_none_or(|b| gap < b.0) {
                    best = Some((gap, foot));
                }
            }
            if let Some((gap, foot)) = best
                && gap > 1e-6
            {
                self.try_place(anchor.node, foot);
            }
        }
        Ok(())
    }

    /// The existing node or segment point of its own kind the stroke should join, else a new
    /// node. An `end` of a footpath that reaches a road gets its node on the road's centre
    /// line, without joining the road.
    fn attach(&mut self, p: Point, spec: &StrokeSpec, end: bool) -> Result<NodeId, RoadError> {
        let path = spec.kind.is_path();
        let near = self
            .nodes
            .iter()
            .map(|(&id, n)| (id, dist(n.position, p)))
            .filter(|&(id, d)| {
                d <= spec.snap.max(1e-6) && self.on_level(id, spec.level) && self.takes(id, path)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((id, _)) = near {
            return Ok(id);
        }
        let mut best: Option<(f64, SegmentId, Point)> = None;
        for (&id, s) in &self.segments {
            if s.level != spec.level || s.kind.is_path() != path {
                continue;
            }
            // A curve strays from its chord by less than a third of its length.
            let (a, b) = (self.node(s.a)?.position, self.node(s.b)?.position);
            let snap = spec.snap.max(1e-6);
            let reach = dist(a, b) / 3.0 + snap;
            if geom::project(&[a, b], p).0 > reach || !bounds_near(&self.curve(id)?, p, p, snap) {
                continue;
            }
            let (gap, _, foot) = geom::project(&self.polyline(id, CURVE_STEP)?, p);
            if gap <= snap && best.is_none_or(|b| gap < b.0) {
                best = Some((gap, id, foot));
            }
        }
        if let Some((_, id, foot)) = best {
            let node = self.node_on(id, foot)?;
            self.split_at(id, node)?;
            return Ok(node);
        }
        let mut position = p;
        if path
            && end
            && let Some(foot) = self.road_foot(p, spec.level, spec.snap)?
        {
            let reach = spec.snap.max(*SEGMENT_LENGTHS.start());
            let shared = self
                .nodes
                .iter()
                .map(|(&id, n)| (id, dist(n.position, foot)))
                .filter(|&(id, d)| {
                    d <= reach && self.on_level(id, spec.level) && self.takes(id, true)
                })
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((id, _)) = shared {
                return Ok(id);
            }
            position = foot;
        }
        self.new_node(Node {
            position,
            level: spec.level,
            elevation: Elevation::Auto,
            corner: CornerStyle::Smooth,
            sidewalk_left: spec.sidewalk_left,
            sidewalk_right: spec.sidewalk_right,
            roundabout: None,
        })
    }

    /// Makes junctions wherever the queued segments touch others of their level.
    /// With `wide`, what a new pavement would touch joins it too, not only what its centre
    /// line comes within `snap` of.
    fn join_crossings(
        &mut self,
        mut queue: Vec<SegmentId>,
        snap: f64,
        wide: bool,
    ) -> Result<(), RoadError> {
        let snap = snap.max(*SEGMENT_LENGTHS.start());
        let mut budget = 4 * MAX_STROKE_POINTS;
        while let Some(id) = queue.pop() {
            let Some(&s) = self.segments.get(&id) else {
                continue;
            };
            budget = budget
                .checked_sub(1)
                .ok_or(RoadError::Limit("crossings in one edit"))?;
            let curve = self.curve(id)?;
            let line = self.polyline(id, CURVE_STEP)?;
            let ends = [s.a, s.b];
            let at_end = |p: Point, reach: f64| {
                ends.iter().any(|n| {
                    self.nodes
                        .get(n)
                        .is_some_and(|n| dist(n.position, p) <= reach)
                })
            };
            let reach_to = |other: SegmentKind| {
                if wide {
                    join_reach(snap, s.kind, other.width() * 0.5)
                } else {
                    snap
                }
            };
            // Nodes next to the ends are where the road comes from, not ones it runs into.
            let neighbour = |n: NodeId| {
                ends.iter().any(|&end| {
                    self.arms(end)
                        .iter()
                        .any(|a| self.segments.get(a).is_some_and(|a| a.other(end) == n))
                })
            };

            // An existing node lying on this segment.
            let on_line = self
                .nodes
                .iter()
                .filter(|(n, node)| {
                    !ends.contains(n)
                        && bounds_near(&curve, node.position, node.position, snap)
                        && self.on_level(**n, s.level)
                        && self.takes(**n, s.kind.is_path())
                })
                .find(|(n, node)| {
                    let gap = geom::project(&line, node.position).0;
                    let touching = wide
                        && !neighbour(**n)
                        && self
                            .half_at(**n, s.level, s.kind.is_path())
                            .is_some_and(|half| {
                                let reach = join_reach(snap, s.kind, half);
                                gap <= reach && !at_end(node.position, reach)
                            });
                    touching || (gap <= snap * 0.5 && !at_end(node.position, snap))
                })
                .map(|(&n, _)| n);
            if let Some(node) = on_line {
                queue.extend(self.split_at(id, node)?);
                continue;
            }

            // A crossing with another segment, away from shared nodes.
            let mut hit = None;
            'others: for (&other, o) in &self.segments {
                if other == id || o.level != s.level || o.kind.is_path() != s.kind.is_path() {
                    continue;
                }
                // Cheap rejection first: a curve strays from its chord by
                // less than a third of the chord length.
                let (p, q) = (self.node(o.a)?.position, self.node(o.b)?.position);
                if !bounds_near(&curve, p, q, dist(p, q) / 3.0)
                    || !boxes_overlap(&curve, &self.curve(other)?)
                {
                    continue;
                }
                let theirs = self.polyline(other, CURVE_STEP)?;
                for a in line.windows(2) {
                    for b in theirs.windows(2) {
                        if let Some((t, _)) = geom::segment_hit(a[0], a[1], b[0], b[1]) {
                            let p = geom::lerp(a[0], a[1], t);
                            let shared = [o.a, o.b].iter().any(|n| {
                                ends.contains(n)
                                    && self
                                        .nodes
                                        .get(n)
                                        .is_some_and(|n| dist(n.position, p) <= reach_to(o.kind))
                            });
                            if !shared {
                                hit = Some((other, p));
                                break 'others;
                            }
                        }
                    }
                }
            }
            let Some((other, p)) = hit else { continue };
            let o = *self.segment(other)?;
            let reach = reach_to(o.kind);
            let near_node = [o.a, o.b, s.a, s.b].into_iter().find(|n| {
                self.nodes
                    .get(n)
                    .is_some_and(|n| dist(n.position, p) <= reach)
            });
            let node = match near_node {
                Some(n) => n,
                None => self.node_on(other, p)?,
            };
            if node != o.a && node != o.b {
                queue.extend(self.split_at(other, node)?);
            }
            if node != s.a && node != s.b {
                queue.extend(self.split_at(id, node)?);
            } else {
                queue.push(id);
            }
        }
        Ok(())
    }

    /// Checks lengths, arm spacing and totals around the edited part.
    fn check_shape(&self) -> Result<(), RoadError> {
        let min_cos = MIN_ARM_ANGLE_DEGREES.to_radians().cos();
        let mut total = 0.0;
        for s in self.segments.values() {
            let length = dist(self.node(s.a)?.position, self.node(s.b)?.position);
            if !SEGMENT_LENGTHS.contains(&length) {
                return Err(RoadError::Invalid("segment length"));
            }
            total += length;
        }
        if total > MAX_TOTAL_LENGTH {
            return Err(RoadError::Limit("total road length"));
        }
        for (&node, arms) in &self.adjacency {
            let level_of = |id: &SegmentId| self.segments.get(id).map(|s| (s.level, s.other(node)));
            let dirs: Vec<(i8, Point)> = arms
                .iter()
                .filter_map(level_of)
                .map(|(level, to)| (level, self.chord(node, to)))
                .collect();
            for (i, a) in dirs.iter().enumerate() {
                if dirs[i + 1..]
                    .iter()
                    .any(|b| a.0 == b.0 && dot(a.1, b.1) > min_cos)
                {
                    return Err(RoadError::ArmsTooClose);
                }
            }
        }
        Ok(())
    }

    fn transaction<T>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, RoadError>,
    ) -> Result<T, RoadError> {
        let mut next = self.clone();
        let value = edit(&mut next)?;
        next.check_shape()?;
        *self = next;
        Ok(value)
    }

    fn remove_orphans(&mut self) {
        let adjacency = &self.adjacency;
        self.nodes
            .retain(|id, _| adjacency.get(id).is_some_and(|a| !a.is_empty()));
        self.adjacency.retain(|_, a| !a.is_empty());
    }

    /// Adds a road or path through `points`, snapping to what is already there
    /// and making junctions where it crosses roads of the same level.
    /// Returns the ids of the segments that did not exist before.
    pub fn add_stroke(
        &mut self,
        points: &[Point],
        spec: &StrokeSpec,
    ) -> Result<Vec<SegmentId>, RoadError> {
        check_kind(spec.kind)?;
        check_level(spec.level)?;
        check_sidewalk(spec.sidewalk_left)?;
        check_sidewalk(spec.sidewalk_right)?;
        if !(0.0..=MAX_SNAP).contains(&spec.snap) {
            return Err(RoadError::Invalid("snap distance"));
        }
        if points.len() > MAX_STROKE_POINTS {
            return Err(RoadError::Limit("stroke points"));
        }
        points.iter().try_for_each(|&p| check_point(p))?;
        let total = geom::length_of(points);
        if total > MAX_TOTAL_LENGTH {
            return Err(RoadError::Limit("total road length"));
        }
        // Joining by pavement width can ask for a shape that is refused; the stroke is
        // then taken as drawn, joining only within `spec.snap`.
        let wide = self
            .pulled(points, spec)
            .and_then(|points| self.draw(&points, spec, true));
        wide.or_else(|_| self.draw(points, spec, false))
    }

    fn draw(
        &mut self,
        points: &[Point],
        spec: &StrokeSpec,
        wide: bool,
    ) -> Result<Vec<SegmentId>, RoadError> {
        let first_new = self.next_segment;
        self.transaction(|net| {
            let mut previous: Option<NodeId> = None;
            for (i, &p) in points.iter().enumerate() {
                let too_close = previous.is_some_and(|n| {
                    net.nodes.get(&n).is_some_and(|n| {
                        dist(n.position, p) < spec.snap.max(*SEGMENT_LENGTHS.start())
                    })
                });
                // Keep the exact end of the stroke unless it is on top of the last node.
                if too_close && i + 1 != points.len() {
                    continue;
                }
                let node = net.attach(p, spec, i == 0 || i + 1 == points.len())?;
                if let Some(from) = previous
                    && let Some(id) = net.connect(Segment {
                        a: from,
                        b: node,
                        kind: spec.kind,
                        level: spec.level,
                    })?
                {
                    net.join_crossings(vec![id], spec.snap, wide)?;
                }
                previous = Some(node);
            }
            net.remove_orphans();
            let new: Vec<SegmentId> = net
                .segments
                .range(SegmentId(first_new)..)
                .map(|(&id, _)| id)
                .collect();
            if new.is_empty() {
                return Err(RoadError::Invalid("stroke adds no road"));
            }
            Ok(new)
        })
    }

    /// Splits a segment with a new node at the point of it closest to `near`.
    pub fn insert_node(&mut self, segment: SegmentId, near: Point) -> Result<NodeId, RoadError> {
        check_point(near)?;
        self.transaction(|net| {
            let (_, _, foot) = geom::project(&net.centerline(segment)?, near);
            let node = net.node_on(segment, foot)?;
            net.split_at(segment, node)?;
            Ok(node)
        })
    }

    /// Moves a node; roads that now cross at the same level get junctions.
    pub fn move_node(&mut self, id: NodeId, position: Point) -> Result<(), RoadError> {
        check_point(position)?;
        self.node(id)?;
        self.transaction(|net| {
            let road = net.takes(id, false);
            let anchors = if road { net.anchors()? } else { Vec::new() };
            if let Some(n) = net.nodes.get_mut(&id) {
                n.position = position;
            }
            net.follow(&anchors)?;
            // Refuse before intersecting over-long segments.
            net.check_shape()?;
            let arms = net.arms(id).to_vec();
            // A footpath end dropped on a road goes to its centre line.
            if !road && arms.len() == 1 {
                let level = net.node(id)?.level;
                if let Some(foot) = net.road_foot(position, level, 0.0)? {
                    net.try_place(id, foot);
                }
            }
            net.join_crossings(arms, 0.0, false)?;
            net.settle(&anchors)
        })
    }

    /// Deletes a node. A node joining two roads (or two paths) is dissolved:
    /// they become one segment with the lanes and level of the first. Otherwise
    /// every segment at the node is removed.
    pub fn delete_node(&mut self, id: NodeId) -> Result<(), RoadError> {
        self.node(id)?;
        self.transaction(|net| {
            let arms = net.arms(id).to_vec();
            let removed: Vec<Segment> = arms.iter().filter_map(|&s| net.unlink(s)).collect();
            if let [first, second] = removed[..]
                && std::mem::discriminant(&first.kind) == std::mem::discriminant(&second.kind)
            {
                // Keep the direction, and so the lanes, of the first segment.
                let (a, b) = if first.b == id {
                    (first.a, second.other(id))
                } else {
                    (second.other(id), first.b)
                };
                net.connect(Segment { a, b, ..first })?;
            }
            net.nodes.remove(&id);
            net.adjacency.remove(&id);
            net.remove_orphans();
            Ok(())
        })
    }

    pub fn delete_segment(&mut self, id: SegmentId) -> Result<(), RoadError> {
        self.unlink(id).ok_or(RoadError::UnknownSegment)?;
        self.remove_orphans();
        Ok(())
    }

    pub fn set_node(&mut self, id: NodeId, p: NodeProperties) -> Result<(), RoadError> {
        let old = *self.node(id)?;
        let node = Node {
            level: p.level,
            elevation: p.elevation,
            corner: p.corner,
            sidewalk_left: p.sidewalk_left,
            sidewalk_right: p.sidewalk_right,
            ..old
        };
        check_node(&node)?;
        self.transaction(|net| {
            net.nodes.insert(id, node);
            let turned_square =
                old.corner == CornerStyle::Smooth && node.corner == CornerStyle::Square;
            if turned_square && let [s, t] = net.arms(id)[..] {
                // The nearest point seeing both neighbours at 90 degrees lies
                // on the circle having them as diameter.
                let a = net.node(net.segment(s)?.other(id))?.position;
                let b = net.node(net.segment(t)?.other(id))?.position;
                let middle = geom::lerp(a, b, 0.5);
                let out = unit(sub(node.position, middle));
                let squared = geom::along(middle, out, dist(a, b) * 0.5);
                check_point(squared)?;
                let anchors = net.anchors()?;
                if let Some(n) = net.nodes.get_mut(&id) {
                    n.position = squared;
                }
                net.follow(&anchors)?;
                net.check_shape()?;
                net.join_crossings(vec![s, t], 0.0, false)?;
                net.settle(&anchors)?;
            }
            Ok(())
        })
    }

    pub fn set_segment(
        &mut self,
        id: SegmentId,
        kind: SegmentKind,
        level: i8,
    ) -> Result<(), RoadError> {
        check_kind(kind)?;
        check_level(level)?;
        self.segment(id)?;
        self.transaction(|net| {
            if let Some(s) = net.segments.get_mut(&id) {
                s.kind = kind;
                s.level = level;
            }
            net.separate_paths()?;
            net.join_crossings(vec![id], 0.0, false)
        })
    }

    /// Puts a roundabout on a junction, or removes it with `None`.
    pub fn set_roundabout(
        &mut self,
        id: NodeId,
        value: Option<Roundabout>,
    ) -> Result<(), RoadError> {
        self.node(id)?;
        if let Some(r) = &value {
            check_roundabout(r)?;
        }
        self.transaction(|net| {
            if let Some(n) = net.nodes.get_mut(&id) {
                n.roundabout = value;
            }
            if value.is_some() {
                roundabout::layout(net, id)?;
            }
            Ok(())
        })
    }
}

/// How far apart two centre lines still join: within `snap`, or where the pavements of a
/// stroke of `kind` and of something `half` wide on each side would touch.
fn join_reach(snap: f64, kind: SegmentKind, half: f64) -> f64 {
    snap.max(kind.width() * 0.5 + half + JOIN_MARGIN)
}

/// Whether the box around a curve, grown by `margin`, meets the box of `p`-`q`.
fn bounds_near(c: &[Point; 4], p: Point, q: Point, margin: f64) -> bool {
    let (min, max) = geom::bounding_box(c);
    p.x.max(q.x) >= min.x - margin
        && p.x.min(q.x) <= max.x + margin
        && p.z.max(q.z) >= min.z - margin
        && p.z.min(q.z) <= max.z + margin
}

fn boxes_overlap(a: &[Point; 4], b: &[Point; 4]) -> bool {
    let (min, max) = geom::bounding_box(b);
    bounds_near(a, min, max, 1e-6)
}
