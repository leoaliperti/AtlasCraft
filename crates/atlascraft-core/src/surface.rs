//! Painted surfaces: what the ground is made of, for the look of the map and for the grip of a
//! game's vehicles. They lie over the ground and the roads alike and change no height.
//!
//! Each terrain sample has at most one surface, which covers the square of one cell around it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use atlascraft_roads::mesh::{Material, Mesh, Meshes};
use serde::{Deserialize, Serialize};

use crate::command::CommandError;
use crate::scatter;
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES, ChunkKey, MAX_CHUNKS, locate};
use crate::water::to_segment;

/// Most samples one command may visit, which bounds the time it takes.
const MAX_VISITS: f64 = 100_000_000.0;

/// What the ground or a road is covered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Asphalt,
    /// Cracked, patched or crumbling asphalt.
    BrokenAsphalt,
    Grass,
    Gravel,
    Mud,
    /// Ice, oil or anything else with hardly any grip.
    Slippery,
}

impl Surface {
    pub const ALL: [Self; 6] = [
        Self::Asphalt,
        Self::BrokenAsphalt,
        Self::Grass,
        Self::Gravel,
        Self::Mud,
        Self::Slippery,
    ];

    /// The number that stands for it in files; 0 means not painted.
    pub fn code(self) -> u8 {
        match self {
            Self::Asphalt => 1,
            Self::BrokenAsphalt => 2,
            Self::Grass => 3,
            Self::Gravel => 4,
            Self::Mud => 5,
            Self::Slippery => 6,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.code() == code)
    }

    /// Its name in commands and exports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Asphalt => "asphalt",
            Self::BrokenAsphalt => "broken_asphalt",
            Self::Grass => "grass",
            Self::Gravel => "gravel",
            Self::Mud => "mud",
            Self::Slippery => "slippery",
        }
    }

    /// sRGB colour that stands for it in the editor and in pictures.
    pub fn color(self) -> [u8; 3] {
        match self {
            Self::Asphalt => [58, 60, 66],
            Self::BrokenAsphalt => [122, 112, 104],
            Self::Grass => [74, 142, 52],
            Self::Gravel => [188, 172, 140],
            Self::Mud => [98, 62, 34],
            Self::Slippery => [150, 206, 232],
        }
    }
}

/// One square of samples, as large as a terrain chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceChunk(Box<[u8]>);

impl SurfaceChunk {
    fn empty() -> Self {
        Self(vec![0; CHUNK_LEN].into_boxed_slice())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(|code| *code == 0)
    }

    pub(crate) fn codes(&self) -> &[u8] {
        &self.0
    }

    /// Reads the codes of a file; `None` if they are not those of a chunk with something in it.
    pub(crate) fn from_codes(codes: Vec<u8>) -> Option<Self> {
        let known = |code: &u8| *code == 0 || Surface::from_code(*code).is_some();
        let valid = codes.len() == CHUNK_LEN && codes.iter().all(known);
        let chunk = Self(codes.into_boxed_slice());
        (valid && !chunk.is_empty()).then_some(chunk)
    }
}

/// The painted surfaces of a map.
#[derive(Clone, Debug)]
pub struct Surfaces {
    cell_size: f32,
    chunks: BTreeMap<ChunkKey, Arc<SurfaceChunk>>,
}

