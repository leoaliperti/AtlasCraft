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
use crate::paths::{Graded, Surfaces};
use crate::profile::{self, LEVEL_HEIGHT, Profile, ProfileOptions};
use crate::roundabout::{self, RoundaboutLayout};
use crate::skirt;
use crate::stroke::Point;

/// Spacing of mesh cross-sections along segments.
const MESH_STEP: f64 = 2.0;
/// Largest change of direction between cross-sections, unless they get this close.
const MAX_TURN_DEGREES: f64 = 6.0;
const MIN_STEP: f64 = 0.1;
const SIDEWALK_RISE: f64 = 0.12;
const ISLAND_RISE: f64 = 0.15;
const PAINT_LIFT: f64 = 0.02;
const LINE_WIDTH: f64 = 0.15;
const DASH: f64 = 3.0;
const GAP: f64 = 6.0;
const DECK_DEPTH: f64 = 0.6;
/// A footbridge is a much thinner slab.
const PATH_DECK_DEPTH: f64 = 0.2;
/// Elevated roads higher than this above ground are carried by a bridge.
const BRIDGE_GAP: f64 = 1.5;
/// Footpaths closer than this to dry ground stay on it, without a deck.
const PATH_GAP: f64 = 1.0;
const PILLAR_SPACING: f64 = 20.0;
const PILLAR_HALF: f64 = 0.6;
const PATH_PILLAR_HALF: f64 = 0.25;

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

