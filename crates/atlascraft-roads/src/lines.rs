//! Centre lines of whole roads, for games and tools that follow a road rather than look at it.
//!
//! The graph cuts a road at every junction. Here the pieces are joined again wherever one road
//! plainly goes on, so a circuit stays one closed line even if other roads branch off it.

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{Network, NodeId, Segment, SegmentId, SegmentKind};
use crate::profile::{Profile, ProfilePoint};

/// How far a road may turn, in degrees, and still be the same road beyond a junction.
const STRAIGHT_ON: f64 = 45.0;
/// Distance from a junction at which the direction of a road is judged, in metres.
const LOOK: f64 = 8.0;

/// A road or path from one end to the other, or all the way round.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The segments it is made of, in order.
    pub segments: Vec<SegmentId>,
    /// Lanes as seen along the line, or the footpath.
    pub kind: SegmentKind,
    /// The end meets the beginning; the first point is not repeated.
    pub closed: bool,
    /// Points `[x, y, z]` along the middle, about every two metres.
    pub points: Vec<[f64; 3]>,
}

impl Line {
    /// Length on the ground plan, in metres.
    pub fn length(&self) -> f64 {
        let next = self.points.iter().cycle().skip(1);
        let edges = self.points.len().saturating_sub(usize::from(!self.closed));
        let flat = |(a, b): (&[f64; 3], &[f64; 3])| (a[0] - b[0]).hypot(a[2] - b[2]);
        self.points.iter().zip(next).take(edges).map(flat).sum()
    }
}

/// The kind of a segment for someone who enters it at `node`.
fn entering(segment: &Segment, node: NodeId) -> SegmentKind {
    match segment.kind {
        SegmentKind::Road { forward, backward } if segment.a != node => SegmentKind::Road {
            forward: backward,
            backward: forward,
        },
        kind => kind,
    }
}

fn reversed(kind: SegmentKind) -> SegmentKind {
    match kind {
        SegmentKind::Road { forward, backward } => SegmentKind::Road {
            forward: backward,
            backward: forward,
        },
        path => path,
    }
}

/// The direction a segment takes away from `node`.
fn heading(segment: &Segment, node: NodeId, points: &[ProfilePoint]) -> Option<[f64; 2]> {
    let length = points.last()?.distance;
    let (from, to) = match segment.a == node {
        true => (
            points.first()?,
            points
                .iter()
                .find(|p| p.distance >= LOOK)
                .or(points.last())?,
        ),
        false => (
            points.last()?,
            points
                .iter()
                .rev()
                .find(|p| length - p.distance >= LOOK)
                .or(points.first())?,
        ),
    };
    let way = [to.point.x - from.point.x, to.point.z - from.point.z];
    let size = way[0].hypot(way[1]);
    (size > 0.0).then(|| way.map(|v| v / size))
}

/// For each end of a segment, the segment that carries the road on.
fn continuations(network: &Network, profile: &Profile) -> BTreeMap<(NodeId, SegmentId), SegmentId> {
    let mut next = BTreeMap::new();
    for (id, node) in network.nodes() {
        // A roundabout ends every road that meets it: the middle is no road.
        if node.roundabout.is_some() {
            continue;
        }
        let arms: Vec<_> = network
            .arms(id)
            .iter()
            .filter_map(|&arm| {
                let segment = network.segment(arm).ok()?;
                let way = heading(segment, id, profile.segments.get(&arm)?)?;
                Some((arm, entering(segment, id), way))
            })
            .collect();
        let limit = if arms.len() == 2 { 180.0 } else { STRAIGHT_ON };
        let mut pairs = Vec::new();
        for (i, a) in arms.iter().enumerate() {
            for b in arms.iter().skip(i + 1) {
                let cosine = -(a.2[0] * b.2[0] + a.2[1] * b.2[1]);
                let turn = cosine.clamp(-1.0, 1.0).acos().to_degrees();
                if a.0 != b.0 && a.1 == reversed(b.1) && turn <= limit {
                    pairs.push((turn, a.0, b.0));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, a, b) in pairs {
            if !next.contains_key(&(id, a)) && !next.contains_key(&(id, b)) {
                next.insert((id, a), b);
                next.insert((id, b), a);
            }
        }
    }
    next
}

/// The centre lines of a network with the heights of `profile`, in the order of their lowest
/// segment, whose direction they take.
pub fn lines(network: &Network, profile: &Profile) -> Vec<Line> {
    let next = continuations(network, profile);
    let mut used = BTreeSet::new();
    let mut lines = Vec::new();
    for (first, segment) in network.segments() {
        if used.contains(&first) {
            continue;
        }
        // The segments met by going on from `first` through the node at one of its ends.
        let follow = |mut node: NodeId| {
            let mut met = Vec::new();
            let mut at = first;
            while let Some(&on) = next.get(&(node, at)) {
                if on == first {
                    return (met, true);
                }
                let Ok(segment) = network.segment(on) else {
                    break;
                };
                met.push((on, segment.a == node));
                node = segment.other(node);
                at = on;
            }
            (met, false)
        };
        let (ahead, closed) = follow(segment.b);
        let mut path = Vec::new();
        if !closed {
            let (behind, _) = follow(segment.a);
            path.extend(behind.into_iter().rev().map(|(id, along)| (id, !along)));
        }
        path.push((first, true));
        path.extend(ahead);
        let mut points: Vec<[f64; 3]> = Vec::new();
        for (id, along) in &path {
            used.insert(*id);
            let Some(piece) = profile.segments.get(id) else {
                continue;
            };
            let mut add = |p: &ProfilePoint| {
                let point = [p.point.x, p.height, p.point.z];
                let repeated = points
                    .last()
                    .is_some_and(|last| (last[0] - point[0]).hypot(last[2] - point[2]) < 0.01);
                if !repeated {
                    points.push(point);
                }
            };
            match along {
                true => piece.iter().for_each(&mut add),
                false => piece.iter().rev().for_each(&mut add),
            }
        }
        // A road that comes back to its start is a loop, however sharp the corner there.
        let closed = closed || meets(&points);
        if meets(&points) {
            points.pop();
        }
        lines.push(Line {
            segments: path.into_iter().map(|(id, _)| id).collect(),
            kind: segment.kind,
            closed,
            points,
        });
    }
    lines
}

fn meets(points: &[[f64; 3]]) -> bool {
    match (points.first(), points.last()) {
        (Some(a), Some(b)) => points.len() > 3 && (a[0] - b[0]).hypot(a[2] - b[2]) < 0.01,
        _ => false,
    }
}
