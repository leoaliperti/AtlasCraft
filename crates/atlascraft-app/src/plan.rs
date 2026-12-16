//! What a drawing would do to the map, worked out on a copy of it.

use std::collections::{BTreeSet, HashSet};

use atlascraft_core::scatter::Scattered;
use atlascraft_core::{ChunkKey, Command, CommandError, Document, PaintReport};
use atlascraft_render::{Instance, Look, objects};

/// Most instances shown as ghosts; of more, every few stand for the rest.
const MAX_GHOSTS: usize = 4_000;

pub struct Plan {
    /// The map as it would be.
    pub document: Document,
    /// Chunks whose ground, water or roads would differ.
    pub chunks: BTreeSet<ChunkKey>,
    /// The instances and objects that would be added.
    pub ghosts: Vec<Instance>,
    pub painted: Option<PaintReport>,
    /// Metres of river bed or square metres of lake that would be made.
    pub lake_area: Option<f64>,
}

fn at(instance: &Scattered<'_>) -> [u64; 2] {
    instance.position.map(f64::to_bits)
}

impl Plan {
    /// Tries `commands` on a copy of `document`.
    pub fn new(document: &Document, commands: &[Command]) -> Result<Self, CommandError> {
        let mut after = document.clone();
        let mut chunks = BTreeSet::new();
        let mut squares = BTreeSet::new();
        let mut painted = None;
        after.execute(&Command::BeginGroup)?;
        for command in commands {
            let changes = after.execute(command)?;
            chunks.extend(changes.remesh);
            chunks.extend(changes.road_chunks);
            squares.extend(changes.squares);
            painted = changes.painted.or(painted);
        }
        after.execute(&Command::EndGroup)?;
        let lake = commands
            .iter()
            .any(|c| matches!(c, Command::LakeAdd { .. }));
        let lake_area = lake
            .then(|| after.lakes().map(|l| l.id).max())
            .flatten()
            .map(|id| after.lake_area(id));
        let ghosts = added(document, &after, &squares);
        Ok(Self {
            document: after,
            chunks,
            ghosts,
            painted,
            lake_area,
        })
    }
}

/// What `after` has and `before` had not, as ghosts.
fn added(before: &Document, after: &Document, squares: &BTreeSet<(i32, i32)>) -> Vec<Instance> {
    let old: HashSet<_> = before.instances_in(squares).map(|(_, i)| at(&i)).collect();
    let new: Vec<_> = after
        .instances_in(squares)
        .map(|(_, i)| i)
        .filter(|i| !old.contains(&at(i)))
        .collect();
    let mut ghosts = Vec::new();
    for instance in new.iter().step_by(new.len().div_ceil(MAX_GHOSTS).max(1)) {
        objects::scattered(instance, &mut ghosts);
    }
    let known: HashSet<u64> = before.objects().map(|o| o.id).collect();
    for placed in after.placements() {
        if !known.contains(&placed.object.id) {
            objects::instances(&placed, Look::Ghost, &mut ghosts);
        }
    }
    ghosts
}
