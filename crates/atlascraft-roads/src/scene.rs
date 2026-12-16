//! Turns a [`Network`] into meshes and earthworks over a terrain.

use std::collections::BTreeMap;

use crate::Terrain;
use crate::conform::{Earthworks, Footprint};
use crate::geom::{self, along, dist, perp};
use crate::graph::{
    LANE_WIDTH, Network, NodeId, RoadError, Segment, SegmentId, SegmentKind, TrafficSide,
};
use crate::junction::{self, Junction};
use crate::mesh::{Material, Meshes, p3, xz};
use crate::profile::{self, Profile, ProfileOptions};
use crate::roundabout::{self, RoundaboutLayout};
use crate::stroke::Point;

/// Spacing of mesh cross-sections along segments.
const MESH_STEP: f64 = 2.0;
const SIDEWALK_RISE: f64 = 0.12;
const ISLAND_RISE: f64 = 0.15;
const PAINT_LIFT: f64 = 0.02;
const LINE_WIDTH: f64 = 0.15;
const DASH: f64 = 3.0;
const GAP: f64 = 6.0;
const DECK_DEPTH: f64 = 0.6;
/// Elevated roads higher than this above ground are carried by a bridge.
const BRIDGE_GAP: f64 = 1.5;
const PATH_GAP: f64 = 0.3;
const PILLAR_SPACING: f64 = 20.0;
const PILLAR_HALF: f64 = 0.6;

/// Something the builder could not do as asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Warning {
    /// Drawn as a plain junction instead.
    RoundaboutSkipped { node: NodeId, reason: RoadError },
    /// Arms too cramped for proper corners; the junction is a plain hull.
    SimplifiedJunction(NodeId),
    /// The junctions at the two ends of this segment overlap.
    CrowdedSegment(SegmentId),
    /// A bridge stretch with no free spot for a pillar.
    PillarSkipped(SegmentId),
}

#[derive(Debug, Clone, Default)]
pub struct RoadGeometry {
    pub meshes: Meshes,
    pub earthworks: Earthworks,
    pub profile: Profile,
    pub junctions: Vec<Junction>,
    pub roundabouts: Vec<RoundaboutLayout>,
    /// Top surface of every bridge deck, as triangles.
    pub decks: Vec<[[f64; 3]; 3]>,
    pub pillars: Vec<Pillar>,
    pub warnings: Vec<Warning>,
}

/// A square bridge support.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pillar {
    pub centre: Point,
    /// Half the side of the square.
    pub half: f64,
    pub bottom: f64,
    pub top: f64,
}

/// Whether water stands over the ground at a point.
fn over_water(terrain: &dyn Terrain, p: Point) -> bool {
    match (terrain.height(p.x, p.z), terrain.water(p.x, p.z)) {
        (Some(ground), Some(water)) => water > ground,
        _ => false,
    }
}

/// One cross-section of a segment.
#[derive(Debug, Clone, Copy)]
struct Section {
    point: Point,
    /// Unit direction from `a` to `b`.
    dir: Point,
    distance: f64,
    height: f64,
    /// Sidewalk widths (left, right).
    walk: (f64, f64),
    bridge: bool,
}

impl Section {
    fn at(&self, offset: f64, lift: f64) -> [f64; 3] {
        p3(
            along(self.point, perp(self.dir), offset),
            self.height + lift,
        )
    }
}

struct Run<'a> {
    id: SegmentId,
    segment: &'a Segment,
    sections: Vec<Section>,
    /// Box around the cross-section centres.
    bounds: (Point, Point),
}

impl Run<'_> {
    fn near(&self, p: Point, margin: f64) -> bool {
        let (lo, hi) = self.bounds;
        p.x >= lo.x - margin && p.x <= hi.x + margin && p.z >= lo.z - margin && p.z <= hi.z + margin
    }
}

/// Cut lengths at both ends of every segment.
type Cuts = BTreeMap<SegmentId, (f64, f64)>;

