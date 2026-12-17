//! Geometry of a junction with any number of arms.
//!
//! Every arm is cut far enough from the node that the edges of neighbouring
//! arms have already met; the cuts are then joined corner by corner.

use std::collections::BTreeMap;

use crate::geom::{self, add, along, angle, dist, perp, scale};
use crate::graph::{CornerStyle, Network, NodeId, RoadError, SegmentId};
use crate::stroke::Point;

/// Extra length beyond the meeting point of two edges, rounding the corner.
const CORNER_RADIUS: f64 = 2.0;
/// Length of the transition where only the width or lanes change.
const TRANSITION: f64 = 3.0;
const CORNER_STEPS: u32 = 6;
/// An arm is never cut beyond this share of its segment.
const MAX_CUT_SHARE: f64 = 0.45;

/// A point of an outline that knows which arm heights it blends.
#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    pub point: Point,
    /// Indices into [`Junction::arms`] and the share of the second one.
    pub arms: (usize, usize),
    pub blend: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Arm {
    pub segment: SegmentId,
    /// Arc length of the segment, from the node, that the junction replaces.
    pub cut: f64,
    pub half_width: f64,
}

#[derive(Debug, Clone)]
pub struct Junction {
    pub node: NodeId,
    pub center: Point,
    /// Arms in order of increasing `atan2(z, x)`.
    pub arms: Vec<Arm>,
    /// Outline of the carriageway.
    pub polygon: Vec<Vertex>,
    /// Sidewalks around the corners, as matching (inner, outer) points.
    pub sidewalks: Vec<Vec<(Vertex, Point)>>,
    /// The arms were too cramped for proper corners; the outline is their hull.
    pub simplified: bool,
}

struct Side {
    segment: SegmentId,
    half: f64,
    /// Sidewalk widths on the increasing and decreasing angle sides.
    walk: (f64, f64),
    dir: Point,
    /// Centre line starting at the node.
    line: Vec<Point>,
}

/// True when the node needs a junction surface.
fn is_junction(network: &Network, node: NodeId) -> bool {
    let Ok(n) = network.node(node) else {
        return false;
    };
    match *network.arms(node) {
        [s, t] => {
            let kind = |id| network.segment(id).map(|s| s.kind).ok();
            n.corner == CornerStyle::Square || kind(s) != kind(t)
        }
        ref arms => arms.len() > 2,
    }
}

