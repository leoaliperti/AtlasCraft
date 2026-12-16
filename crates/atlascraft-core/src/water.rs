//! Rivers and lakes.
//!
//! Both are rules, not painted data: a river is a line with a width and a depth, a lake a point
//! and a level. What follows from them is derived from the painted ground and computed again when
//! that ground changes, so deleting a river or lake leaves the ground as it was painted.
//!
//! A river flows from its first point to its last. Its water surface follows the lowest ground
//! met so far along the way, so it never goes uphill; where the ground rises again the bed is cut
//! through it. A river only lowers the ground, and it leaves void samples void.
//!
//! A lake floods the samples below its level that are connected to its point. It must be closed
//! by painted ground at or above the level: one that reaches void would pour into the sea.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::command::{CommandError, within};
use crate::terrain::{CHUNK_LEN, Chunk, ChunkKey, MAX_COORDINATE, MAX_HEIGHT, Terrain, locate};

/// Narrowest and widest river in metres.
pub const RIVER_WIDTH: (f64, f64) = (1.0, 200.0);
/// Shallowest and deepest river bed below the water, in metres.
pub const RIVER_DEPTH: (f64, f64) = (0.25, 20.0);
/// Most points of one river.
pub const MAX_RIVER_POINTS: usize = 1_000;
/// Longest river in metres.
pub const MAX_RIVER_LENGTH: f64 = 20_000.0;
/// Most rivers on a map.
pub const MAX_RIVERS: usize = 128;
/// Most lakes on a map.
pub const MAX_LAKES: usize = 64;
/// Most terrain samples one lake may flood.
pub const MAX_LAKE_SAMPLES: usize = 2_000_000;
/// Deepest a new river may have to cut into the ground, in metres.
pub const MAX_RIVER_CUT: f32 = 30.0;
/// How far below its banks the water of a river stands.
const FREEBOARD: f32 = 0.2;
/// Most samples the beds of all rivers may make the editor visit.
const MAX_BED_VISITS: u64 = 40_000_000;

/// A river.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct River {
    pub id: u64,
    /// World positions `[x, z]`, from the source to the mouth.
    pub points: Vec<[f64; 2]>,
    pub width: f64,
    /// Metres from the water surface to the bed.
    pub depth: f64,
}

/// A lake.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lake {
    pub id: u64,
    /// World position `[x, z]` inside the lake.
    pub point: [f64; 2],
    /// Height of the water surface.
    pub level: f32,
}

/// Why a lake cannot hold water.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum LakeProblem {
    #[error("there is no painted ground at the lake's point")]
    NoGround,
    #[error("the ground at the point is at {ground:.2} m, not below the level of {level:.2} m")]
    NotBelowLevel { ground: f32, level: f32 },
    #[error(
        "the water would leak into the sea or the empty map near [{x:.1}, {z:.1}]; \
         lower the level or close the basin"
    )]
    Leaks { x: f64, z: f64 },
    #[error("the lake would cover more than {MAX_LAKE_SAMPLES} terrain samples")]
    TooLarge,
}

/// Distance from `p` to the segment `a b`, and the part of the segment at the nearest point.
pub(crate) fn to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
    let length = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if length > 0.0 {
        ((ap[0] * ab[0] + ap[1] * ab[1]) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((ap[0] - ab[0] * t).hypot(ap[1] - ab[1] * t), t)
}

fn length(points: &[[f64; 2]]) -> f64 {
    points
        .windows(2)
        .map(|w| match w {
            [a, b] => (b[0] - a[0]).hypot(b[1] - a[1]),
            _ => 0.0,
        })
        .sum()
}

impl River {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        within("width", self.width, RIVER_WIDTH.0, RIVER_WIDTH.1)?;
        within("depth", self.depth, RIVER_DEPTH.0, RIVER_DEPTH.1)?;
        if !(2..=MAX_RIVER_POINTS).contains(&self.points.len()) {
            return Err(CommandError::RiverPoints);
        }
        for value in self.points.iter().flatten() {
            within("points", *value, -MAX_COORDINATE, MAX_COORDINATE)?;
        }
        if !(1.0..=MAX_RIVER_LENGTH).contains(&length(&self.points)) {
            return Err(CommandError::RiverLength);
        }
        Ok(())
    }

    /// Half the width, but never so little that no sample lies inside.
    fn half(&self, cell: f64) -> f64 {
        (self.width / 2.0).max(cell)
    }

    /// Upper bound of the samples visited to shape the bed.
    fn visits(&self, cell: f64) -> u64 {
        let reach = self.half(cell) + f64::from(MAX_RIVER_CUT) + 4.0;
        let pieces = self.points.len() as f64 + length(&self.points) / (2.0 * reach);
        let side = 4.0 * reach / cell + 2.0;
        (pieces * side * side).min(1e18) as u64
    }
}