fn sections(
    network: &Network,
    terrain: &dyn Terrain,
    profile: &Profile,
    id: SegmentId,
    cuts: (f64, f64),
) -> Result<Vec<Section>, RoadError> {
    let segment = network.segment(id)?;
    let line = network.centerline(id)?;
    let total = geom::length_of(&line);
    let (cut_a, cut_b) = cuts;
    let span = (total - cut_a - cut_b).max(0.0);
    let steps = (span / MESH_STEP).ceil().max(1.0) as u32;
    let (from, to) = (
        network.sidewalk_widths(id, segment.a),
        network.sidewalk_widths(id, segment.b),
    );
    let elevated = segment.level > 0
        || network.node(segment.a)?.level > 0
        || network.node(segment.b)?.level > 0;
    let profile_length = profile
        .segments
        .get(&id)
        .and_then(|p| p.last())
        .map_or(total, |p| p.distance);
    Ok((0..=steps)
        .map(|i| {
            let t = f64::from(i) / f64::from(steps);
            let distance = cut_a + span * t;
            let (point, dir) = geom::frame_at(&line, distance);
            let height = profile.height(id, distance * profile_length / total.max(1e-9));
            // Footpaths are never filled under, so they need a deck much sooner.
            let gap = match segment.kind.is_path() {
                true => Some(PATH_GAP),
                false => elevated.then_some(BRIDGE_GAP),
            };
            let bridge = over_water(terrain, point)
                || terrain
                    .height(point.x, point.z)
                    .is_none_or(|g| gap.is_some_and(|gap| height - g > gap));
            Section {
                point,
                dir,
                distance,
                height,
                walk: (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t),
                bridge,
            }
        })
        .collect())
}

impl RoadGeometry {
    fn footprint(&mut self, triangle: [[f64; 3]; 3], cut_only: bool) {
        self.earthworks
            .footprints
            .push(Footprint { triangle, cut_only });
    }

    fn footprint_strip(&mut self, pairs: &[([f64; 3], [f64; 3])], cut_only: bool) {
        for w in pairs.windows(2) {
            self.footprint([w[0].0, w[0].1, w[1].1], cut_only);
            self.footprint([w[0].0, w[1].1, w[1].0], cut_only);
        }
    }

    /// Underside and sides of a bridge deck below the edges `pairs`.
    fn deck(&mut self, pairs: &[([f64; 3], [f64; 3])]) {
        let low = |p: [f64; 3]| [p[0], p[1] - DECK_DEPTH, p[2]];
        for w in pairs.windows(2) {
            let ((l0, r0), (l1, r1)) = (w[0], w[1]);
            self.decks.push([l0, r0, r1]);
            self.decks.push([l0, r1, l1]);
            let m = Material::Concrete;
            self.meshes
                .quad(m, [low(l0), low(r0), low(r1), low(l1)], [0.0, -1.0, 0.0]);
            let out = [l0[0] - r0[0], 0.0, l0[2] - r0[2]];
            self.meshes.quad(m, [l0, l1, low(l1), low(l0)], out);
            let out = [-out[0], 0.0, -out[2]];
            self.meshes.quad(m, [r0, r1, low(r1), low(r0)], out);
        }
    }

    fn line(&mut self, sections: &[Section], offset: f64, dashed: bool) {
        let start = sections.first().map_or(0.0, |s| s.distance);
        let end = sections.last().map_or(0.0, |s| s.distance);
        let pair = |s: &Section| {
            (
                s.at(offset - LINE_WIDTH * 0.5, PAINT_LIFT),
                s.at(offset + LINE_WIDTH * 0.5, PAINT_LIFT),
            )
        };
        if !dashed {
            let pairs: Vec<_> = sections.iter().map(pair).collect();
            self.meshes.strip(Material::Marking, &pairs);
            return;
        }
        // Section at any distance, interpolated between the two around it.
        let at = |d: f64| -> Option<Section> {
            let i = sections.partition_point(|s| s.distance < d).max(1);
            let (a, b) = (sections.get(i - 1)?, sections.get(i)?);
            let t = ((d - a.distance) / (b.distance - a.distance).max(1e-9)).clamp(0.0, 1.0);
            Some(Section {
                point: geom::lerp(a.point, b.point, t),
                height: a.height + (b.height - a.height) * t,
                ..*a
            })
        };
        let mut d = start + GAP * 0.5;
        while d + DASH <= end {
            if let (Some(a), Some(b)) = (at(d), at(d + DASH)) {
                self.meshes.strip(Material::Marking, &[pair(&a), pair(&b)]);
            }
            d += DASH + GAP;
        }
    }

