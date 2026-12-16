//! Where on the map an agent's change happened, to outline it for the user.
//!
//! Found by comparing the map before and after the change, so the core needs to know nothing
//! about agents.

use std::collections::{BTreeMap, BTreeSet};

use atlascraft_core::road_model::graph::Network;
use atlascraft_core::scatter::SQUARE_SIZE;
use atlascraft_core::terrain::CHUNK_SAMPLES;
use atlascraft_core::{Changes, Chunk, ChunkKey, Document, Terrain};

/// Metres added around an object, whose size is not looked at.
const OBJECT_MARGIN: f64 = 3.0;
/// Metres added around the points of a road, for its width.
const ROAD_MARGIN: f64 = 6.0;

/// A rectangle of the map, in world `[x, z]` metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl Area {
    pub fn union(self, other: Self) -> Self {
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }

    #[cfg(test)]
    pub fn contains(&self, [x, z]: [f64; 2]) -> bool {
        (self.min[0]..=self.max[0]).contains(&x) && (self.min[1]..=self.max[1]).contains(&z)
    }
}

/// Grows `area` to hold the rectangle from `min` to `max`.
fn include(area: &mut Option<Area>, min: [f64; 2], max: [f64; 2]) {
    let new = Area { min, max };
    *area = Some(area.map_or(new, |old| old.union(new)));
}

fn around(area: &mut Option<Area>, [x, z]: [f64; 2], margin: f64) {
    include(area, [x - margin, z - margin], [x + margin, z + margin]);
}

/// The map before a change, and what the change has touched so far.
pub struct Watch {
    ground: Terrain,
    water: Terrain,
    roads: Network,
    positions: BTreeMap<u64, [f64; 2]>,
    objects: BTreeSet<u64>,
    squares: BTreeSet<(i32, i32)>,
}

impl Watch {
    pub fn new(document: &Document) -> Self {
        Self {
            ground: document.terrain().clone(),
            water: document.water().clone(),
            roads: document.road_network().clone(),
            positions: document.objects().map(|o| (o.id, o.position)).collect(),
            objects: BTreeSet::new(),
            squares: BTreeSet::new(),
        }
    }

    pub fn note(&mut self, changes: &Changes) {
        self.objects.extend(&changes.objects);
        self.squares.extend(&changes.squares);
    }

    /// What differs now; `None` if the change has no place, as a brush preset has none.
    pub fn area(&self, document: &Document) -> Option<Area> {
        let mut area = None;
        ground_area(&mut area, &self.ground, document.terrain());
        ground_area(&mut area, &self.water, document.water());
        road_area(&mut area, &self.roads, document.road_network());
        for (id, &position) in &self.positions {
            if self.objects.contains(id) {
                around(&mut area, position, OBJECT_MARGIN);
            }
        }
        for object in document.objects() {
            if self.objects.contains(&object.id) {
                around(&mut area, object.position, OBJECT_MARGIN);
            }
        }
        for &(x, z) in &self.squares {
            let min = [f64::from(x) * SQUARE_SIZE, f64::from(z) * SQUARE_SIZE];
            include(&mut area, min, min.map(|v| v + SQUARE_SIZE));
        }
        area
    }
}

/// The samples that differ between two heightfields.
fn ground_area(area: &mut Option<Area>, before: &Terrain, after: &Terrain) {
    let old: BTreeMap<ChunkKey, &Chunk> = before.chunks().collect();
    let new: BTreeMap<ChunkKey, &Chunk> = after.chunks().collect();
    let keys: BTreeSet<ChunkKey> = old.keys().chain(new.keys()).copied().collect();
    let cell = f64::from(after.cell_size());
    for key in keys {
        let (old, new) = (old.get(&key), new.get(&key));
        // Chunks that were not written to are still shared.
        if let (Some(&old), Some(&new)) = (old, new)
            && std::ptr::eq(old, new)
        {
            continue;
        }
        let height = |chunk: Option<&&Chunk>, index| chunk.and_then(|c| c.get(index));
        for index in 0..(CHUNK_SAMPLES * CHUNK_SAMPLES) {
            let at = index as usize;
            if height(old, at) != height(new, at) {
                let x = key.0 * CHUNK_SAMPLES + index % CHUNK_SAMPLES;
                let z = key.1 * CHUNK_SAMPLES + index / CHUNK_SAMPLES;
                around(area, [f64::from(x) * cell, f64::from(z) * cell], cell);
            }
        }
    }
}

/// The points and stretches that were added, removed or altered.
fn road_area(area: &mut Option<Area>, before: &Network, after: &Network) {
    for (one, other) in [(before, after), (after, before)] {
        let nodes: BTreeMap<_, _> = other.nodes().collect();
        for (id, node) in one.nodes() {
            if nodes.get(&id) != Some(&node) {
                around(area, [node.position.x, node.position.z], ROAD_MARGIN);
            }
        }
        let segments: BTreeMap<_, _> = other.segments().collect();
        let ends: BTreeMap<_, _> = one.nodes().collect();
        for (id, segment) in one.segments() {
            if segments.get(&id) != Some(&segment) {
                for end in [segment.a, segment.b] {
                    if let Some(node) = ends.get(&end) {
                        around(area, [node.position.x, node.position.z], ROAD_MARGIN);
                    }
                }
            }
        }
    }
}
