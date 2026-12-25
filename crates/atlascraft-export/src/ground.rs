//! The ground as engines need it: a height everywhere and material weights.

use atlascraft_core::{Document, Surface, Surfaces, Terrain, query};
use glam::Vec3;

/// How far below sea level, or below the lowest painted ground, the sea bed lies.
pub const SEA_BED_DEPTH: f32 = 8.0;
/// Height of the water surface, as the editor draws it: just over zero, so that the barely
/// raised rim of painted land lies under water.
pub const SEA_SURFACE: f32 = 0.12;

/// A material of the ground. The albedo is linear RGB, as in the editor's viewport shader.
pub(crate) struct Material {
    pub(crate) name: &'static str,
    pub(crate) albedo: [f32; 3],
}

/// The materials, in the order of the weights of [`Ground::weights`].
pub(crate) const MATERIALS: [Material; 3] = [
    Material {
        name: "sand",
        albedo: [0.62, 0.52, 0.29],
    },
    Material {
        name: "grass",
        albedo: [0.17, 0.34, 0.10],
    },
    Material {
        name: "rock",
        albedo: [0.30, 0.27, 0.24],
    },
];

/// The colour a material has on screen, with the gamma the viewport uses.
pub(crate) fn srgb(albedo: [f32; 3]) -> [u8; 3] {
    albedo.map(|c| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8)
}

/// Linear RGB of an sRGB colour, with the same gamma.
pub(crate) fn linear(color: [u8; 3]) -> [f32; 3] {
    color.map(|c| (f32::from(c) / 255.0).powf(2.2))
}

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Sand, grass and rock at one point, adding up to 1. These are the rules of
/// `terrain_fragment` in the viewport shader of `atlascraft-render`; change both together.
fn material_weights(height: f32, normal: Vec3) -> [f32; 3] {
    let grass = smoothstep(0.7, 2.0, height);
    let steep = smoothstep(0.18, 0.35, 1.0 - normal.y) * smoothstep(-0.5, 1.5, height);
    let rock = smoothstep(14.0, 22.0, height).max(steep);
    [(1.0 - grass) * (1.0 - rock), grass * (1.0 - rock), rock]
}

/// Weights as bytes that add up to 255.
pub(crate) fn weight_bytes([sand, grass, _]: [f32; 3]) -> [u8; 3] {
    let sand = (sand * 255.0).round() as u8;
    let grass = ((grass * 255.0).round() as u8).min(255 - sand);
    [sand, grass, 255 - sand - grass]
}

/// The painted area of a terrain, with never-painted samples at the sea bed.
pub(crate) struct Ground<'a> {
    terrain: &'a Terrain,
    surfaces: &'a Surfaces,
    /// Height of the sea bed, which is the lowest height.
    pub(crate) floor: f32,
    /// Highest painted height, or the water surface if that is higher.
    pub(crate) top: f32,
    /// First sample `[ix, iz]`: one before the painted ones, so the border is sea bed.
    pub(crate) first: [i32; 2],
    /// Cells from `first` to one sample after the painted ones.
    pub(crate) cells: [u32; 2],
}

impl<'a> Ground<'a> {
    pub(crate) fn new(document: &'a Document) -> Option<Self> {
        let terrain = document.terrain();
        let summary = query::summary(terrain)?;
        let cell = f64::from(terrain.cell_size());
        let index = |metres: f64| (metres / cell).round() as i32;
        let first = summary.min.map(|m| index(m) - 1);
        let last = summary.max.map(|m| index(m) + 1);
        Some(Self {
            terrain,
            surfaces: document.surfaces(),
            floor: summary.min_height.min(0.0) - SEA_BED_DEPTH,
            top: summary.max_height.max(SEA_SURFACE),
            first,
            cells: [0, 1].map(|a| (last[a] - first[a]).unsigned_abs()),
        })
    }

    pub(crate) fn cell_size(&self) -> f64 {
        f64::from(self.terrain.cell_size())
    }

    pub(crate) fn painted(&self, ix: i32, iz: i32) -> bool {
        self.terrain.sample(ix, iz).is_some()
    }

    /// The surface painted on the sample nearest to `(u, v)` in sample units.
    pub(crate) fn surface(&self, u: f64, v: f64) -> Option<Surface> {
        self.surfaces.sample(u.round() as i32, v.round() as i32)
    }

    pub(crate) fn height(&self, ix: i32, iz: i32) -> f32 {
        self.terrain.sample(ix, iz).unwrap_or(self.floor)
    }

    pub(crate) fn normal(&self, ix: i32, iz: i32) -> Vec3 {
        self.terrain.normal(ix, iz)
    }

    pub(crate) fn weights(&self, ix: i32, iz: i32) -> [f32; 3] {
        material_weights(self.height(ix, iz), self.normal(ix, iz))
    }

    /// Height between samples, at `(u, v)` in sample units, on the editor's triangles.
    pub(crate) fn height_between(&self, u: f64, v: f64) -> f32 {
        let (ix, iz) = (u.floor() as i32, v.floor() as i32);
        let (fx, fz) = ((u - u.floor()) as f32, (v - v.floor()) as f32);
        if fx == 0.0 && fz == 0.0 {
            return self.height(ix, iz);
        }
        let (h10, h01) = (self.height(ix + 1, iz), self.height(ix, iz + 1));
        if fx + fz <= 1.0 {
            let h00 = self.height(ix, iz);
            h00 + (h10 - h00) * fx + (h01 - h00) * fz
        } else {
            let h11 = self.height(ix + 1, iz + 1);
            h11 + (h01 - h11) * (1.0 - fx) + (h10 - h11) * (1.0 - fz)
        }
    }

    /// Weights between samples, blended from the four around.
    pub(crate) fn weights_between(&self, u: f64, v: f64) -> [f32; 3] {
        let (ix, iz) = (u.floor() as i32, v.floor() as i32);
        let (fx, fz) = ((u - u.floor()) as f32, (v - v.floor()) as f32);
        let mut sum = [0.0; 3];
        for (dx, dz, share) in [
            (0, 0, (1.0 - fx) * (1.0 - fz)),
            (1, 0, fx * (1.0 - fz)),
            (0, 1, (1.0 - fx) * fz),
            (1, 1, fx * fz),
        ] {
            if share > 0.0 {
                let weights = self.weights(ix + dx, iz + dz);
                for (total, weight) in sum.iter_mut().zip(weights) {
                    *total += weight * share;
                }
            }
        }
        sum
    }
}
