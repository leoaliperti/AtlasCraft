//! A square heightfield chunk. Units are metres, Y is up, and the chunk starts at the origin
//! and extends along +X and +Z.

use glam::Vec3;

/// Cells along one side of a chunk.
pub const CELLS: usize = 128;
/// Height samples along one side of a chunk.
pub const SAMPLES: usize = CELLS + 1;

/// One chunk of terrain: a height sample at every cell corner.
///
/// Each cell is split into two triangles along the diagonal from `(x + 1, z)` to `(x, z + 1)`;
/// rendering and picking both follow that split.
#[derive(Clone, Debug)]
pub struct Chunk {
    cell_size: f32,
    heights: Vec<f32>,
}

impl Chunk {
    /// Builds a chunk from a height function of the world position `(x, z)`.
    pub fn from_fn(cell_size: f32, mut height: impl FnMut(f32, f32) -> f32) -> Self {
        let mut heights = Vec::with_capacity(SAMPLES * SAMPLES);
        for z in 0..SAMPLES {
            for x in 0..SAMPLES {
                heights.push(height(x as f32 * cell_size, z as f32 * cell_size));
            }
        }
        Self { cell_size, heights }
    }

    /// Procedural rolling hills with valleys below zero, used until the map can be edited.
    pub fn hills(cell_size: f32, seed: u32) -> Self {
        Self::from_fn(cell_size, |x, z| {
            let broad = value_noise(x / 41.0, z / 41.0, seed);
            let detail = value_noise(x / 13.0, z / 13.0, seed.wrapping_add(1));
            broad * 26.0 + detail * 5.0 - 11.0
        })
    }

    /// Side length of one cell.
    pub fn cell_size(&self) -> f32 {
        self.cell_size
    }

    /// Side length of the whole chunk.
    pub fn size(&self) -> f32 {
        CELLS as f32 * self.cell_size
    }

    /// Height of the sample at grid corner `(x, z)`, clamped to the chunk.
    pub fn sample(&self, x: usize, z: usize) -> f32 {
        let index = z.min(CELLS) * SAMPLES + x.min(CELLS);
        self.heights.get(index).copied().unwrap_or(0.0)
    }

    /// Surface height at a world position, or `None` outside the chunk.
    pub fn height_at(&self, x: f32, z: f32) -> Option<f32> {
        let (u, v) = (x / self.cell_size, z / self.cell_size);
        let inside = |t: f32| (0.0..=CELLS as f32).contains(&t);
        if !inside(u) || !inside(v) {
            return None;
        }
        let ix = (u as usize).min(CELLS - 1);
        let iz = (v as usize).min(CELLS - 1);
        let (fx, fz) = (u - ix as f32, v - iz as f32);
        let h10 = self.sample(ix + 1, iz);
        let h01 = self.sample(ix, iz + 1);
        Some(if fx + fz <= 1.0 {
            let h00 = self.sample(ix, iz);
            h00 + (h10 - h00) * fx + (h01 - h00) * fz
        } else {
            let h11 = self.sample(ix + 1, iz + 1);
            h11 + (h01 - h11) * (1.0 - fx) + (h10 - h11) * (1.0 - fz)
        })
    }

    /// Smooth surface normal at a grid corner.
    pub fn normal(&self, x: usize, z: usize) -> Vec3 {
        let dx = self.sample(x + 1, z) - self.sample(x.saturating_sub(1), z);
        let dz = self.sample(x, z + 1) - self.sample(x, z.saturating_sub(1));
        // Edge samples have a one-sided difference over one cell instead of two.
        let span = |i: usize| self.cell_size * if i == 0 || i >= CELLS { 1.0 } else { 2.0 };
        Vec3::new(-dx / span(x), 1.0, -dz / span(z)).normalize()
    }

    /// First point where a ray meets the surface from above, within `max_distance`.
    pub fn raycast(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<Vec3> {
        let direction = direction.try_normalize()?;
        let step = self.cell_size * 0.5;
        let above = |t: f32| {
            let p = origin + direction * t;
            self.height_at(p.x, p.z).map(|h| p.y - h)
        };
        let mut previous: Option<(f32, f32)> = None;
        let steps = (max_distance / step).ceil() as usize;
        for i in 0..=steps {
            let t = i as f32 * step;
            let Some(gap) = above(t) else {
                previous = None;
                continue;
            };
            if let Some((mut low, previous_gap)) = previous
                && previous_gap > 0.0
                && gap <= 0.0
            {
                let mut high = t;
                for _ in 0..20 {
                    let middle = 0.5 * (low + high);
                    if above(middle).is_some_and(|g| g > 0.0) {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                return Some(origin + direction * high);
            }
            previous = Some((t, gap));
        }
        None
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raycast_lands_on_the_surface_it_points_at() {
        let chunk = Chunk::hills(1.0, 7);
        let target = Vec3::new(70.3, chunk.height_at(70.3, 55.8).unwrap(), 55.8);
        let origin = target + Vec3::new(-20.0, 90.0, 35.0);
        let hit = chunk.raycast(origin, target - origin, 500.0).unwrap();
        assert!((hit.y - chunk.height_at(hit.x, hit.z).unwrap()).abs() < 0.01);
        assert!(hit.distance(origin) <= target.distance(origin) + 0.01);
        assert!(chunk.raycast(origin, Vec3::Y, 500.0).is_none());
    }
}