/// Whether a surface at `height` over `p` has to be carried by a deck: over water, off the
/// map, or more than `gap` above the ground.
fn needs_deck(terrain: &dyn Terrain, p: Point, height: f64, gap: Option<f64>) -> bool {
    over_water(terrain, p)
        || terrain
            .height(p.x, p.z)
            .is_none_or(|g| gap.is_some_and(|gap| height - g > gap))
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

/// One side of a run of cross-sections, `offset` from the centre. Where a bend is tighter
/// than the offset the inner edge would run backwards and fold over, so it stops instead.
fn edge(sections: &[Section], offset: impl Fn(&Section) -> f64, lift: f64) -> Vec<[f64; 3]> {
    let behind = |from: [f64; 3], to: [f64; 3], dir: Point| {
        geom::dot(geom::sub(xz(to), xz(from)), dir) < 0.0
    };
    let mut points: Vec<[f64; 3]> = Vec::with_capacity(sections.len());
    for s in sections {
        let next = s.at(offset(s), lift);
        let kept = points.last().filter(|&&last| behind(last, next, s.dir));
        points.push(kept.copied().unwrap_or(next));
    }
    // The last point stays exact, so that the next piece of road meets it.
    if let (Some(end), Some(s)) = (points.last_mut(), sections.last()) {
        *end = s.at(offset(s), lift);
    }
    if let Some(&end) = points.last() {
        for (p, s) in points.iter_mut().zip(sections).rev().skip(1) {
            if !behind(*p, end, s.dir) {
                break;
            }
            *p = end;
        }
    }
    points
}

/// Both sides of a run of cross-sections, as pairs.
fn band(sections: &[Section], from: f64, to: f64, lift: f64) -> Vec<([f64; 3], [f64; 3])> {
    edge(sections, |_| from, lift)
        .into_iter()
        .zip(edge(sections, |_| to, lift))
        .collect()
}

/// Length of a segment as its profile measures it.
fn profile_length(profile: &Profile, id: SegmentId, fallback: f64) -> f64 {
    profile
        .segments
        .get(&id)
        .and_then(|p| p.last())
        .map_or(fallback, |p| p.distance)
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
    let path = network.path(id)?;
    let total = path.length();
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
    let profile_length = profile_length(profile, id, total);
    // Even steps, halved further where the road turns sharply.
    let min_cos = MAX_TURN_DEGREES.to_radians().cos();
    let at = |i: u32| cut_a + span * f64::from(i) / f64::from(steps);
    let mut stations = vec![cut_a];
    let mut pending: Vec<f64> = (1..=steps).rev().map(at).collect();
    while let (Some(&last), Some(&next)) = (stations.last(), pending.last()) {
        let turn = geom::dot(path.frame_at(last).1, path.frame_at(next).1);
        if turn < min_cos && next - last > MIN_STEP * 2.0 {
            pending.push((last + next) * 0.5);
        } else {
            stations.push(next);
            pending.pop();
        }
    }
    Ok(stations
        .into_iter()
        .map(|distance| {
            let t = if span > 0.0 {
                (distance - cut_a) / span
            } else {
                0.0
            };
            let (point, dir) = path.frame_at(distance);
            let height = profile.height(id, distance * profile_length / total.max(1e-9));
            // Footpaths are never filled under, so they need a deck much sooner.
            let gap = match segment.kind.is_path() {
                true => Some(PATH_GAP),
                false => elevated.then_some(BRIDGE_GAP),
            };
            let bridge = needs_deck(terrain, point, height, gap);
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
    /// An empty geometry sharing the heights, to build one footpath element into.
    fn part(&self) -> Self {
        Self {
            profile: self.profile.clone(),
            ..Self::default()
        }
    }

    /// Adds a footpath element, cut back to the edges of the roads it meets.
    fn merge_trimmed(&mut self, part: Self, terrain: &dyn Terrain, surfaces: &Surfaces, level: i8) {
        for (material, mesh) in part.meshes.0 {
            if material == Material::Footpath {
                for t in mesh.triangles() {
                    for piece in surfaces.trim(level, t) {
                        self.meshes.surface(material, piece);
                    }
                }
            } else {
                let all = self.meshes.0.entry(material).or_default();
                let first = all.positions.len() as u32;
                all.positions.extend(mesh.positions);
                all.indices.extend(mesh.indices.iter().map(|i| i + first));
            }
        }
        for f in part.earthworks.footprints {
            for piece in surfaces.trim(level, f.triangle) {
                // Over water there is nothing to cut, and a footprint would grow a wall.
                if !piece.iter().any(|&p| over_water(terrain, xz(p))) {
                    self.footprint(piece, f.cut_only);
                }
            }
        }
        // The slab is closed around what is left, so it ends at the side of a road.
        let first = self.decks.len();
        for t in part.decks {
            self.decks.extend(surfaces.trim(level, t));
        }
        self.close_decks(first, PATH_DECK_DEPTH);
        self.junctions.extend(part.junctions);
        self.warnings.extend(part.warnings);
    }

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

    /// Top of a bridge deck between the edges `pairs`; see [`Self::close_decks`].
    fn deck(&mut self, pairs: &[([f64; 3], [f64; 3])]) {
        for w in pairs.windows(2) {
            let ((l0, r0), (l1, r1)) = (w[0], w[1]);
            self.decks.push([l0, r0, r1]);
            self.decks.push([l0, r1, l1]);
        }
    }

    /// Underside of the deck tops added from `first` on, and a side face along every edge of
    /// their outline, `depth` metres down.
    fn close_decks(&mut self, first: usize, depth: f64) {
        let low = |p: [f64; 3]| [p[0], p[1] - depth, p[2]];
        // Millimetres, to match the corners that neighbouring triangles share.
        let key = |p: [f64; 3]| p.map(|v| (v * 1000.0).round() as i64);
        let tops = self.decks.get(first..).unwrap_or_default();
        let mut edges = BTreeMap::new();
        for &t in tops {
            let [a, b, c] = t.map(xz);
            if geom::cross(geom::sub(b, a), geom::sub(c, a)).abs() < 1e-6 {
                continue;
            }
            let under = t.map(low);
            self.meshes.quad(
                Material::Concrete,
                [under[0], under[1], under[2], under[2]],
                [0.0, -1.0, 0.0],
            );
            for i in 0..3 {
                let (p, q, inner) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
                let ends = (key(p).min(key(q)), key(p).max(key(q)));
                if ends.0 != ends.1 {
                    edges.entry(ends).or_insert((p, q, inner, 0)).3 += 1;
                }
            }
        }
        for (p, q, inner, uses) in edges.into_values() {
            if uses > 1 {
                continue;
            }
            let normal = perp(geom::unit(geom::sub(xz(q), xz(p))));
            let away = if geom::dot(normal, geom::sub(xz(inner), xz(p))) > 0.0 {
                geom::neg(normal)
            } else {
                normal
            };
            self.meshes.quad(
                Material::Concrete,
                [p, q, low(q), low(p)],
                [away.x, 0.0, away.z],
            );
        }
    }

    fn line(&mut self, sections: &[Section], offset: f64, dashed: bool) {
        let start = sections.first().map_or(0.0, |s| s.distance);
        let end = sections.last().map_or(0.0, |s| s.distance);
        let pairs = |sections: &[Section]| {
            let half = LINE_WIDTH * 0.5;
            band(sections, offset - half, offset + half, PAINT_LIFT)
        };
        if !dashed {
            let pairs = pairs(sections);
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
                dir: geom::unit(geom::lerp(a.dir, b.dir, t)),
                height: a.height + (b.height - a.height) * t,
                ..*a
            })
        };
        let mut d = start + GAP * 0.5;
        while d + DASH <= end {
            if let (Some(a), Some(b)) = (at(d), at(d + DASH)) {
                // Follow the bend with the sections the dash passes over.
                let mut dash = vec![a];
                dash.extend(
                    sections
                        .iter()
                        .filter(|s| s.distance > d && s.distance < d + DASH),
                );
                dash.push(b);
                self.meshes.strip(Material::Marking, &pairs(&dash));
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
        self.meshes.strip(surface, &band(s, -half, half, 0.0));

        for side in [-1.0, 1.0] {
            let width = |s: &Section| if side < 0.0 { s.walk.0 } else { s.walk.1 };
            if s.iter().any(|s| width(s) > 0.0) {
                let walk: Vec<_> = edge(s, |_| side * half, SIDEWALK_RISE)
                    .into_iter()
                    .zip(edge(s, |s| side * (half + width(s)), SIDEWALK_RISE))
                    .collect();
                self.meshes.strip(Material::Sidewalk, &walk);
                // The kerb at the back, down to where the skirt under it starts.
                let back: Vec<_> = walk.iter().map(|w| w.1).collect();
                for (w, section) in back.windows(2).zip(s) {
                    let low = |p: [f64; 3]| [p[0], p[1] - SIDEWALK_RISE, p[2]];
                    let out = geom::scale(perp(section.dir), side);
                    let face = [w[0], w[1], low(w[1]), low(w[0])];
                    self.meshes.quad(Material::Skirt, face, [out.x, 0.0, out.z]);
                }
            }
        }

        // Deck or earthworks, sidewalks included.
        let full: Vec<_> = edge(s, |s| -half - s.walk.0, 0.0)
            .into_iter()
            .zip(edge(s, |s| half + s.walk.1, 0.0))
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

    /// Height of the profile at `cut` metres of centre line from `node`.
    fn arm_height(&self, network: &Network, segment: SegmentId, node: NodeId, cut: f64) -> f64 {
        let length = network
            .centerline(segment)
            .map_or(0.0, |line| geom::length_of(&line));
        let from_a = network.segment(segment).is_ok_and(|s| s.a == node);
        let distance = if from_a { cut } else { length - cut };
        let scale = profile_length(&self.profile, segment, length) / length.max(1e-9);
        self.profile.height(segment, distance * scale)
    }

    /// `bridge` puts a deck under the junction, `grounded` keeps its earthworks; a junction
    /// half over water has both.
    fn junction(
        &mut self,
        network: &Network,
        junction: Junction,
        (bridge, grounded): (bool, bool),
    ) {
        let heights: Vec<f64> = junction
            .arms
            .iter()
            .map(|arm| self.arm_height(network, arm.segment, junction.node, arm.cut))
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
            }
            if grounded {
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
            if bridge {
                let flat = |p: [f64; 3]| [p[0], p[1] - SIDEWALK_RISE, p[2]];
                let under: Vec<_> = pairs.iter().map(|&(l, r)| (flat(l), flat(r))).collect();
                self.deck(&under);
            }
            if grounded {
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
                let branch = layout.branches.iter().find(|b| b.segment == arm.segment)?;
                let far = if branch.entry {
                    branch.centerline.first()
                } else {
                    branch.centerline.last()
                }?;
                Some((
                    arm.segment,
                    (
                        dist(*far, c),
                        self.arm_height(network, arm.segment, layout.node, arm.cut),
                    ),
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
        let (half, depth) = if run.segment.kind.is_path() {
            (PATH_PILLAR_HALF, PATH_DECK_DEPTH)
        } else {
            (PILLAR_HALF, DECK_DEPTH)
        };
        let mut next = PILLAR_SPACING * 0.5;
        let mut found: Vec<(Point, f64, f64)> = Vec::new();
        let mut skipped = false;
        for s in &run.sections {
            if !s.bridge {
                next = s.distance + PILLAR_SPACING * 0.5;
                continue;
            }
            if s.distance < next {
                continue;
            }
            next += PILLAR_SPACING;
            // Try the planned spot, then a few metres either way.
            let spot = [0.0, 4.0, -4.0, 8.0, -8.0].iter().find_map(|shift| {
                let at = s.distance + shift;
                let last = run.sections.last()?.distance;
                if at < run.sections.first()?.distance - 1.0 || at > last + 1.0 {
                    return None;
                }
                let s = run
                    .sections
                    .iter()
                    .min_by(|a, b| (a.distance - at).abs().total_cmp(&(b.distance - at).abs()))?;
                let ground = terrain.height(s.point.x, s.point.z)?;
                (s.bridge && !blocked(s.point, s.height)).then_some((
                    s.point,
                    ground,
                    s.height - depth,
                ))
            });
            match spot {
                Some(spot) if spot.2 > spot.1 => found.push(spot),
                Some(_) => {}
                None => skipped |= terrain.height(s.point.x, s.point.z).is_some(),
            }
        }
        for (p, ground, top) in found {
            let h = half;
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
        profile: profile::solve_part(network, terrain, options, Some(false), &|_, _| None)?,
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

    let is_path = |node: NodeId| {
        network
            .arms(node)
            .iter()
            .any(|&s| network.segment(s).is_ok_and(|s| s.kind.is_path()))
    };
    let (path_junctions, junctions): (Vec<_>, Vec<_>) =
        junctions.into_iter().partition(|j| is_path(j.node));

    let run =
        |out: &mut RoadGeometry, terrain: &dyn Terrain, id: SegmentId| -> Result<Run, RoadError> {
            let segment = network.segment(id)?;
            let mut c = cuts.get(&id).copied().unwrap_or_default();
            let total = geom::length_of(&network.centerline(id)?);
            if c.0 + c.1 > total {
                out.warnings.push(Warning::CrowdedSegment(id));
                let share = total / (c.0 + c.1);
                c = (c.0 * share, c.1 * share);
            }
            let sections = sections(network, terrain, &out.profile, id, c)?;
            let points: Vec<Point> = sections.iter().map(|s| s.point).collect();
            Ok(Run {
                id,
                segment,
                bounds: geom::bounding_box(&points),
                sections,
            })
        };

    // Whether any of a junction needs a deck, and whether any of it rests on the ground.
    let support = |out: &RoadGeometry, terrain: &dyn Terrain, j: &Junction| -> (bool, bool) {
        let Ok(node) = network.node(j.node) else {
            return (false, true);
        };
        let height = out.profile.nodes.get(&j.node).copied().unwrap_or_default();
        let gap = if is_path(j.node) {
            Some(PATH_GAP)
        } else {
            (node.level > 0).then_some(BRIDGE_GAP)
        };
        let decked: Vec<bool> = j
            .polygon
            .iter()
            .map(|v| v.point)
            .chain([node.position])
            .map(|p| needs_deck(terrain, p, height, gap))
            .collect();
        (decked.contains(&true), decked.contains(&false))
    };

    // Roads first: footpaths are then laid on the ground the roads leave.
    let paved = network.segments().any(|(_, s)| s.kind.is_path());
    let mut surfaces = Surfaces::default();
    let level_of = |node: NodeId| network.node(node).map_or(0, |n| n.level);
    for j in junctions {
        let (level, mark) = (level_of(j.node), out.meshes.marks());
        let (on, first) = (support(&out, terrain, &j), out.decks.len());
        out.junction(network, j, on);
        out.close_decks(first, DECK_DEPTH);
        if paved {
            out.meshes.tops_since(&mark, |t| surfaces.add(level, t));
        }
    }
    for r in roundabouts {
        let (level, mark) = (level_of(r.node), out.meshes.marks());
        let bridge = network.node(r.node).is_ok_and(|node| {
            let height = out.profile.nodes.get(&r.node).copied().unwrap_or_default();
            let gap = (node.level > 0).then_some(BRIDGE_GAP);
            needs_deck(terrain, node.position, height, gap)
        });
        let first = out.decks.len();
        out.roundabout(network, r, bridge);
        out.close_decks(first, DECK_DEPTH);
        if paved {
            out.meshes.tops_since(&mark, |t| surfaces.add(level, t));
        }
    }
    let mut runs = Vec::new();
    for (id, segment) in network.segments() {
        if segment.kind.is_path() {
            continue;
        }
        let road = run(&mut out, terrain, id)?;
        let (mark, first) = (out.meshes.marks(), out.decks.len());
        out.segment(&road, network.traffic());
        out.close_decks(first, DECK_DEPTH);
        if paved {
            let level = segment.level;
            let ramp = level_of(segment.a) != level || level_of(segment.b) != level;
            out.meshes.tops_since(&mark, |t| {
                // The high part of a ramp is not met by paths passing below it.
                let high = ramp
                    && terrain.height(t[0][0], t[0][2]).is_some_and(|ground| {
                        t[0][1] - ground - f64::from(level) * LEVEL_HEIGHT > BRIDGE_GAP
                    });
                if !high {
                    surfaces.add(level, t);
                }
            });
        }
        runs.push(road);
    }

    if paved {
        let graded = Graded::new(terrain, &out.earthworks);
        let paths = profile::solve_part(network, &graded, options, Some(true), &|p, level| {
            surfaces.height(p, level)
        })?;
        out.profile.segments.extend(paths.segments);
        out.profile.nodes.extend(paths.nodes);
        out.profile.issues.extend(paths.issues);

        for j in path_junctions {
            let level = level_of(j.node);
            let mut part = out.part();
            let on = support(&part, &graded, &j);
            part.junction(network, j, on);
            out.merge_trimmed(part, terrain, &surfaces, level);
        }
        for (id, segment) in network.segments() {
            if !segment.kind.is_path() {
                continue;
            }
            let path = run(&mut out, &graded, id)?;
            let mut part = out.part();
            part.segment(&path, network.traffic());
            out.merge_trimmed(part, terrain, &surfaces, segment.level);
            runs.push(path);
        }
    }
    for run in &runs {
        out.pillars(run, &runs, terrain);
    }
    let graded = Graded::new(terrain, &out.earthworks);
    skirt::add(&mut out.meshes, &out.earthworks.footprints, &graded);
    Ok(out)
}