impl Surfaces {
    pub(crate) fn new(cell_size: f32) -> Self {
        Self {
            cell_size,
            chunks: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// The surface painted on a sample.
    pub fn sample(&self, ix: i32, iz: i32) -> Option<Surface> {
        let (key, index) = locate(ix, iz);
        let code = self.chunks.get(&key)?.0.get(index)?;
        Surface::from_code(*code)
    }

    /// The surface painted at a world position `[x, z]`.
    pub fn at(&self, position: [f64; 2]) -> Option<Surface> {
        let [ix, iz] = position.map(|v| self.nearest(v));
        self.sample(ix, iz)
    }

    fn nearest(&self, metres: f64) -> i32 {
        (metres / f64::from(self.cell_size)).round() as i32
    }

    /// The surfaces that are painted somewhere.
    pub fn used(&self) -> BTreeSet<Surface> {
        let codes: BTreeSet<u8> = self
            .chunks
            .values()
            .flat_map(|c| c.0.iter().copied())
            .collect();
        codes.into_iter().filter_map(Surface::from_code).collect()
    }

    /// The lowest and highest sample `[ix, iz]` that are painted.
    pub fn extent(&self) -> Option<([i32; 2], [i32; 2])> {
        let mut found: Option<([i32; 2], [i32; 2])> = None;
        for (key, chunk) in &self.chunks {
            for (i, _) in chunk.0.iter().enumerate().filter(|(_, code)| **code != 0) {
                let i = i as i32;
                let at = [
                    key.0 * CHUNK_SAMPLES + i % CHUNK_SAMPLES,
                    key.1 * CHUNK_SAMPLES + i / CHUNK_SAMPLES,
                ];
                let (low, high) = found.get_or_insert((at, at));
                for axis in 0..2 {
                    low[axis] = low[axis].min(at[axis]);
                    high[axis] = high[axis].max(at[axis]);
                }
            }
        }
        found
    }

    /// Painted area of each surface in square metres.
    pub fn areas(&self) -> BTreeMap<Surface, f64> {
        let cell = f64::from(self.cell_size);
        let mut areas = BTreeMap::new();
        for chunk in self.chunks.values() {
            for surface in chunk.0.iter().filter_map(|c| Surface::from_code(*c)) {
                *areas.entry(surface).or_insert(0.0) += cell * cell;
            }
        }
        areas
    }

    pub(crate) fn chunks(&self) -> impl Iterator<Item = (ChunkKey, &SurfaceChunk)> {
        self.chunks.iter().map(|(key, chunk)| (*key, &**chunk))
    }

    pub(crate) fn chunk(&self, key: ChunkKey) -> Option<&Arc<SurfaceChunk>> {
        self.chunks.get(&key)
    }

    pub(crate) fn replace(&mut self, key: ChunkKey, chunk: Option<Arc<SurfaceChunk>>) {
        match chunk {
            Some(chunk) => self.chunks.insert(key, chunk),
            None => self.chunks.remove(&key),
        };
    }

    /// The chunks a stroke leaves behind; `None` as the surface takes the paint off.
    pub(crate) fn stroke(
        &self,
        surface: Option<Surface>,
        points: &[[f64; 2]],
        radius: f64,
    ) -> Result<BTreeMap<ChunkKey, Option<Arc<SurfaceChunk>>>, CommandError> {
        scatter::check_stroke(points, radius)?;
        let cell = f64::from(self.cell_size);
        // Short pieces, so that a slanted line does not visit the whole box around it.
        let piece = (radius * 2.0).max(cell * 8.0);
        let mut pieces = Vec::new();
        let mut visits = 0.0;
        for (a, b) in scatter::segments(points) {
            let count = ((a[0] - b[0]).hypot(a[1] - b[1]) / piece).ceil().max(1.0);
            visits += count * ((piece + 2.0 * radius) / cell + 1.0).powi(2);
            if visits > MAX_VISITS {
                return Err(CommandError::StrokeTooLarge);
            }
            let at = |t: f64| [0, 1].map(|i| a[i] + (b[i] - a[i]) * t / count);
            pieces.extend((0..count as u32).map(|i| (at(f64::from(i)), at(f64::from(i) + 1.0))));
        }
        let code = surface.map_or(0, Surface::code);
        let mut painted: BTreeMap<ChunkKey, SurfaceChunk> = BTreeMap::new();
        for (a, b) in pieces {
            let range = |axis: usize| {
                let low = (a[axis].min(b[axis]) - radius) / cell;
                let high = (a[axis].max(b[axis]) + radius) / cell;
                low.ceil() as i32..=high.floor() as i32
            };
            for iz in range(1) {
                for ix in range(0) {
                    let at = [f64::from(ix) * cell, f64::from(iz) * cell];
                    if to_segment(at, a, b).0 > radius {
                        continue;
                    }
                    let (key, index) = locate(ix, iz);
                    let chunk = painted.entry(key).or_insert_with(|| {
                        let old = self.chunks.get(&key);
                        old.map_or_else(SurfaceChunk::empty, |c| SurfaceChunk::clone(c))
                    });
                    if let Some(slot) = chunk.0.get_mut(index) {
                        *slot = code;
                    }
                }
            }
        }
        let new = painted.keys().filter(|key| !self.chunks.contains_key(key));
        if code != 0 && self.chunks.len() + new.count() > MAX_CHUNKS {
            return Err(CommandError::MapFull);
        }
        Ok(painted
            .into_iter()
            .map(|(key, chunk)| (key, (!chunk.is_empty()).then(|| Arc::new(chunk))))
            .collect())
    }

    /// Cuts a triangle along the borders of the paint over it and hands out the pieces, which
    /// keep its plane and winding.
    pub fn split(
        &self,
        triangle: [[f64; 3]; 3],
        mut emit: impl FnMut(Option<Surface>, [[f64; 3]; 3]),
    ) {
        let span = |axis: usize| {
            let values = triangle.map(|p| p[axis]);
            let low = values.into_iter().fold(f64::MAX, f64::min);
            let high = values.into_iter().fold(f64::MIN, f64::max);
            (self.nearest(low), self.nearest(high))
        };
        let ((x0, x1), (z0, z1)) = (span(0), span(2));
        let first = self.sample(x0, z0);
        if self.is_empty() || (z0..=z1).all(|z| (x0..=x1).all(|x| self.sample(x, z) == first)) {
            emit(first, triangle);
            return;
        }
        let cell = f64::from(self.cell_size);
        let edge = |i: i32| (f64::from(i) - 0.5) * cell;
        for z in z0..=z1 {
            let row = clip(&triangle, 2, edge(z), edge(z + 1));
            let mut from = x0;
            while from <= x1 {
                let surface = self.sample(from, z);
                let mut to = from + 1;
                while to <= x1 && self.sample(to, z) == surface {
                    to += 1;
                }
                let piece = clip(&row, 0, edge(from), edge(to));
                if let Some((&first, rest)) = piece.split_first() {
                    for pair in rest.windows(2) {
                        if let &[a, b] = pair {
                            emit(surface, [first, a, b]);
                        }
                    }
                }
                from = to;
            }
        }
    }

    /// Road meshes with what is painted on them: each material whole or cut into a mesh per
    /// surface. Road markings, bridge decks and embankments keep their own look.
    pub fn over_roads(&self, meshes: &Meshes) -> BTreeMap<(Material, Option<Surface>), Mesh> {
        let mut parts: BTreeMap<_, Mesh> = BTreeMap::new();
        for (&material, mesh) in &meshes.0 {
            let takes_paint = matches!(
                material,
                Material::Asphalt | Material::Footpath | Material::Sidewalk | Material::Island
            );
            if !takes_paint || self.is_empty() {
                parts.insert((material, None), mesh.clone());
                continue;
            }
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = triangle.map(|i| mesh.positions.get(i as usize).copied());
                let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                    continue;
                };
                self.split([a, b, c], |surface, piece| {
                    let part = parts.entry((material, surface)).or_default();
                    for corner in piece {
                        part.indices.push(part.positions.len() as u32);
                        part.positions.push(corner);
                    }
                });
            }
        }
        parts
    }
}

/// The part of a convex polygon between two values of one coordinate.
fn clip(polygon: &[[f64; 3]], axis: usize, low: f64, high: f64) -> Vec<[f64; 3]> {
    let half = |polygon: &[[f64; 3]], inside: &dyn Fn(f64) -> f64| {
        let mut kept = Vec::with_capacity(polygon.len() + 1);
        for (a, b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            let (da, db) = (inside(a[axis]), inside(b[axis]));
            if da >= 0.0 {
                kept.push(*a);
            }
            if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
                let t = da / (da - db);
                kept.push([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t));
            }
        }
        kept
    };
    let above = half(polygon, &|v| v - low);
    let kept = half(&above, &|v| high - v);
    // What only touches the border has no area.
    if kept.len() < 3 { Vec::new() } else { kept }
}
