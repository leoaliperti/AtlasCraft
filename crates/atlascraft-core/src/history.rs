//! Undo and redo. A step keeps the earlier version of only the chunks it changed.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use atlascraft_roads::graph::{Network, Node, Segment};

use crate::object::Object;
use crate::places::Places;
use crate::scatter::{Preset, Stored};
use crate::surface::SurfaceChunk;
use crate::terrain::{CHUNK_LEN, Chunk, ChunkKey};
use crate::water::{Lake, River};

/// Default memory the undo and redo steps may use.
pub(crate) const DEFAULT_BUDGET: usize = 256 * 1024 * 1024;

/// The versions to put back of everything a map is made of; `None` means it did not exist.
#[derive(Clone, Debug, Default)]
pub(crate) struct Step {
    pub(crate) chunks: BTreeMap<ChunkKey, Option<Arc<Chunk>>>,
    pub(crate) objects: BTreeMap<u64, Option<Arc<Object>>>,
    pub(crate) rivers: BTreeMap<u64, Option<Arc<River>>>,
    pub(crate) lakes: BTreeMap<u64, Option<Arc<Lake>>>,
    pub(crate) presets: BTreeMap<String, Option<Arc<Preset>>>,
    pub(crate) scatter: BTreeMap<(i32, i32), Option<Arc<Vec<Stored>>>>,
    /// The whole road network as it was, if it changed.
    pub(crate) roads: Option<Arc<Network>>,
    pub(crate) surfaces: BTreeMap<ChunkKey, Option<Arc<SurfaceChunk>>>,
    /// The start, the bounds and all zones as they were, if any of them changed.
    pub(crate) places: Option<Arc<Places>>,
}

impl Step {
    fn is_empty(&self) -> bool {
        self.chunks.is_empty()
            && self.objects.is_empty()
            && self.rivers.is_empty()
            && self.lakes.is_empty()
            && self.presets.is_empty()
            && self.scatter.is_empty()
            && self.roads.is_none()
            && self.surfaces.is_empty()
            && self.places.is_none()
    }
}

fn bytes(step: &Step) -> usize {
    let chunks: usize = step
        .chunks
        .values()
        .map(|chunk| {
            let heights = chunk.as_ref().map_or(0, |_| CHUNK_LEN * size_of::<f32>());
            heights + size_of::<(ChunkKey, Option<Arc<Chunk>>)>()
        })
        .sum();
    let rivers: usize = step
        .rivers
        .values()
        .flatten()
        .map(|river| river.points.len() * size_of::<[f64; 2]>())
        .sum();
    let water = (step.rivers.len() + step.lakes.len()) * size_of::<(u64, River)>();
    let scatter: usize = step
        .scatter
        .values()
        .flatten()
        .map(|list| list.len() * size_of::<Stored>())
        .sum();
    let roads: usize = step
        .roads
        .iter()
        .map(|network| {
            network.nodes().count() * size_of::<Node>()
                + network.segments().count() * size_of::<Segment>()
        })
        .sum();
    let surfaces = step.surfaces.values().flatten().count() * CHUNK_LEN;
    let outline = |points: &[[f64; 2]]| size_of_val(points);
    let places: usize = step
        .places
        .iter()
        .map(|places| {
            let zones = places.zones().map(|z| size_of_val(z) + outline(&z.points));
            zones.sum::<usize>() + places.bounds().map_or(0, outline)
        })
        .sum();
    // Assets are shared with the map and the library.
    chunks
        + step.objects.len() * size_of::<(u64, Object)>()
        + rivers
        + water
        + scatter
        + roads
        + surfaces
        + places
        + step.presets.len() * size_of::<(String, Preset)>()
}

#[derive(Clone, Debug)]
pub(crate) struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    group: Option<Step>,
    budget: usize,
}

impl History {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            group: None,
            budget,
        }
    }

    pub(crate) fn in_group(&self) -> bool {
        self.group.is_some()
    }

    /// Opens a group. Returns false if one is open already.
    pub(crate) fn begin_group(&mut self) -> bool {
        let opened = self.group.is_none();
        self.group.get_or_insert_with(Step::default);
        opened
    }

    /// Records a change, given the versions it replaced.
    pub(crate) fn record(&mut self, before: Step) {
        match &mut self.group {
            // The group keeps the oldest version of each chunk and object.
            Some(group) => {
                group.roads = group.roads.take().or(before.roads);
                group.places = group.places.take().or(before.places);
                for (key, chunk) in before.surfaces {
                    group.surfaces.entry(key).or_insert(chunk);
                }
                for (key, chunk) in before.chunks {
                    group.chunks.entry(key).or_insert(chunk);
                }
                for (id, object) in before.objects {
                    group.objects.entry(id).or_insert(object);
                }
                for (id, river) in before.rivers {
                    group.rivers.entry(id).or_insert(river);
                }
                for (id, lake) in before.lakes {
                    group.lakes.entry(id).or_insert(lake);
                }
                for (name, preset) in before.presets {
                    group.presets.entry(name).or_insert(preset);
                }
                for (key, list) in before.scatter {
                    group.scatter.entry(key).or_insert(list);
                }
            }
            None => self.push(before),
        }
    }

    /// Closes the group into one undo step. Returns false if none is open.
    pub(crate) fn end_group(&mut self) -> bool {
        let group = self.group.take();
        let was_open = group.is_some();
        if let Some(step) = group {
            self.push(step);
        }
        was_open
    }

    /// Closes the group and hands back what must be restored.
    pub(crate) fn take_group(&mut self) -> Option<Step> {
        self.group.take()
    }

    /// Adds a new step, which ends the possibility to redo.
    fn push(&mut self, step: Step) {
        if step.is_empty() {
            return;
        }
        self.redo.clear();
        self.push_undo(step);
    }

    pub(crate) fn pop_undo(&mut self) -> Option<Step> {
        self.undo.pop_back()
    }

    pub(crate) fn pop_redo(&mut self) -> Option<Step> {
        self.redo.pop()
    }

    /// Keeps the inverse of an undone step.
    pub(crate) fn push_redo(&mut self, step: Step) {
        self.redo.push(step);
        self.trim();
    }

    /// Keeps a new step or the inverse of a redone one.
    pub(crate) fn push_undo(&mut self, step: Step) {
        self.undo.push_back(step);
        self.trim();
    }

    /// Forgets the steps furthest from the present until the budget is met. A step larger than
    /// the budget leaves none on its side, because steps behind it cannot be applied without it.
    fn trim(&mut self) {
        let mut used: usize = self.undo.iter().chain(&self.redo).map(bytes).sum();
        while used > self.budget
            && let Some(oldest) = self.undo.pop_front()
        {
            used -= bytes(&oldest);
        }
        while used > self.budget && !self.redo.is_empty() {
            used -= bytes(&self.redo.remove(0));
        }
    }
}