    fn segment(&mut self, run: &Run, traffic: TrafficSide) {
        let kind = run.segment.kind;
        let half = kind.width() * 0.5;
        let surface = if kind.is_path() {
            Material::Footpath
        } else {
            Material::Asphalt
        };
        let s = &run.sections;
        let pairs: Vec<_> = s
            .iter()
            .map(|s| (s.at(-half, 0.0), s.at(half, 0.0)))
            .collect();
        self.meshes.strip(surface, &pairs);

        for side in [-1.0, 1.0] {
            let width = |s: &Section| if side < 0.0 { s.walk.0 } else { s.walk.1 };
            if s.iter().any(|s| width(s) > 0.0) {
                let walk: Vec<_> = s
                    .iter()
                    .map(|s| {
                        (
                            s.at(side * half, SIDEWALK_RISE),
                            s.at(side * (half + width(s)), SIDEWALK_RISE),
                        )
                    })
                    .collect();
                self.meshes.strip(Material::Sidewalk, &walk);
            }
        }

        // Deck or earthworks, sidewalks included.
        let full: Vec<_> = s
            .iter()
            .map(|s| (s.at(-half - s.walk.0, 0.0), s.at(half + s.walk.1, 0.0)))
            .collect();
        for i in 1..s.len() {
            // A stretch with one end on a bridge gets both, so that the two always overlap.
            if s[i - 1].bridge || s[i].bridge {
                self.deck(&full[i - 1..=i]);
            }
            if !(s[i - 1].bridge && s[i].bridge) {
                self.footprint_strip(&full[i - 1..=i], kind.is_path());
            }
        }

        let SegmentKind::Road { forward, backward } = kind else {
            return;
        };
        let lanes = forward + backward;
        // Lanes counted from the left edge, seen from `a` towards `b`.
        let divider = match traffic {
            TrafficSide::Right => backward,
            TrafficSide::Left => forward,
        };
        self.line(s, -half + 0.2, false);
        self.line(s, half - 0.2, false);
        for k in 1..lanes {
            let dashed = k != divider;
            self.line(s, -half + f64::from(k) * LANE_WIDTH, dashed);
        }
    }

    fn junction(&mut self, network: &Network, junction: Junction, bridge: bool) {
        let heights: Vec<f64> = junction
            .arms
            .iter()
            .map(|arm| {
                let total = self
                    .profile
                    .segments
                    .get(&arm.segment)
                    .and_then(|p| p.last())
                    .map_or(0.0, |p| p.distance);
                let from_a = network
                    .segment(arm.segment)
                    .is_ok_and(|s| s.a == junction.node);
                let d = if from_a { arm.cut } else { total - arm.cut };
                self.profile.height(arm.segment, d)
            })
            .collect();
        let height = |v: &junction::Vertex| {
            heights[v.arms.0] + (heights[v.arms.1] - heights[v.arms.0]) * v.blend
        };
        let middle = self
            .profile
            .nodes
            .get(&junction.node)
            .copied()
            .unwrap_or_default();
        let ring: Vec<[f64; 3]> = junction
            .polygon
            .iter()
            .map(|v| p3(v.point, height(v)))
            .collect();
        let paved = junction
            .arms
            .iter()
            .any(|a| network.segment(a.segment).is_ok_and(|s| !s.kind.is_path()));
        let material = if paved {
            Material::Asphalt
        } else {
            Material::Footpath
        };
        // A fan keeps the node height; concave outlines fall back to ears.
        let n = ring.len();
        let turns = |i: usize| {
            geom::cross(
                geom::sub(xz(ring[i]), junction.center),
                geom::sub(xz(ring[(i + 1) % n]), junction.center),
            )
        };
        let sign = geom::area(&ring.iter().map(|&p| xz(p)).collect::<Vec<_>>()).signum();
        let triangles: Vec<[[f64; 3]; 3]> = if (0..n).all(|i| turns(i) * sign >= -1e-9) {
            let c = p3(junction.center, middle);
            (0..n).map(|i| [c, ring[i], ring[(i + 1) % n]]).collect()
        } else {
            geom::triangulate(&ring.iter().map(|&p| xz(p)).collect::<Vec<_>>())
                .into_iter()
                .map(|t| t.map(|i| ring[i]))
                .collect()
        };
        for t in triangles {
            self.meshes.surface(material, t);
            if bridge {
                self.decks.push(t);
                let low = t.map(|p| [p[0], p[1] - DECK_DEPTH, p[2]]);
                self.meshes.quad(
                    Material::Concrete,
                    [low[0], low[1], low[2], low[2]],
                    [0.0, -1.0, 0.0],
                );
            } else {
                self.footprint(t, !paved);
            }
        }
        for walk in &junction.sidewalks {
            let pairs: Vec<_> = walk
                .iter()
                .map(|(inner, outer)| {
                    let y = height(inner) + SIDEWALK_RISE;
                    (p3(inner.point, y), p3(*outer, y))
                })
                .collect();
            self.meshes.strip(Material::Sidewalk, &pairs);
            if !bridge {
                self.footprint_strip(&pairs, false);
            }
        }
        if junction.simplified {
            self.warnings
                .push(Warning::SimplifiedJunction(junction.node));
        }
        self.junctions.push(junction);
    }