/// Whether these rivers are within the limits of one map.
pub(crate) fn rivers_fit<'a>(cell: f32, rivers: impl Iterator<Item = &'a River>) -> bool {
    let (count, visits) = rivers.fold((0usize, 0u64), |(count, visits), river| {
        (
            count + 1,
            visits.saturating_add(river.visits(f64::from(cell))),
        )
    });
    count <= MAX_RIVERS && visits <= MAX_BED_VISITS
}

/// A point of a river's long section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Station {
    /// World `[x, z]` on the centre line.
    pub at: [f64; 2],
    /// Height of the water.
    pub surface: f32,
    /// Metres from the source along the line.
    along: f64,
}

/// What the painted ground decides for one river.
#[derive(Debug)]
pub(crate) struct Bed {
    pub(crate) profile: Vec<Station>,
    /// Chunks of the painted ground the long section was read from.
    pub(crate) reads: BTreeSet<ChunkKey>,
    /// Per chunk, the height the ground is cut down to and the height of the water.
    pub(crate) chunks: BTreeMap<ChunkKey, (Chunk, Chunk)>,
    /// Most the ground had to be cut at the centre line.
    pub(crate) deepest: f32,
}

/// The water height at `along` metres, between the two stations around it.
fn surface_at(profile: &[Station], along: f64) -> f32 {
    let next = profile.partition_point(|s| s.along < along);
    let after = profile.get(next).or(profile.last());
    let before = profile.get(next.saturating_sub(1));
    match (before, after) {
        (Some(a), Some(b)) if b.along > a.along => {
            let t = ((along - a.along) / (b.along - a.along)).clamp(0.0, 1.0) as f32;
            // Never above the station before, whatever the rounding.
            (a.surface + (b.surface - a.surface) * t).min(a.surface)
        }
        (_, Some(b)) => b.surface,
        _ => 0.0,
    }
}

/// The long section of a river over the painted ground.
fn profile(base: &Terrain, river: &River, reads: &mut BTreeSet<ChunkKey>) -> (Vec<Station>, f32) {
    let cell = f64::from(base.cell_size());
    let step = (river.width / 4.0).max(cell);
    let half = river.half(cell);
    let mut height = |p: [f64; 2]| {
        let (ix, iz) = ((p[0] / cell).floor() as i32, (p[1] / cell).floor() as i32);
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            reads.insert(locate(ix + dx, iz + dz).0);
        }
        base.height_at(p[0] as f32, p[1] as f32)
    };
    let mut stations = Vec::new();
    let (mut surface, mut along, mut deepest) = (MAX_HEIGHT, 0.0, 0.0f32);
    for pair in river.points.windows(2) {
        let &[a, b] = pair else { continue };
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        if long <= 0.0 {
            continue;
        }
        let across = [-(b[1] - a[1]) / long * half, (b[0] - a[0]) / long * half];
        let count = (long / step).ceil().max(1.0) as u32;
        // The first point of a later segment is the last one of the segment before.
        for i in u32::from(!stations.is_empty())..=count {
            let t = f64::from(i) / f64::from(count);
            let at = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            let centre = height(at);
            let bank = [
                centre,
                height([at[0] + across[0], at[1] + across[1]]),
                height([at[0] - across[0], at[1] - across[1]]),
            ]
            .into_iter()
            .flatten()
            .reduce(f32::min);
            // Nothing painted around is the sea.
            surface = surface.min(bank.map_or(0.0, |h| h - FREEBOARD).max(0.0));
            if let Some(centre) = centre {
                deepest = deepest.max(centre - (surface - river.depth as f32));
            }
            stations.push(Station {
                at,
                surface,
                along: along + long * t,
            });
        }
        along += long;
    }
    (stations, deepest)
}

