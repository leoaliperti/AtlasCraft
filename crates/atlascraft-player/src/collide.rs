//! What the character bumps into.
//!
//! Every query says where in height it is asked, and nothing assumes a single height for one
//! `x, z`: caves and placed objects answer the same questions as the terrain does. Several
//! colliders are combined by putting them in a slice or an array.

use atlascraft_core::Terrain;
use glam::{Vec2, Vec3};

/// A surface that can be stood on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub height: f32,
    /// Unit normal, pointing up.
    pub normal: Vec3,
}

/// The space the character takes, as an upright cylinder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Centre of the underside.
    pub feet: Vec3,
    pub radius: f32,
    pub height: f32,
    /// Obstacles that end no higher than this above the feet are stepped onto, not bumped into.
    pub step: f32,
}

/// Something solid.
pub trait Collider {
    /// The highest surface to stand on at `x, z` that is not above `max_y`.
    fn floor(&self, x: f32, z: f32, max_y: f32) -> Option<Surface>;

    /// The lowest underside at `x, z` that is above `min_y`.
    fn ceiling(&self, _x: f32, _z: f32, _min_y: f32) -> Option<f32> {
        None
    }

    /// Whether something stands in the way of `body` higher than it can step.
    fn blocks(&self, _body: &Body) -> bool {
        false
    }
}

impl<T: Collider + ?Sized> Collider for &T {
    fn floor(&self, x: f32, z: f32, max_y: f32) -> Option<Surface> {
        (**self).floor(x, z, max_y)
    }

    fn ceiling(&self, x: f32, z: f32, min_y: f32) -> Option<f32> {
        (**self).ceiling(x, z, min_y)
    }

    fn blocks(&self, body: &Body) -> bool {
        (**self).blocks(body)
    }
}

impl<T: Collider> Collider for [T] {
    fn floor(&self, x: f32, z: f32, max_y: f32) -> Option<Surface> {
        self.iter()
            .filter_map(|part| part.floor(x, z, max_y))
            .max_by(|a, b| a.height.total_cmp(&b.height))
    }

    fn ceiling(&self, x: f32, z: f32, min_y: f32) -> Option<f32> {
        self.iter()
            .filter_map(|part| part.ceiling(x, z, min_y))
            .min_by(f32::total_cmp)
    }

    fn blocks(&self, body: &Body) -> bool {
        self.iter().any(|part| part.blocks(body))
    }
}

impl<T: Collider, const N: usize> Collider for [T; N] {
    fn floor(&self, x: f32, z: f32, max_y: f32) -> Option<Surface> {
        self.as_slice().floor(x, z, max_y)
    }

    fn ceiling(&self, x: f32, z: f32, min_y: f32) -> Option<f32> {
        self.as_slice().ceiling(x, z, min_y)
    }

    fn blocks(&self, body: &Body) -> bool {
        self.as_slice().blocks(body)
    }
}

/// The surface of the sea, which holds the character up wherever there is no land above it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sea;

impl Collider for Sea {
    fn floor(&self, _x: f32, _z: f32, max_y: f32) -> Option<Surface> {
        (max_y >= 0.0).then_some(Surface {
            height: 0.0,
            normal: Vec3::Y,
        })
    }
}

impl Collider for Terrain {
    fn floor(&self, x: f32, z: f32, max_y: f32) -> Option<Surface> {
        let height = self.height_at(x, z).filter(|h| *h <= max_y)?;
        Some(Surface {
            height,
            normal: triangle_normal(self, x, z),
        })
    }

    fn blocks(&self, body: &Body) -> bool {
        const AROUND: usize = 8;
        let top = body.feet.y + body.step;
        let centre = Vec2::new(body.feet.x, body.feet.z);
        let rim = (0..AROUND).map(|i| {
            let angle = i as f32 / AROUND as f32 * std::f32::consts::TAU;
            centre + Vec2::from_angle(angle) * body.radius
        });
        std::iter::once(centre)
            .chain(rim)
            .any(|p| self.height_at(p.x, p.y).is_some_and(|h| h > top))
    }
}

/// Normal of the terrain triangle under `x, z`, with the split that core documents.
fn triangle_normal(terrain: &Terrain, x: f32, z: f32) -> Vec3 {
    let size = terrain.cell_size();
    let (u, v) = (x / size, z / size);
    let (ix, iz) = (u.floor() as i32, v.floor() as i32);
    // On a grid line the cell may only exist on the lower side.
    for (dx, dz) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        let (cx, cz) = (ix.saturating_add(dx), iz.saturating_add(dz));
        let (fx, fz) = (u - cx as f32, v - cz as f32);
        if fx > 1.0 || fz > 1.0 {
            continue;
        }
        if let Some([h00, h10, h01, h11]) = terrain.cell(cx, cz) {
            let (slope_x, slope_z) = if fx + fz <= 1.0 {
                (h10 - h00, h01 - h00)
            } else {
                (h11 - h01, h11 - h10)
            };
            return Vec3::new(-slope_x, size, -slope_z).normalize();
        }
    }
    Vec3::Y
}