    fn roundabout(&mut self, network: &Network, layout: RoundaboutLayout, bridge: bool) {
        let c = layout.center;
        let outer = layout.radius + layout.ring_width * 0.5;
        let inner = layout.radius - layout.ring_width * 0.5;
        let middle = self
            .profile
            .nodes
            .get(&layout.node)
            .copied()
            .unwrap_or_default();
        // Heights fall or rise radially from each split to the level ring.
        let splits: BTreeMap<SegmentId, (f64, f64)> = layout
            .arms
            .iter()
            .filter_map(|arm| {
                let segment = network.segment(arm.segment).ok()?;
                let total = self.profile.segments.get(&arm.segment)?.last()?.distance;
                let d = if segment.a == layout.node {
                    arm.cut
                } else {
                    total - arm.cut
                };
                let branch = layout.branches.iter().find(|b| b.segment == arm.segment)?;
                let far = if branch.entry {
                    branch.centerline.first()
                } else {
                    branch.centerline.last()
                }?;
                Some((
                    arm.segment,
                    (dist(*far, c), self.profile.height(arm.segment, d)),
                ))
            })
            .collect();
        let slope = |segment: SegmentId, p: Point| {
            let &(far, height) = splits.get(&segment).unwrap_or(&(outer + 1.0, middle));
            let t = ((dist(p, c) - outer) / (far - outer).max(1e-9)).clamp(0.0, 1.0);
            middle + (height - middle) * t
        };

        let ring: Vec<_> = layout
            .ring
            .iter()
            .map(|&p| {
                let d = geom::unit(geom::sub(p, c));
                let lift = middle + 0.004;
                (p3(along(c, d, inner), lift), p3(along(c, d, outer), lift))
            })
            .collect();
        self.meshes.strip(Material::Asphalt, &ring);
        for branch in &layout.branches {
            let pairs: Vec<_> = branch.edges[0]
                .iter()
                .zip(&branch.edges[1])
                .map(|(&l, &r)| {
                    (
                        p3(l, slope(branch.segment, l)),
                        p3(r, slope(branch.segment, r)),
                    )
                })
                .collect();
            self.meshes.strip(Material::Asphalt, &pairs);
            if bridge {
                self.deck(&pairs);
            } else {
                self.footprint_strip(&pairs, false);
            }
            if branch.entry {
                self.give_way(branch, c, outer, middle);
            }
        }
        if bridge {
            self.deck(&ring);
        } else {
            self.footprint_strip(&ring, false);
        }
        // Lane dividers on the ring.
        for k in 1..layout.lanes {
            let r = inner + f64::from(k) * LANE_WIDTH;
            for pair in layout.ring.windows(2).step_by(3) {
                let at = |p: Point, r: f64| {
                    p3(
                        along(c, geom::unit(geom::sub(p, c)), r),
                        middle + PAINT_LIFT,
                    )
                };
                self.meshes.strip(
                    Material::Marking,
                    &[
                        (at(pair[0], r - 0.07), at(pair[0], r + 0.07)),
                        (at(pair[1], r - 0.07), at(pair[1], r + 0.07)),
                    ],
                );
            }
        }
        let centre: Vec<[f64; 3]> = (0..48)
            .map(|i| {
                let a = std::f64::consts::TAU * f64::from(i) / 48.0;
                p3(geom::polar(c, inner, a), middle + ISLAND_RISE)
            })
            .collect();
        self.meshes.polygon(Material::Island, &centre);
        if !bridge {
            for i in 0..centre.len() {
                let edge = |p: [f64; 3]| [p[0], middle, p[2]];
                let t = [
                    p3(c, middle),
                    edge(centre[i]),
                    edge(centre[(i + 1) % centre.len()]),
                ];
                self.footprint(t, false);
            }
        }
        for island in &layout.islands {
            let points: Vec<_> = island
                .outline
                .iter()
                .map(|&p| p3(p, slope(island.segment, p) + ISLAND_RISE))
                .collect();
            self.meshes.polygon(Material::Island, &points);
        }
        // Sidewalks between neighbouring arms.
        let count = layout.arms.len();
        for (i, corner) in layout.corners.iter().enumerate() {
            let (a, b) = (&layout.arms[i], &layout.arms[(i + 1) % count]);
            let (from, to) = (a.sidewalks.0, b.sidewalks.1);
            if from <= 0.0 && to <= 0.0 {
                continue;
            }
            let total = geom::length_of(corner).max(1e-9);
            let mut run = 0.0;
            let widths: Vec<f64> = (0..corner.len())
                .map(|k| {
                    run += k.checked_sub(1).map_or(0.0, |j| dist(corner[j], corner[k]));
                    from + (to - from) * run / total
                })
                .collect();
            let back = geom::remove_loops(&geom::offset(corner, |k| -widths[k]));
            let mut outline: Vec<Point> = corner
                .iter()
                .copied()
                .chain(back.into_iter().rev())
                .collect();
            geom::dedup_closed(&mut outline, |&p| p);
            let half = total * 0.5;
            let points: Vec<_> = outline
                .iter()
                .map(|&p| {
                    let near = geom::project(corner, p).1;
                    let arm = if near < half { a.segment } else { b.segment };
                    p3(p, slope(arm, p) + SIDEWALK_RISE)
                })
                .collect();
            self.meshes.polygon(Material::Sidewalk, &points);
        }
        self.roundabouts.push(layout);
    }

