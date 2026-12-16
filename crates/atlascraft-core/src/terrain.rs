//! The sparse heightfield. Units are metres, Y is up, sea level is 0.
//!
//! Sample `(ix, iz)` sits at world position `(ix, iz) * cell_size`. A sample that was never
//! painted is void (empty grid, later sea). A cell is the square between four samples and
//! exists only if all four do, also across chunk borders.
//!
//! Each cell is split into two triangles along the diagonal from `(x + 1, z)` to `(x, z + 1)`;
//! rendering and picking both follow that split.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::Vec3;

/// Samples along one side of a chunk.
pub const CHUNK_SAMPLES: i32 = 128;
/// Samples in one chunk.
pub const CHUNK_LEN: usize = (CHUNK_SAMPLES * CHUNK_SAMPLES) as usize;
/// Most chunks a map may hold (about 512 MiB of heights).
pub const MAX_CHUNKS: usize = 8192;
/// Heights are kept within this distance of sea level.
pub const MAX_HEIGHT: f32 = 10_000.0;
/// The map extends at most this far from the origin along X and Z.
pub const MAX_COORDINATE: f64 = 100_000.0;

/// Position of a chunk in units of chunks, along X and Z.
pub type ChunkKey = (i32, i32);

/// The chunk holding a sample, and the index of the sample inside it.
pub(crate) fn locate(ix: i32, iz: i32) -> (ChunkKey, usize) {
    let key = (ix.div_euclid(CHUNK_SAMPLES), iz.div_euclid(CHUNK_SAMPLES));
    let local = iz.rem_euclid(CHUNK_SAMPLES) * CHUNK_SAMPLES + ix.rem_euclid(CHUNK_SAMPLES);
    (key, local as usize)
}

/// One square of samples. Per-sample material weights and the hole mask will live here too.
#[derive(Clone, Debug)]
pub struct Chunk {
    /// Row by row along X; NaN marks a void sample.
    heights: Box<[f32]>,
}

impl Chunk {
    pub(crate) fn void() -> Self {
        Self {
            heights: vec![f32::NAN; CHUNK_LEN].into_boxed_slice(),
        }
    }

    /// Height of the sample at `index` (row by row along X), or `None` if it is void.
    pub fn get(&self, index: usize) -> Option<f32> {
        self.heights.get(index).copied().filter(|h| !h.is_nan())
    }

    pub(crate) fn set(&mut self, index: usize, height: Option<f32>) {
        if let Some(slot) = self.heights.get_mut(index) {
            *slot = height.map_or(f32::NAN, |h| h.clamp(-MAX_HEIGHT, MAX_HEIGHT));
        }
    }

    pub(crate) fn is_void(&self) -> bool {
        self.heights.iter().all(|h| h.is_nan())
    }
}

/// The chunks that have at least one painted sample, in a deterministic order.
///
/// This is the hand-painted base. Roads and foundations will be layers composed on top of it,
/// never written into it.
#[derive(Clone, Debug)]
pub struct Terrain {
    cell_size: f32,
    chunks: BTreeMap<ChunkKey, Arc<Chunk>>,
}

impl Terrain {
    /// An empty map. `cell_size` comes from [`crate::CellSize`].
    pub(crate) fn new(cell_size: f32) -> Self {
        Self {
            cell_size,
            chunks: BTreeMap::new(),
        }
    }

    /// Side length of one cell.
    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    /// The stored chunks.
    pub fn chunks(&self) -> impl Iterator<Item = (ChunkKey, &Chunk)> {
        self.chunks.iter().map(|(key, chunk)| (*key, &**chunk))
    }

    pub(crate) fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub(crate) fn chunk(&self, key: ChunkKey) -> Option<&Arc<Chunk>> {
        self.chunks.get(&key)
    }

    /// Replaces or removes a chunk and returns the previous one.
    pub(crate) fn replace(
        &mut self,
        key: ChunkKey,
        chunk: Option<Arc<Chunk>>,
    ) -> Option<Arc<Chunk>> {
        match chunk {
            Some(chunk) => self.chunks.insert(key, chunk),
            None => self.chunks.remove(&key),
        }
    }

    /// Writable chunk, created void if missing. Copies it first if a snapshot shares it.
    pub(crate) fn chunk_mut(&mut self, key: ChunkKey) -> &mut Chunk {
        Arc::make_mut(
            self.chunks
                .entry(key)
                .or_insert_with(|| Arc::new(Chunk::void())),
        )
    }

    /// Height of a sample, or `None` if it is void.
    pub fn sample(&self, ix: i32, iz: i32) -> Option<f32> {
        let (key, index) = locate(ix, iz);
        self.chunks.get(&key)?.get(index)
    }

    /// Corner heights `[h00, h10, h01, h11]` of the cell whose lowest corner is `(ix, iz)`, if
    /// the cell exists.
    pub fn cell(&self, ix: i32, iz: i32) -> Option<[f32; 4]> {
        let (x1, z1) = (ix.checked_add(1)?, iz.checked_add(1)?);
        Some([
            self.sample(ix, iz)?,
            self.sample(x1, iz)?,
            self.sample(ix, z1)?,
            self.sample(x1, z1)?,
        ])
    }

    /// Surface height at a world position, or `None` where there is no cell.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (u, v) = (x / self.cell_size, z / self.cell_size);
        if !u.is_finite() || !v.is_finite() {
            return None;
        }
        // A position on a grid line belongs to the cells on both sides of it.
        let cells = |t: f32| {
            let low = t.floor() as i32;
            [Some(low), (t == t.floor()).then(|| low.saturating_sub(1))]
        };
        for iz in cells(v).into_iter().flatten() {
            for ix in cells(u).into_iter().flatten() {
                if let Some([h00, h10, h01, h11]) = self.cell(ix, iz) {
                    let (fx, fz) = (u - ix as f32, v - iz as f32);
                    return Some(if fx + fz <= 1.0 {
                        h00 + (h10 - h00) * fx + (h01 - h00) * fz
                    } else {
                        h11 + (h01 - h11) * (1.0 - fx) + (h10 - h11) * (1.0 - fz)
                    });
                }
            }
        }
        None
    }

    /// Smooth surface normal at a sample; void neighbours are ignored.
    pub fn normal(&self, ix: i32, iz: i32) -> Vec3 {
        normal_from(|x, z| self.sample(x, z), ix, iz, self.cell_size)
    }
}

/// [`Terrain::normal`] for heights read through `sample`, so that a mesher can use its own copy.
pub fn normal_from(
    sample: impl Fn(i32, i32) -> Option<f32>,
    ix: i32,
    iz: i32,
    cell_size: f32,
) -> Vec3 {
    let Some(here) = sample(ix, iz) else {
        return Vec3::Y;
    };
    let slope = |low: Option<f32>, high: Option<f32>| {
        let cells = u8::from(low.is_some()) + u8::from(high.is_some());
        if cells == 0 {
            return 0.0;
        }
        (high.unwrap_or(here) - low.unwrap_or(here)) / (f32::from(cells) * cell_size)
    };
    let dx = slope(
        sample(ix.saturating_sub(1), iz),
        sample(ix.saturating_add(1), iz),
    );
    let dz = slope(
        sample(ix, iz.saturating_sub(1)),
        sample(ix, iz.saturating_add(1)),
    );
    Vec3::new(-dx, 1.0, -dz).normalize()
}
