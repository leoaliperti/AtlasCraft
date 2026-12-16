//! Roundabout geometry from a junction centre and a radius.
//!
//! Every two-way arm splits into an entry and an exit branch that leave a
//! triangular splitter island between them. The ring is one-way:
//! anticlockwise seen from above with right-hand traffic, clockwise with
//! left-hand traffic.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use crate::geom::{self, along, angle, dist, neg, perp, polar, scale, sub, unit};
use crate::graph::{LANE_WIDTH, Network, NodeId, RoadError, SegmentId, SegmentKind, TrafficSide};
use crate::stroke::Point;

/// Smallest radius of the central island.
const MIN_ISLAND_RADIUS: f64 = 6.0;
const BRANCH_STEPS: u32 = 24;

/// Smallest radius (to the middle of the ring) for a number of ring lanes.
pub fn min_radius(lanes: u8) -> f64 {
    MIN_ISLAND_RADIUS + f64::from(lanes) * LANE_WIDTH
}

#[derive(Debug, Clone)]
pub struct Branch {
    pub segment: SegmentId,
    /// Leads into the ring rather than out of it.
    pub entry: bool,
    /// In the direction of travel.
    pub centerline: Vec<Point>,
    /// Both kerbs, point for point with the centre line.
    pub edges: [Vec<Point>; 2],
    pub width: f64,
}

#[derive(Debug, Clone)]
pub struct Island {
    /// The arm the island divides.
    pub segment: SegmentId,
    pub outline: Vec<Point>,
}

#[derive(Debug, Clone)]
pub struct RoundaboutArm {
    pub segment: SegmentId,
    /// Arc length of the segment, from the node, replaced by the branches.
    pub cut: f64,
    /// Sidewalk widths on the increasing and decreasing angle sides.
    pub sidewalks: (f64, f64),
}

#[derive(Debug, Clone)]
pub struct RoundaboutLayout {
    pub node: NodeId,
    pub center: Point,
    pub radius: f64,
    pub lanes: u8,
    /// Middle of the ring as a closed loop, in the direction of travel.
    pub ring: Vec<Point>,
    pub ring_width: f64,
    pub arms: Vec<RoundaboutArm>,
    pub branches: Vec<Branch>,
    /// Splitter islands, one per two-way arm.
    pub islands: Vec<Island>,
    /// Kerb line between neighbouring arms, from arm `i` to arm `i + 1`.
    pub corners: Vec<Vec<Point>>,
}

/// The polyline part with radius at least `r` from `center`, starting at the
/// far end `line[0]` and ending where it first reaches the circle.
fn until_circle(line: &[Point], center: Point, r: f64) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for &p in line {
        let d = dist(p, center);
        if d >= r {
            out.push(p);
            continue;
        }
        if let Some(&last) = out.last() {
            let before = dist(last, center);
            out.push(geom::lerp(last, p, (before - r) / (before - d).max(1e-9)));
        }
        break;
    }
    out
}

/// Signed difference of two angles in `(-PI, PI]`.
fn turn(from: f64, to: f64) -> f64 {
    let d = (to - from).rem_euclid(TAU);
    if d > PI { d - TAU } else { d }
}

struct ArmDraft {
    arm: RoundaboutArm,
    angle: f64,
    /// Outer kerbs from the split towards the ring, decreasing and increasing angle side.
    kerbs: [Vec<Point>; 2],
}