    /// Dashed line across an entry where it meets the ring.
    fn give_way(&mut self, branch: &roundabout::Branch, c: Point, outer: f64, height: f64) {
        let Some(i) = branch.centerline.iter().position(|&p| dist(p, c) <= outer) else {
            return;
        };
        let (l, r) = (branch.edges[0][i], branch.edges[1][i]);
        let across = geom::unit(geom::sub(r, l));
        let thick = geom::scale(perp(across), 0.2);
        let mut d = 0.25;
        while d + 0.5 <= branch.width {
            let (a, b) = (along(l, across, d), along(l, across, d + 0.5));
            let y = height + PAINT_LIFT;
            self.meshes.strip(
                Material::Marking,
                &[
                    (p3(a, y), p3(geom::add(a, thick), y)),
                    (p3(b, y), p3(geom::add(b, thick), y)),
                ],
            );
            d += 1.0;
        }
    }

    /// Pillars under the bridge stretches of `run`, kept off the roads below.
    fn pillars(&mut self, run: &Run, others: &[Run], terrain: &dyn Terrain) {
        let blocked = |p: Point, deck: f64| {
            let under_road = others
                .iter()
                .filter(|o| {
                    // Widest road plus sidewalk plus pillar.
                    o.id != run.id && o.near(p, 25.0)
                })
                .any(|o| {
                    let clear = o.segment.kind.width() * 0.5 + PILLAR_HALF + 0.5;
                    o.sections.iter().any(|s| {
                        s.height < deck - 2.0 && dist(s.point, p) < clear + s.walk.0.max(s.walk.1)
                    })
                });
            under_road
                || self.roundabouts.iter().any(|r| {
                    dist(r.center, p) < r.radius + r.ring_width + PILLAR_HALF
                        && self
                            .profile
                            .nodes
                            .get(&r.node)
                            .is_some_and(|&h| h < deck - 2.0)
                })
        };
        let mut next = PILLAR_SPACING * 0.5;
        let mut found: Vec<(Point, f64, f64)> = Vec::new();
        let mut skipped = false;
        for (i, s) in run.sections.iter().enumerate() {
            if !s.bridge {
                next = s.distance + PILLAR_SPACING * 0.5;
                continue;
            }
            if s.distance < next {
                continue;
            }
            next += PILLAR_SPACING;
            // Try the planned spot, then a few metres either way.
            let spot = [0_isize, 2, -2, 4, -4].iter().find_map(|&shift| {
                let s = run.sections.get(i.checked_add_signed(shift)?)?;
                let ground = terrain.height(s.point.x, s.point.z)?;
                (s.bridge && !blocked(s.point, s.height)).then_some((
                    s.point,
                    ground,
                    s.height - DECK_DEPTH,
                ))
            });
            match spot {
                Some(spot) if spot.2 > spot.1 => found.push(spot),
                Some(_) => {}
                None => skipped |= terrain.height(s.point.x, s.point.z).is_some(),
            }
        }
        for (p, ground, top) in found {
            let h = PILLAR_HALF;
            self.pillars.push(Pillar {
                centre: p,
                half: h,
                bottom: ground,
                top,
            });
            let corners =
                [(-h, -h), (h, -h), (h, h), (-h, h)].map(|(x, z)| geom::pt(p.x + x, p.z + z));
            for k in 0..4 {
                let (a, b) = (corners[k], corners[(k + 1) % 4]);
                let mid = geom::sub(geom::lerp(a, b, 0.5), p);
                self.meshes.quad(
                    Material::Concrete,
                    [p3(a, ground), p3(b, ground), p3(b, top), p3(a, top)],
                    [mid.x, 0.0, mid.z],
                );
            }
        }
        if skipped {
            self.warnings.push(Warning::PillarSkipped(run.id));
        }
    }
}