/// Junction surface of a node, or `None` where segments simply continue.
/// Roundabout nodes are handled by [`crate::roundabout`].
pub fn layout(network: &Network, node: NodeId) -> Result<Option<Junction>, RoadError> {
    let n = *network.node(node)?;
    if !is_junction(network, node) {
        return Ok(None);
    }
    let mut sides = Vec::new();
    for &id in network.arms(node) {
        let segment = network.segment(id)?;
        let mut line = network.centerline(id)?;
        let outward_is_forward = segment.a == node;
        if !outward_is_forward {
            line.reverse();
        }
        let (left, right) = network.sidewalk_widths(id, node);
        // "Right" of the a-to-b direction is the increasing angle side.
        let walk = if outward_is_forward {
            (right, left)
        } else {
            (left, right)
        };
        sides.push(Side {
            segment: id,
            half: segment.kind.width() * 0.5,
            walk,
            dir: network.tangent(node, id),
            line,
        });
    }
    sides.sort_by(|a, b| angle(a.dir).total_cmp(&angle(b.dir)));

    let count = sides.len();
    let next = |i: usize| (i + 1) % count;
    let corner_size = match count {
        2 if n.corner == CornerStyle::Square => 0.1,
        2 => TRANSITION,
        _ => CORNER_RADIUS,
    };
    // How far along each arm the outer edges of neighbours cross.
    let mut setback = vec![0.0_f64; count];
    for i in 0..count {
        let j = next(i);
        let (a, b) = (&sides[i], &sides[j]);
        let p = scale(perp(a.dir), a.half + a.walk.0);
        let q = scale(perp(b.dir), -(b.half + b.walk.1));
        if let Some((t, s)) = geom::line_hit(p, a.dir, q, b.dir) {
            let turn = (angle(b.dir) - angle(a.dir)).rem_euclid(std::f64::consts::TAU);
            if turn < std::f64::consts::PI {
                setback[i] = setback[i].max(t);
                setback[j] = setback[j].max(s);
            }
        }
    }
    let arms: Vec<Arm> = sides
        .iter()
        .zip(&setback)
        .map(|(side, &back)| Arm {
            segment: side.segment,
            cut: (back + corner_size).min(geom::length_of(&side.line) * MAX_CUT_SHARE),
            half_width: side.half,
        })
        .collect();

    // Cross-section of every arm at its cut.
    let frames: Vec<(Point, Point)> = sides
        .iter()
        .zip(&arms)
        .map(|(side, arm)| {
            // The same cross-section the segment ends on.
            let path = network.path(side.segment)?;
            if network.segment(side.segment)?.a == node {
                Ok(path.frame_at(arm.cut))
            } else {
                let (point, dir) = path.frame_at(path.length() - arm.cut);
                Ok((point, geom::neg(dir)))
            }
        })
        .collect::<Result<_, RoadError>>()?;
    let edge = |i: usize, offset: f64| along(frames[i].0, perp(frames[i].1), offset);

    let mut polygon = Vec::new();
    let mut sidewalks = Vec::new();
    for i in 0..count {
        let j = next(i);
        let (a, b) = (&sides[i], &sides[j]);
        for offset in [-a.half, a.half] {
            polygon.push(Vertex {
                point: edge(i, offset),
                arms: (i, i),
                blend: 0.0,
            });
        }
        // Corner curve from the edge of `off_a` to the edge of `off_b`.
        let curve = |off_a: f64, off_b: f64| -> Vec<(Point, f64)> {
            let start = edge(i, off_a);
            let end = edge(j, -off_b);
            let control = geom::line_hit(
                scale(perp(a.dir), off_a),
                a.dir,
                scale(perp(b.dir), -off_b),
                b.dir,
            )
            .filter(|&(t, s)| {
                let reach = a.half.max(b.half) * 2.0;
                (-reach..=arms[i].cut).contains(&t) && (-reach..=arms[j].cut).contains(&s)
            })
            .map_or(geom::lerp(start, end, 0.5), |(t, _)| {
                add(n.position, along(scale(perp(a.dir), off_a), a.dir, t))
            });
            if n.corner == CornerStyle::Square {
                return vec![(start, 0.0), (control, 0.5), (end, 1.0)];
            }
            (0..=CORNER_STEPS)
                .map(|k| {
                    let t = f64::from(k) / f64::from(CORNER_STEPS);
                    (geom::quadratic(start, control, end, t), t)
                })
                .collect()
        };
        let inner = curve(a.half, b.half);
        for &(point, blend) in &inner[1..inner.len() - 1] {
            polygon.push(Vertex {
                point,
                arms: (i, j),
                blend,
            });
        }
        if a.walk.0 > 0.0 || b.walk.1 > 0.0 {
            let outer = curve(a.half + a.walk.0, b.half + b.walk.1);
            sidewalks.push(
                inner
                    .iter()
                    .zip(&outer)
                    .map(|(&(point, blend), &(out, _))| {
                        let inner = Vertex {
                            point,
                            arms: (i, j),
                            blend,
                        };
                        (inner, out)
                    })
                    .collect(),
            );
        }
    }
    geom::dedup_closed(&mut polygon, |v| v.point);

    let points: Vec<Point> = polygon.iter().map(|v| v.point).collect();
    let simplified = !geom::is_simple(&points);
    if simplified {
        polygon = geom::convex_hull(&points)
            .into_iter()
            .map(|i| polygon[i])
            .collect();
    }
    // A square bend of equal widths can collapse to nothing worth drawing.
    if polygon.len() < 3 || dist(points[0], points[1]) == 0.0 {
        return Ok(None);
    }
    Ok(Some(Junction {
        node,
        center: n.position,
        arms,
        polygon,
        sidewalks,
        simplified,
    }))
}

/// Cut lengths of a junction keyed by segment.
pub(crate) fn cuts(junction: &Junction) -> BTreeMap<SegmentId, f64> {
    junction.arms.iter().map(|a| (a.segment, a.cut)).collect()
}