/// Geometry of the roundabout on `node`; fails when it does not fit.
pub fn layout(network: &Network, node: NodeId) -> Result<RoundaboutLayout, RoadError> {
    let n = *network.node(node)?;
    let Some(r) = n.roundabout else {
        return Err(RoadError::Roundabout("the node has none"));
    };
    let arms = network.arms(node);
    if arms.len() < 2 {
        return Err(RoadError::Roundabout("it needs at least two roads"));
    }
    let right_hand = network.traffic() == TrafficSide::Right;
    // Lanes towards and away from the node.
    let lanes_of = |id: SegmentId| -> Result<(u8, u8), RoadError> {
        let s = network.segment(id)?;
        match s.kind {
            SegmentKind::Path { .. } => Err(RoadError::Roundabout("footpaths cannot join one")),
            SegmentKind::Road { forward, backward } if s.b == node => Ok((forward, backward)),
            SegmentKind::Road { forward, backward } => Ok((backward, forward)),
        }
    };
    let mut ring_lanes = 1;
    for &id in arms {
        ring_lanes = ring_lanes.max(lanes_of(id)?.0);
    }
    let lanes = r.lanes.unwrap_or(ring_lanes);
    if r.radius < min_radius(lanes) {
        return Err(RoadError::Roundabout(
            "radius below the minimum for its lanes",
        ));
    }
    let ring_width = f64::from(lanes) * LANE_WIDTH;
    let center = n.position;
    let outer = r.radius + ring_width * 0.5;
    let split = outer + r.splitter_length;
    // Sign of the angle step of the circulating traffic.
    let spin = if right_hand { -1.0 } else { 1.0 };

    let mut drafts = Vec::new();
    let mut branches = Vec::new();
    let mut islands = Vec::new();
    for &id in arms {
        let (inbound, outbound) = lanes_of(id)?;
        let segment = network.segment(id)?;
        let mut line = network.centerline(id)?;
        let forward_is_out = segment.a == node;
        if !forward_is_out {
            line.reverse();
        }
        if geom::length_of(&line) < split + 1.0 {
            return Err(RoadError::Roundabout("a road is too short to reach it"));
        }
        // The centre line is cut where it is `split` metres along.
        let (at, out) = geom::frame_at(&line, split);
        let spoke = unit(sub(at, center));
        let phi = angle(spoke);
        // Lateral direction of the side carrying inbound traffic.
        let side = scale(perp(spoke), spin);
        // The same side as seen by the segment frame, continuous at the cut.
        let frame_side = if geom::dot(perp(out), side) >= 0.0 {
            perp(out)
        } else {
            neg(perp(out))
        };
        let half = f64::from(inbound + outbound) * LANE_WIDTH * 0.5;
        let two_way = inbound > 0 && outbound > 0;
        let mut kerbs: [Vec<Point>; 2] = [Vec::new(), Vec::new()];
        let mut inner_edges = Vec::new();
        for (entry, count) in [(true, inbound), (false, outbound)] {
            if count == 0 {
                continue;
            }
            let width = f64::from(count) * LANE_WIDTH;
            // Which side of the arm this branch is on: +1 inbound, -1 outbound.
            let which = if entry { 1.0 } else { -1.0 };
            let start = along(at, frame_side, which * (half - width * 0.5));
            // The 45 degree merge brings a branch about half the ring width
            // closer to its partner by the time it reaches the outer kerb.
            let gap = if two_way {
                r.opening + width + ring_width
            } else {
                ring_width
            };
            let delta = (gap * 0.5 / r.radius).min(0.95).asin();
            // Entry lies before the exit in the direction of circulation.
            let a = phi + which * spin * delta;
            let end = polar(center, r.radius, a);
            let radial = polar(geom::pt(0.0, 0.0), 1.0, a);
            let travel = scale(perp(radial), spin);
            // Direction from the ring outwards, merging at 45 degrees.
            let away = unit(geom::add(radial, scale(travel, -which)));
            let reach = dist(start, end) / 3.0;
            let curve = [
                start,
                along(start, out, -reach),
                along(end, away, reach),
                end,
            ];
            // Built from the split towards the ring for both directions.
            let inward: Vec<Point> = (0..=BRANCH_STEPS)
                .map(|i| geom::cubic(curve, f64::from(i) / f64::from(BRANCH_STEPS)))
                .collect();
            // Offset sign (towards `perp` of the inward direction) of the island side.
            let inwards = perp(neg(out));
            let to_island = if geom::dot(inwards, frame_side) * which > 0.0 {
                -1.0
            } else {
                1.0
            };
            let edge = |sign: f64| {
                let line = geom::offset(&inward, |_| sign * to_island * width * 0.5);
                until_circle(&geom::remove_loops(&line), center, outer)
            };
            if two_way {
                inner_edges.push(edge(1.0));
                kerbs[usize::from((which * spin) > 0.0)] = edge(-1.0);
            } else {
                let (a, b) = (edge(1.0), edge(-1.0));
                let angle_of =
                    |l: &[Point]| l.last().map_or(0.0, |&p| turn(phi, angle(sub(p, center))));
                let (low, high) = if angle_of(&a) < angle_of(&b) {
                    (a, b)
                } else {
                    (b, a)
                };
                kerbs = [low, high];
            }
            let mut edges = [1.0, -1.0].map(|sign: f64| {
                let mut line = geom::offset(&inward, |_| sign * width * 0.5);
                // Square to the road at the split, to meet it exactly.
                line[0] = along(start, inwards, sign * width * 0.5);
                line
            });
            let mut centerline = inward;
            if !entry {
                centerline.reverse();
                edges.iter_mut().for_each(|e| e.reverse());
                edges.reverse();
            }
            branches.push(Branch {
                segment: id,
                entry,
                centerline,
                edges,
                width,
            });
        }
        if let [entry, exit] = &inner_edges[..] {
            islands.push(Island {
                segment: id,
                outline: island_outline(entry, exit, center, outer)?,
            });
        }
        let (left, right) = network.sidewalk_widths(id, node);
        let sidewalks = if forward_is_out {
            (right, left)
        } else {
            (left, right)
        };
        drafts.push(ArmDraft {
            arm: RoundaboutArm {
                segment: id,
                cut: split,
                sidewalks,
            },
            angle: phi,
            kerbs,
        });
    }
    drafts.sort_by(|a, b| a.angle.total_cmp(&b.angle));

    // Angle from the arm's spoke to where a kerb meets the ring.
    let reach = |d: &ArmDraft, side: usize| {
        d.kerbs[side]
            .last()
            .map(|&p| turn(d.angle, angle(sub(p, center))))
    };
    let mut corners = Vec::new();
    for i in 0..drafts.len() {
        let (a, b) = (&drafts[i], &drafts[(i + 1) % drafts.len()]);
        let (Some(from), Some(to)) = (reach(a, 1), reach(b, 0)) else {
            return Err(RoadError::Roundabout("a branch does not reach the ring"));
        };
        let between = (b.angle - a.angle).rem_euclid(TAU);
        let sweep = between - from + to;
        if sweep <= 0.0 {
            return Err(RoadError::Roundabout(
                "neighbouring roads are too close; use a larger radius",
            ));
        }
        let steps = (sweep / (FRAC_PI_2 / 8.0)).ceil().max(1.0) as u32;
        let mut corner = a.kerbs[1].clone();
        corner.extend((1..steps).map(|k| {
            polar(
                center,
                outer,
                a.angle + from + sweep * f64::from(k) / f64::from(steps),
            )
        }));
        corner.extend(b.kerbs[0].iter().rev());
        corners.push(corner);
    }

    let ring_steps = (TAU * r.radius / 1.5).ceil().clamp(32.0, 512.0) as u32;
    let ring = (0..=ring_steps)
        .map(|i| {
            let a = spin * TAU * f64::from(i % ring_steps) / f64::from(ring_steps);
            polar(center, r.radius, a)
        })
        .collect();
    Ok(RoundaboutLayout {
        node,
        center,
        radius: r.radius,
        lanes,
        ring,
        ring_width,
        arms: drafts.into_iter().map(|d| d.arm).collect(),
        branches,
        islands,
        corners,
    })
}

/// Splitter island between the inner edges of an entry and an exit branch
/// (both running from the split towards the ring), closed along the ring.
fn island_outline(
    entry: &[Point],
    exit: &[Point],
    center: Point,
    outer: f64,
) -> Result<Vec<Point>, RoadError> {
    let fail = RoadError::Roundabout("no room for the splitter island; widen the opening");
    // The two edges share their tip; drop the stretch where they still overlap.
    let (Some(&tip), Some(&a), Some(&b)) = (entry.first(), entry.last(), exit.last()) else {
        return Err(fail);
    };
    let from = angle(sub(a, center));
    let sweep = turn(from, angle(sub(b, center)));
    let mut out: Vec<Point> = entry.to_vec();
    out.extend((1..8).map(|k| polar(center, outer, from + sweep * f64::from(k) / 8.0)));
    out.extend(exit.iter().rev().filter(|&&p| dist(p, tip) > 0.05));
    geom::dedup_closed(&mut out, |&p| p);
    let out = geom::remove_loops(&out);
    if !geom::is_simple(&out) || geom::area(&out).abs() < 0.5 {
        return Err(fail);
    }
    Ok(out)
}