/// Builds everything derived from the network: heights, meshes and earthworks.
pub fn build(
    network: &Network,
    terrain: &dyn Terrain,
    options: ProfileOptions,
) -> Result<RoadGeometry, RoadError> {
    let mut out = RoadGeometry {
        profile: profile::solve(network, terrain, options)?,
        ..RoadGeometry::default()
    };
    let mut junctions = Vec::new();
    let mut roundabouts = Vec::new();
    for (id, node) in network.nodes() {
        if node.roundabout.is_some() {
            match roundabout::layout(network, id) {
                Ok(layout) => {
                    roundabouts.push(layout);
                    continue;
                }
                Err(reason) => out
                    .warnings
                    .push(Warning::RoundaboutSkipped { node: id, reason }),
            }
        }
        junctions.extend(junction::layout(network, id)?);
    }

    let mut cuts: Cuts = BTreeMap::new();
    let mut cut = |segment: SegmentId, node: NodeId, length: f64| {
        let entry = cuts.entry(segment).or_default();
        if network.segment(segment).is_ok_and(|s| s.a == node) {
            entry.0 = length;
        } else {
            entry.1 = length;
        }
    };
    for j in &junctions {
        for (segment, length) in junction::cuts(j) {
            cut(segment, j.node, length);
        }
    }
    for r in &roundabouts {
        for arm in &r.arms {
            cut(arm.segment, r.node, arm.cut);
        }
    }

    let mut runs = Vec::new();
    for (id, segment) in network.segments() {
        let mut c = cuts.get(&id).copied().unwrap_or_default();
        let total = geom::length_of(&network.centerline(id)?);
        if c.0 + c.1 > total {
            out.warnings.push(Warning::CrowdedSegment(id));
            let share = total / (c.0 + c.1);
            c = (c.0 * share, c.1 * share);
        }
        let sections = sections(network, terrain, &out.profile, id, c)?;
        let points: Vec<Point> = sections.iter().map(|s| s.point).collect();
        runs.push(Run {
            id,
            segment,
            bounds: geom::bounding_box(&points),
            sections,
        });
    }

    let bridge_at = |out: &RoadGeometry, id: NodeId| -> bool {
        let Ok(node) = network.node(id) else {
            return false;
        };
        let height = out.profile.nodes.get(&id).copied().unwrap_or_default();
        over_water(terrain, node.position)
            || terrain
                .height(node.position.x, node.position.z)
                .is_none_or(|g| node.level > 0 && height - g > BRIDGE_GAP)
    };
    for j in junctions {
        let bridge = bridge_at(&out, j.node);
        out.junction(network, j, bridge);
    }
    for r in roundabouts {
        let bridge = bridge_at(&out, r.node);
        out.roundabout(network, r, bridge);
    }
    for run in &runs {
        out.segment(run, network.traffic());
    }
    for run in &runs {
        out.pillars(run, &runs, terrain);
    }
    Ok(out)
}
