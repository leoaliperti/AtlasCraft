//! Vertical profile of the whole network.
//!
//! The graph is sampled every few metres; shared nodes make the profile
//! continuous. Targets are the terrain (plus the level offset), smoothed with
//! fixed elevations held. A slope limit is then applied as the average of the
//! pure-cut and pure-fill profiles that respect it, which balances earthworks.
//! Road junctions are level as far as their arms are cut, and close junctions share
//! one height, so that the junction surface is flat.
//! Footpaths never fill: at ground level they stay at or below the terrain.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use crate::Terrain;
use crate::geom::{self, dist};
use crate::graph::{Elevation, Network, NodeId, RoadError, SegmentId};
use crate::junction;
use crate::stroke::Point;

/// Vertical distance between two levels, in metres.
pub const LEVEL_HEIGHT: f64 = 5.5;

/// Grade of the ramp from a node to a segment on another level.
const RAMP_GRADE: f64 = 0.08;
const SAMPLE_STEP: f64 = 4.0;
/// Footpaths follow the graded ground, which bends sharply at road slopes.
const PATH_SAMPLE_STEP: f64 = 2.0;
/// Length over which bumps are evened out.
const SMOOTHING_LENGTH: f64 = 12.0;
const SMOOTHING_PASSES: usize = 600;
/// A road between two junctions with less than this outside their level zones joins them.
const SHORT_LINK: f64 = 8.0;
/// Tolerance on reported grades and path fill.
const GRADE_SLACK: f64 = 1e-4;
const FILL_SLACK: f64 = 0.02;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProfileOptions {
    /// Largest grade (rise over run, 0.1 is 10%); `None` for no limit.
    pub max_slope: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfilePoint {
    /// Arc length from node `a`.
    pub distance: f64,
    pub point: Point,
    pub height: f64,
    pub ground: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProfileIssue {
    /// The slope limit cannot be met; `grade` is the steepest actual grade.
    TooSteep {
        segment: SegmentId,
        grade: f64,
        limit: f64,
    },
    /// A footpath had to be raised above the ground by up to `fill` metres.
    PathNeedsFill { segment: SegmentId, fill: f64 },
}

#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub segments: BTreeMap<SegmentId, Vec<ProfilePoint>>,
    pub nodes: BTreeMap<NodeId, f64>,
    pub issues: Vec<ProfileIssue>,
}

impl Profile {
    /// Height at arc length `distance` of a segment.
    pub fn height(&self, segment: SegmentId, distance: f64) -> f64 {
        let Some(points) = self.segments.get(&segment) else {
            return 0.0;
        };
        let after = points.partition_point(|p| p.distance < distance);
        match (points.get(after.wrapping_sub(1)), points.get(after)) {
            (Some(a), Some(b)) => {
                let t = (distance - a.distance) / (b.distance - a.distance).max(1e-9);
                a.height + (b.height - a.height) * t.clamp(0.0, 1.0)
            }
            (Some(p), None) | (None, Some(p)) => p.height,
            (None, None) => 0.0,
        }
    }
}

struct Vertex {
    point: Point,
    ground: Option<f64>,
    /// Level offset in metres.
    offset: f64,
    fixed: Option<f64>,
    /// Lowest height that clears the water here.
    clear: Option<f64>,
    /// Only footpaths pass here, at ground level.
    cut_only: bool,
}

/// Neighbours of every vertex with the distance that counts for slopes.
type Edges = Vec<Vec<(usize, f64)>>;

/// Lowest of `seed[j] + slope * distance(i, j)` for every vertex `i`.
fn envelope(edges: &Edges, seed: &[f64], slope: f64) -> Vec<f64> {
    let key = |v: f64| {
        // Order-preserving integer form of a float, for the heap.
        let bits = v.to_bits() as i64;
        bits ^ (((bits >> 63) as u64) >> 1) as i64
    };
    let mut value = seed.to_vec();
    let mut heap: BinaryHeap<Reverse<(i64, usize)>> = value
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .map(|(i, &v)| Reverse((key(v), i)))
        .collect();
    while let Some(Reverse((k, i))) = heap.pop() {
        if k > key(value[i]) {
            continue;
        }
        for &(j, d) in &edges[i] {
            let candidate = value[i] + slope * d;
            if candidate < value[j] - 1e-9 {
                value[j] = candidate;
                heap.push(Reverse((key(candidate), j)));
            }
        }
    }
    value
}

/// Highest of `seed[j] - slope * distance(i, j)`.
fn envelope_up(edges: &Edges, seed: &[f64], slope: f64) -> Vec<f64> {
    let negated: Vec<f64> = seed.iter().map(|v| -v).collect();
    envelope(edges, &negated, slope)
        .into_iter()
        .map(|v| -v)
        .collect()
}

/// Lower and upper bounds forced by fixed heights and path caps.
fn bounds(edges: &Edges, vertices: &[Vertex], slope: f64) -> (Vec<f64>, Vec<f64>) {
    let low: Vec<f64> = vertices
        .iter()
        .map(|v| v.fixed.unwrap_or(f64::NEG_INFINITY))
        .collect();
    let high: Vec<f64> = vertices
        .iter()
        .map(|v| match (v.fixed, v.ground) {
            (Some(f), _) => f,
            (None, Some(g)) if v.cut_only => g,
            _ => f64::INFINITY,
        })
        .collect();
    (
        envelope_up(edges, &low, slope),
        envelope(edges, &high, slope),
    )
}

/// Screened smoothing of the targets (Gauss-Seidel), fixed heights held.
fn smooth(edges: &Edges, vertices: &[Vertex], step: f64) -> Vec<f64> {
    let target = |v: &Vertex| v.ground.map(|g| g + v.offset);
    // Vertices without ground start at the average and are interpolated.
    let known: Vec<f64> = vertices.iter().filter_map(target).collect();
    let mean = known.iter().sum::<f64>() / known.len().max(1) as f64;
    let mut height: Vec<f64> = vertices
        .iter()
        .map(|v| v.fixed.or(target(v)).unwrap_or(mean + v.offset))
        .collect();
    for pass in 0..SMOOTHING_PASSES {
        let mut change: f64 = 0.0;
        // Alternate direction so corrections travel both ways.
        for k in 0..vertices.len() {
            let i = if pass % 2 == 0 {
                k
            } else {
                vertices.len() - 1 - k
            };
            let v = &vertices[i];
            if v.fixed.is_some() {
                continue;
            }
            let (mut sum, mut weight) = (0.0, 0.0);
            for &(j, d) in &edges[i] {
                let w = 1.0 / d.max(0.1);
                sum += height[j] * w;
                weight += w;
            }
            if let Some(t) = target(v) {
                let w = step / (SMOOTHING_LENGTH * SMOOTHING_LENGTH);
                sum += t * w;
                weight += w;
            }
            if weight > 0.0 {
                let next = sum / weight;
                change = change.max((next - height[i]).abs());
                height[i] = next;
            }
        }
        if change < 1e-4 {
            break;
        }
    }
    height
}

/// Connected components as lists of vertices.
fn components(edges: &Edges) -> Vec<Vec<usize>> {
    let mut seen = vec![false; edges.len()];
    let mut out = Vec::new();
    for start in 0..edges.len() {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let mut members = vec![start];
        let mut next = 0;
        while next < members.len() {
            for &(j, _) in &edges[members[next]] {
                if !seen[j] {
                    seen[j] = true;
                    members.push(j);
                }
            }
            next += 1;
        }
        out.push(members);
    }
    out
}

fn limit_slope(edges: &Edges, vertices: &[Vertex], height: &mut [f64], limit: f64) {
    for members in components(edges) {
        // Work on the component alone so its own slope can be relaxed.
        let index: BTreeMap<usize, usize> =
            members.iter().enumerate().map(|(k, &i)| (i, k)).collect();
        let local: Edges = members
            .iter()
            .map(|&i| edges[i].iter().map(|&(j, d)| (index[&j], d)).collect())
            .collect();
        let verts: Vec<Vertex> = members.iter().map(|&i| Vertex { ..vertices[i] }).collect();
        let feasible = |slope: f64| {
            let (low, high) = bounds(&local, &verts, slope);
            low.iter().zip(&high).all(|(l, h)| *l <= h + 1e-6)
        };
        let mut slope = limit;
        if !feasible(slope) {
            // The gentlest slope that satisfies every fixed height, if any.
            let (mut lo, mut hi) = (limit, 1_000.0);
            for _ in 0..30 {
                let mid = 0.5 * (lo + hi);
                if feasible(mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            slope = hi;
        }
        let smoothed: Vec<f64> = members.iter().map(|&i| height[i]).collect();
        let cut = envelope(&local, &smoothed, slope);
        let fill = envelope_up(&local, &smoothed, slope);
        let (low, high) = bounds(&local, &verts, slope);
        for (k, &i) in members.iter().enumerate() {
            let balanced = 0.5 * (cut[k] + fill[k]);
            height[i] = verts[k]
                .fixed
                .unwrap_or_else(|| balanced.max(low[k]).min(high[k]));
        }
    }
}

struct Sampled {
    vertices: Vec<Vertex>,
    edges: Edges,
    node_vertex: BTreeMap<NodeId, usize>,
    /// Vertex and arc length, from `a` to `b`.
    segments: BTreeMap<SegmentId, Vec<Station>>,
}

/// A sample along a segment. Several may share the vertex of a level junction.
struct Station {
    vertex: usize,
    /// Arc length from node `a`.
    distance: f64,
    point: Point,
    ground: Option<f64>,
}

/// What has to stay level around road junctions.
#[derive(Default)]
struct Level {
    /// Cut length of the arms at their junction node.
    cuts: BTreeMap<(NodeId, SegmentId), f64>,
    /// Junction nodes joined to another one, mapped to the node whose height they share.
    joined: BTreeMap<NodeId, NodeId>,
}

impl Level {
    fn root(&self, node: NodeId) -> NodeId {
        self.joined.get(&node).copied().unwrap_or(node)
    }

    fn find(network: &Network, wanted: impl Fn(SegmentId) -> bool) -> Result<Self, RoadError> {
        let road =
            |id: SegmentId| wanted(id) && network.segment(id).is_ok_and(|s| !s.kind.is_path());
        let mut level = Self::default();
        for (id, node) in network.nodes() {
            let arms = network.arms(id);
            if node.roundabout.is_none()
                && arms.len() > 2
                && arms.iter().any(|&s| road(s))
                && let Some(junction) = junction::layout(network, id)?
            {
                for arm in junction.arms {
                    level.cuts.insert((id, arm.segment), arm.cut);
                }
            }
        }
        // Fixed height of every group of joined nodes: two different ones stay apart.
        let mut fixed: BTreeMap<NodeId, f64> = network
            .nodes()
            .filter_map(|(id, n)| match n.elevation {
                Elevation::Auto => None,
                Elevation::Fixed(h) => Some((id, h)),
            })
            .collect();
        for (id, segment) in network.segments() {
            let (Some(&a), Some(&b)) = (
                level.cuts.get(&(segment.a, id)),
                level.cuts.get(&(segment.b, id)),
            ) else {
                continue;
            };
            let (from, to) = (level.root(segment.a), level.root(segment.b));
            if !road(id)
                || from == to
                || network.node(segment.a)?.level != segment.level
                || network.node(segment.b)?.level != segment.level
                || geom::length_of(&network.centerline(id)?) > a + b + SHORT_LINK
            {
                continue;
            }
            match (fixed.get(&from).copied(), fixed.get(&to).copied()) {
                (Some(x), Some(y)) if (x - y).abs() > 1e-6 => continue,
                (_, Some(y)) => {
                    fixed.insert(from, y);
                }
                _ => {}
            }
            for root in level.joined.values_mut() {
                if *root == to {
                    *root = from;
                }
            }
            level.joined.insert(to, from);
        }
        Ok(level)
    }
}

/// Height a road surface imposes on a footpath at a point of a level.
type Pin<'a> = &'a dyn Fn(Point, i8) -> Option<f64>;

fn sample(
    network: &Network,
    terrain: &dyn Terrain,
    only: Option<bool>,
    level_junctions: bool,
) -> Result<Sampled, RoadError> {
    let wanted = |id: SegmentId| {
        network
            .segment(id)
            .is_ok_and(|s| only.is_none_or(|path| s.kind.is_path() == path))
    };
    let ground = |p: Point| terrain.height(p.x, p.z).filter(|h| h.is_finite());
    let clear = |p: Point| {
        let ground = ground(p)?;
        let water = terrain.water(p.x, p.z).filter(|w| *w > ground)?;
        Some(water + crate::WATER_CLEARANCE)
    };
    let mut out = Sampled {
        vertices: Vec::new(),
        edges: Vec::new(),
        node_vertex: BTreeMap::new(),
        segments: BTreeMap::new(),
    };
    let level = if level_junctions {
        Level::find(network, wanted)?
    } else {
        Level::default()
    };
    // Nodes whose height others share come first.
    let mut nodes: Vec<_> = network.nodes().collect();
    nodes.sort_by_key(|&(id, _)| level.root(id) != id);
    for (id, node) in nodes {
        if !network.arms(id).iter().any(|&s| wanted(s)) {
            continue;
        }
        let fixed = match node.elevation {
            Elevation::Auto => None,
            Elevation::Fixed(h) => Some(h),
        };
        if level.root(id) != id
            && let Some(&shared) = out.node_vertex.get(&level.root(id))
        {
            out.node_vertex.insert(id, shared);
            let vertex = &mut out.vertices[shared];
            vertex.fixed = vertex.fixed.or(fixed);
            vertex.clear = match (vertex.clear, clear(node.position)) {
                (Some(x), Some(y)) => Some(x.max(y)),
                (x, y) => x.or(y),
            };
            continue;
        }
        let paths_only = node.level == 0
            && network
                .arms(id)
                .iter()
                .all(|&s| network.segment(s).is_ok_and(|s| s.kind.is_path()));
        out.node_vertex.insert(id, out.vertices.len());
        out.vertices.push(Vertex {
            point: node.position,
            ground: ground(node.position),
            offset: f64::from(node.level) * LEVEL_HEIGHT,
            fixed,
            clear: clear(node.position),
            cut_only: paths_only,
        });
        out.edges.push(Vec::new());
    }
    for (id, segment) in network.segments() {
        if !wanted(id) {
            continue;
        }
        let step = if segment.kind.is_path() {
            PATH_SAMPLE_STEP
        } else {
            SAMPLE_STEP
        };
        let line = network.polyline(id, step)?;
        let total = geom::length_of(&line);
        let (a, b) = (network.node(segment.a)?, network.node(segment.b)?);
        let (Some(&first), Some(&last)) = (
            out.node_vertex.get(&segment.a),
            out.node_vertex.get(&segment.b),
        ) else {
            return Err(RoadError::UnknownNode);
        };
        let ramp = |from: i8| {
            (f64::from((from - segment.level).abs()) * LEVEL_HEIGHT / RAMP_GRADE).min(total * 0.5)
        };
        let (ramp_a, ramp_b) = (ramp(a.level), ramp(b.level));
        // Level zones of the junctions at both ends. A short link that could not join them
        // keeps its whole length for the difference in height.
        let cut = |node: NodeId, own: i8| {
            let cut = level.cuts.get(&(node, id)).copied();
            cut.filter(|_| own == segment.level).unwrap_or(0.0)
        };
        let (mut level_a, mut level_b) = (cut(segment.a, a.level), cut(segment.b, b.level));
        if first != last
            && level_a > 0.0
            && level_b > 0.0
            && total <= level_a + level_b + SHORT_LINK
        {
            (level_a, level_b) = (0.0, 0.0);
        }
        // Two nodes joined by a short link: nothing between them leaves their height.
        let joined = first == last && total <= level_a + level_b + SHORT_LINK && level_a > 0.0;
        let height_level = f64::from(segment.level);
        let mut chain = vec![Station {
            vertex: first,
            distance: 0.0,
            point: line[0],
            ground: ground(line[0]),
        }];
        let mut run = 0.0;
        for i in 1..line.len() {
            let before = run;
            run += dist(line[i - 1], line[i]);
            // The zone reaches the first sample at or beyond the cut, so the cut is level.
            let after = line
                .get(i + 1)
                .map_or(run, |&next| run + dist(line[i], next));
            let vertex = if i + 1 == line.len() {
                last
            } else if joined || before < level_a {
                first
            } else if total - after < level_b {
                last
            } else {
                let offset = if run < ramp_a {
                    f64::from(a.level) + (height_level - f64::from(a.level)) * run / ramp_a
                } else if total - run < ramp_b {
                    f64::from(b.level)
                        + (height_level - f64::from(b.level)) * (total - run) / ramp_b
                } else {
                    height_level
                } * LEVEL_HEIGHT;
                out.vertices.push(Vertex {
                    point: line[i],
                    ground: ground(line[i]),
                    offset,
                    fixed: None,
                    clear: clear(line[i]),
                    cut_only: segment.kind.is_path() && offset == 0.0,
                });
                out.edges.push(Vec::new());
                out.vertices.len() - 1
            };
            chain.push(Station {
                vertex,
                distance: run,
                point: line[i],
                ground: ground(line[i]),
            });
        }
        // A roundabout is level: distance inside its ring does not count.
        let flat = |node: &crate::graph::Node| {
            node.roundabout.map_or(0.0, |r| {
                r.radius + f64::from(crate::graph::MAX_LANES) * crate::graph::LANE_WIDTH * 0.5
            })
        };
        let (flat_a, flat_b) = (flat(a), total - flat(b));
        for pair in chain.windows(2) {
            let (i, from) = (pair[0].vertex, pair[0].distance);
            let (j, to) = (pair[1].vertex, pair[1].distance);
            if i == j {
                continue;
            }
            let counted = (to.min(flat_b) - from.max(flat_a)).max(0.0);
            out.edges[i].push((j, counted));
            out.edges[j].push((i, counted));
        }
        out.segments.insert(id, chain);
    }
    Ok(out)
}

/// Computes heights for every node and segment.
pub fn solve(
    network: &Network,
    terrain: &dyn Terrain,
    options: ProfileOptions,
) -> Result<Profile, RoadError> {
    solve_part(network, terrain, options, None, &|_, _| None)
}

/// [`solve`] for only the footpaths (`Some(true)`) or only the roads (`Some(false)`), holding
/// the heights `pin` gives to footpaths.
pub(crate) fn solve_part(
    network: &Network,
    terrain: &dyn Terrain,
    options: ProfileOptions,
    only: Option<bool>,
    pin: Pin,
) -> Result<Profile, RoadError> {
    if options
        .max_slope
        .is_some_and(|s| !(0.001..=1.0).contains(&s))
    {
        return Err(RoadError::Invalid("maximum slope"));
    }
    let Sampled {
        mut vertices,
        edges,
        node_vertex,
        segments,
    } = {
        let flat = sample(network, terrain, only, only != Some(true))?;
        // Fixed heights come first: give up the level junctions if they need that length.
        let fits = |limit| {
            let (low, high) = bounds(&flat.edges, &flat.vertices, limit);
            low.iter().zip(&high).all(|(l, h)| *l <= h + 1e-6)
        };
        if only != Some(true) && !options.max_slope.is_none_or(fits) {
            sample(network, terrain, only, false)?
        } else {
            flat
        }
    };
    let mut pinned = vec![false; vertices.len()];
    if only == Some(true) {
        for (v, pinned) in vertices.iter_mut().zip(&mut pinned) {
            let level = (v.offset / LEVEL_HEIGHT).round();
            if (v.offset - level * LEVEL_HEIGHT).abs() < 0.5
                && let Some(height) = pin(v.point, level as i8)
            {
                v.fixed = Some(height);
                *pinned = true;
            }
        }
    }
    let step = if only == Some(true) {
        PATH_SAMPLE_STEP
    } else {
        SAMPLE_STEP
    };
    let mut height = smooth(&edges, &vertices, step);
    if let Some(limit) = options.max_slope {
        limit_slope(&edges, &vertices, &mut height, limit);
    } else {
        for (h, v) in height.iter_mut().zip(&vertices) {
            if let (None, Some(ground), true) = (v.fixed, v.ground, v.cut_only) {
                *h = h.min(ground);
            }
        }
    }

    // Water is cleared after everything else, with ramps no steeper than the roads may be.
    let seed: Vec<f64> = vertices
        .iter()
        .map(|v| v.clear.unwrap_or(f64::NEG_INFINITY))
        .collect();
    let above_water = envelope_up(&edges, &seed, options.max_slope.unwrap_or(RAMP_GRADE));
    for ((h, v), low) in height.iter_mut().zip(&vertices).zip(&above_water) {
        if v.fixed.is_none() {
            *h = h.max(*low);
        }
    }

    let mut profile = Profile {
        nodes: node_vertex.iter().map(|(&n, &i)| (n, height[i])).collect(),
        ..Profile::default()
    };
    for (id, chain) in segments {
        let segment = network.segment(id)?;
        if let Some(limit) = options.max_slope {
            let grade = chain
                .windows(2)
                .map(|w| {
                    let rise = height[w[1].vertex] - height[w[0].vertex];
                    rise.abs() / (w[1].distance - w[0].distance).max(0.1)
                })
                .fold(0.0, f64::max);
            if grade > limit + GRADE_SLACK {
                profile.issues.push(ProfileIssue::TooSteep {
                    segment: id,
                    grade,
                    limit,
                });
            }
        }
        if segment.kind.is_path() && segment.level == 0 {
            let fill = chain
                .iter()
                .filter(|&&Station { vertex: i, .. }| {
                    !pinned[i] && vertices[i].offset == 0.0 && height[i] > above_water[i]
                })
                .filter_map(|s| Some(height[s.vertex] - s.ground?))
                .fold(0.0, f64::max);
            if fill > FILL_SLACK {
                profile
                    .issues
                    .push(ProfileIssue::PathNeedsFill { segment: id, fill });
            }
        }
        let points = chain
            .into_iter()
            .map(|s| ProfilePoint {
                distance: s.distance,
                point: s.point,
                height: height[s.vertex],
                ground: s.ground,
            })
            .collect();
        profile.segments.insert(id, points);
    }
    Ok(profile)
}
