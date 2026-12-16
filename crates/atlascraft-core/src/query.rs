//! Read-only questions about a map.

use crate::Terrain;
use crate::terrain::{CHUNK_LEN, CHUNK_SAMPLES};

/// What has been painted. Positions are world `[x, z]` in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    /// Lowest X and Z of any painted sample.
    pub min: [f64; 2],
    /// Highest X and Z of any painted sample.
    pub max: [f64; 2],
    pub painted_samples: usize,
    /// Painted samples below sea level.
    pub underwater_samples: usize,
    pub min_height: f32,
    pub max_height: f32,
    /// Where the first sample of `max_height` is.
    pub highest: [f64; 2],
}

/// Sums up the painted samples, or `None` for an empty map.
pub fn summary(terrain: &Terrain) -> Option<Summary> {
    let cell = f64::from(terrain.cell_size());
    let mut result: Option<Summary> = None;
    for ((chunk_x, chunk_z), chunk) in terrain.chunks() {
        for index in 0..CHUNK_LEN {
            let Some(height) = chunk.get(index) else {
                continue;
            };
            let local = index as i32;
            let at = [
                f64::from(chunk_x * CHUNK_SAMPLES + local % CHUNK_SAMPLES) * cell,
                f64::from(chunk_z * CHUNK_SAMPLES + local / CHUNK_SAMPLES) * cell,
            ];
            let summary = result.get_or_insert(Summary {
                min: at,
                max: at,
                painted_samples: 0,
                underwater_samples: 0,
                min_height: height,
                max_height: height,
                highest: at,
            });
            summary.painted_samples += 1;
            summary.underwater_samples += usize::from(height < 0.0);
            summary.min = [summary.min[0].min(at[0]), summary.min[1].min(at[1])];
            summary.max = [summary.max[0].max(at[0]), summary.max[1].max(at[1])];
            summary.min_height = summary.min_height.min(height);
            if height > summary.max_height {
                summary.max_height = height;
                summary.highest = at;
            }
        }
    }
    result
}

/// Height of the sample nearest to a world position, or `None` if it is void.
pub fn nearest_height(terrain: &Terrain, x: f64, z: f64) -> Option<f32> {
    let cell = f64::from(terrain.cell_size());
    terrain.sample((x / cell).round() as i32, (z / cell).round() as i32)
}
