//! Procedural terrain for demonstrations and measurements.

use crate::terrain::locate;
use crate::{Document, Settings, Terrain};

/// A map that starts with the [`hills`] and an empty history.
pub fn document(cells: i32, seed: u32) -> Document {
    Document::from_terrain(Settings::default(), hills(cells, seed))
}

/// A square of rolling hills with valleys below sea level, `cells` 1 m cells long from the
/// origin.
pub fn hills(cells: i32, seed: u32) -> Terrain {
    let mut terrain = Terrain::new(1.0);
    for iz in 0..=cells {
        for ix in 0..=cells {
            let (x, z) = (ix as f32, iz as f32);
            let broad = value_noise(x / 41.0, z / 41.0, seed);
            let detail = value_noise(x / 13.0, z / 13.0, seed.wrapping_add(1));
            let (key, index) = locate(ix, iz);
            terrain
                .chunk_mut(key)
                .set(index, Some(broad * 26.0 + detail * 5.0 - 11.0));
        }
    }
    terrain
}

/// Smoothly interpolated lattice noise in `0..1`.
fn value_noise(x: f32, z: f32, seed: u32) -> f32 {
    let (x0, z0) = (x.floor(), z.floor());
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fz) = (smooth(x - x0), smooth(z - z0));
    let corner = |dx: i32, dz: i32| lattice(x0 as i32 + dx, z0 as i32 + dz, seed);
    let near = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * fx;
    let far = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * fx;
    near + (far - near) * fz
}

fn lattice(x: i32, z: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77) ^ seed;
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) >> 8) as f32 / (1u32 << 24) as f32
}