/// Works out the bed of a river. The cross section is flat in the middle, meets the water surface
/// at half the width and goes on rising at 45 degrees until it leaves the painted ground.
pub(crate) fn bed(base: &Terrain, river: &River) -> Bed {
    let cell = f64::from(base.cell_size());
    let mut reads = BTreeSet::new();
    let (profile, deepest) = profile(base, river, &mut reads);
    let half = river.half(cell);
    let reach = half + f64::from(deepest.min(MAX_RIVER_CUT)) + 4.0;
    let water_reach = half + 1.5 * cell;

    // Nearest distance to the line and the position along it, for every sample within reach.
    let mut nearest: BTreeMap<ChunkKey, Vec<(f32, f64)>> = BTreeMap::new();
    let mut along = 0.0;
    for pair in river.points.windows(2) {
        let &[a, b] = pair else { continue };
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        if long <= 0.0 {
            continue;
        }
        // Short pieces keep the boxes around them small.
        let pieces = (long / (2.0 * reach)).ceil().max(1.0) as u32;
        for piece in 0..pieces {
            let ends = [piece, piece + 1].map(|i| f64::from(i) / f64::from(pieces));
            let [p, q] = ends.map(|t| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            let range = |axis: usize| {
                let (low, high) = (p[axis].min(q[axis]), p[axis].max(q[axis]));
                ((low - reach) / cell).ceil() as i32..=((high + reach) / cell).floor() as i32
            };
            for iz in range(1) {
                for ix in range(0) {
                    let at = [f64::from(ix) * cell, f64::from(iz) * cell];
                    let (distance, t) = to_segment(at, p, q);
                    if distance > reach {
                        continue;
                    }
                    let (key, index) = locate(ix, iz);
                    let chunk = nearest
                        .entry(key)
                        .or_insert_with(|| vec![(f32::INFINITY, 0.0); CHUNK_LEN]);
                    if let Some(slot) = chunk.get_mut(index)
                        && (distance as f32) < slot.0
                    {
                        let s = along + long * (ends[0] + (ends[1] - ends[0]) * t);
                        *slot = (distance as f32, s);
                    }
                }
            }
        }
        along += long;
    }

    let depth = river.depth as f32;
    let chunks = nearest
        .into_iter()
        .map(|(key, samples)| {
            let (mut cut, mut water) = (Chunk::void(), Chunk::void());
            for (index, (distance, s)) in samples.into_iter().enumerate() {
                if !distance.is_finite() {
                    continue;
                }
                let surface = surface_at(&profile, s);
                let part = distance / half as f32;
                let target = if part <= 1.0 {
                    surface - depth * (1.0 - part.powi(4))
                } else {
                    surface + (distance - half as f32)
                };
                cut.set(index, Some(target));
                if f64::from(distance) <= water_reach {
                    water.set(index, Some(surface));
                }
            }
            (key, (cut, water))
        })
        .collect();
    Bed {
        profile,
        reads,
        chunks,
        deepest,
    }
}

/// The painted chunk with every river bed cut into it.
pub(crate) fn carve<'a>(
    base: &Terrain,
    key: ChunkKey,
    beds: impl Iterator<Item = &'a Arc<Bed>>,
) -> Option<Arc<Chunk>> {
    let painted = base.chunk(key)?;
    let mut carved: Option<Chunk> = None;
    for (cut, _) in beds.filter_map(|bed| bed.chunks.get(&key)) {
        for index in 0..CHUNK_LEN {
            let Some(target) = cut.get(index) else {
                continue;
            };
            if let Some(height) = carved.as_ref().unwrap_or(painted).get(index)
                && target < height
            {
                carved
                    .get_or_insert_with(|| (**painted).clone())
                    .set(index, Some(target));
            }
        }
    }
    Some(carved.map_or_else(|| Arc::clone(painted), Arc::new))
}

/// What flooding a lake found.
#[derive(Debug)]
pub(crate) struct Fill {
    /// Chunks of the ground that were read: a change in one of them may change the lake.
    pub(crate) reads: BTreeSet<ChunkKey>,
    /// Height of the water per sample, on the flooded samples and one sample around them.
    pub(crate) water: BTreeMap<ChunkKey, Chunk>,
    pub(crate) problem: Option<LakeProblem>,
    /// Number of flooded samples.
    pub(crate) flooded: usize,
}

/// Steps to the samples that share a triangle edge with a sample.
const EDGES: [(i32, i32); 6] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, -1), (-1, 1)];

pub(crate) fn fill(ground: &Terrain, lake: &Lake) -> Fill {
    let cell = f64::from(ground.cell_size());
    let start = lake.point.map(|v| (v / cell).round() as i32);
    let level = lake.level;
    let mut found = Fill {
        reads: BTreeSet::new(),
        water: BTreeMap::new(),
        problem: None,
        flooded: 0,
    };
    let fail = |mut found: Fill, problem| {
        found.water.clear();
        found.flooded = 0;
        found.problem = Some(problem);
        found
    };
    let set = |water: &mut BTreeMap<ChunkKey, Chunk>, (ix, iz): (i32, i32)| {
        let (key, index) = locate(ix, iz);
        water
            .entry(key)
            .or_insert_with(Chunk::void)
            .set(index, Some(level));
    };
    let wet = |water: &BTreeMap<ChunkKey, Chunk>, (ix, iz): (i32, i32)| {
        let (key, index) = locate(ix, iz);
        water.get(&key).is_some_and(|c| c.get(index).is_some())
    };
    let first = (start[0], start[1]);
    found.reads.insert(locate(first.0, first.1).0);
    match ground.sample(first.0, first.1) {
        None => return fail(found, LakeProblem::NoGround),
        Some(height) if height >= level => {
            return fail(
                found,
                LakeProblem::NotBelowLevel {
                    ground: height,
                    level,
                },
            );
        }
        Some(_) => {}
    }
    set(&mut found.water, first);
    found.flooded = 1;
    let mut open = vec![first];
    while let Some((ix, iz)) = open.pop() {
        for (dx, dz) in EDGES {
            let next = (ix + dx, iz + dz);
            found.reads.insert(locate(next.0, next.1).0);
            match ground.sample(next.0, next.1) {
                None => {
                    let problem = LakeProblem::Leaks {
                        x: f64::from(next.0) * cell,
                        z: f64::from(next.1) * cell,
                    };
                    return fail(found, problem);
                }
                Some(height) if height < level && !wet(&found.water, next) => {
                    set(&mut found.water, next);
                    found.flooded += 1;
                    if found.flooded > MAX_LAKE_SAMPLES {
                        return fail(found, LakeProblem::TooLarge);
                    }
                    open.push(next);
                }
                Some(_) => {}
            }
        }
    }
    // A cell is drawn when all its corners have water, so the shore gets one more ring.
    let mut shore = Vec::new();
    for (&(cx, cz), chunk) in &found.water {
        for index in (0..CHUNK_LEN).filter(|&i| chunk.get(i).is_some()) {
            let side = crate::terrain::CHUNK_SAMPLES;
            let ix = cx * side + index as i32 % side;
            let iz = cz * side + index as i32 / side;
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let next = (ix + dx, iz + dz);
                    if !wet(&found.water, next) {
                        shore.push(next);
                    }
                }
            }
        }
    }
    for next in shore {
        if ground.sample(next.0, next.1).is_some() {
            set(&mut found.water, next);
        }
    }
    found
}

/// The water of one chunk over the ground: the lowest where several bodies meet.
pub(crate) fn surface<'a>(
    ground: &Terrain,
    key: ChunkKey,
    bodies: impl Iterator<Item = &'a Chunk>,
) -> Option<Arc<Chunk>> {
    let ground = ground.chunk(key)?;
    let mut water: Option<Chunk> = None;
    for body in bodies {
        for index in 0..CHUNK_LEN {
            let Some(level) = body.get(index) else {
                continue;
            };
            if ground.get(index).is_none() {
                continue;
            }
            let chunk = water.get_or_insert_with(Chunk::void);
            if chunk.get(index).is_none_or(|old| level < old) {
                chunk.set(index, Some(level));
            }
        }
    }
    water.map(Arc::new)
}

/// A flat or sloped piece of water surface: world `[x, y, z]` corners, counter-clockwise seen
/// from above (north-west, south-west, south-east, north-east).
pub type Quad = [[f64; 3]; 4];

/// The water surface as quads, where it stands above the ground. Level stretches along a row of
/// cells are one quad.
pub(crate) fn quads(water: &Terrain, ground: &Terrain) -> Vec<Quad> {
    let mut quads = Vec::new();
    for (key, _) in water.chunks() {
        chunk_quads(water, ground, key, &mut quads);
    }
    quads
}

/// Adds the quads of the cells of one chunk.
pub(crate) fn chunk_quads(
    water: &Terrain,
    ground: &Terrain,
    (cx, cz): ChunkKey,
    quads: &mut Vec<Quad>,
) {
    if water.chunk((cx, cz)).is_none() {
        return;
    }
    let cell = f64::from(water.cell_size());
    let side = crate::terrain::CHUNK_SAMPLES;
    for z in cz * side..(cz + 1) * side {
        // The level run being grown, as its height; its quad is the last one.
        let mut run: Option<f32> = None;
        for x in cx * side..(cx + 1) * side {
            let corners = [(x, z), (x, z + 1), (x + 1, z + 1), (x + 1, z)];
            let heights = corners.map(|(x, z)| water.sample(x, z));
            let [Some(a), Some(b), Some(c), Some(d)] = heights else {
                run = None;
                continue;
            };
            let heights = [a, b, c, d];
            let shows = corners
                .iter()
                .zip(heights)
                .any(|(&(x, z), level)| ground.sample(x, z).is_some_and(|h| h < level));
            if !shows {
                run = None;
                continue;
            }
            let level = heights.iter().all(|h| *h == a);
            if level && run == Some(a) {
                if let Some([_, _, south, north]) = quads.last_mut() {
                    south[0] += cell;
                    north[0] += cell;
                }
                continue;
            }
            run = level.then_some(a);
            let mut quad = [[0.0; 3]; 4];
            for ((slot, (x, z)), height) in quad.iter_mut().zip(corners).zip(heights) {
                *slot = [f64::from(x) * cell, f64::from(height), f64::from(z) * cell];
            }
            quads.push(quad);
        }
    }
}
