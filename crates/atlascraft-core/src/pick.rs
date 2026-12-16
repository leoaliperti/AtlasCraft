//! Ray picking on the sparse terrain: walks the cells under the ray and tests their triangles.

use glam::{Quat, Vec3};

use crate::asset::Triangle;

use crate::{Document, Placed, Terrain};

/// Rays are not followed further than this.
const MAX_RANGE: f32 = 20_000.0;

impl Terrain {
    /// The point under a ray: the terrain if it is hit, else the sea-level plane, or `None` if
    /// neither is within `max_distance`.
    pub fn pick(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<Vec3> {
        self.raycast(origin, direction, max_distance).or_else(|| {
            let direction = direction.try_normalize()?;
            let distance = -origin.y / direction.y;
            (distance > 0.0 && distance <= max_distance).then(|| origin + direction * distance)
        })
    }

    /// First point where a ray meets the terrain from above, within `max_distance`.
    pub fn raycast(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<Vec3> {
        let direction = direction.try_normalize()?;
        if !origin.is_finite() || self.chunk_count() == 0 {
            return None;
        }
        let range = max_distance.clamp(0.0, MAX_RANGE);
        let size = self.cell_size();
        let start = [origin.x / size, origin.z / size];
        let speed = [direction.x / size, direction.z / size];
        let mut cell = start.map(|s| s.floor() as i32);
        let step = speed.map(|s| if s < 0.0 { -1 } else { 1 });
        // Ray distance to the next grid line on each axis, and between two lines.
        let mut next = [0, 1].map(|a| {
            if speed[a] == 0.0 {
                return f32::INFINITY;
            }
            let line = cell[a].saturating_add(i32::from(speed[a] > 0.0));
            (line as f32 - start[a]) / speed[a]
        });
        let between = speed.map(|s| (1.0 / s).abs());
        loop {
            if let Some(t) = self.hit_cell(cell, origin, direction)
                && t <= range
            {
                return Some(origin + direction * t);
            }
            let axis = usize::from(next[1] < next[0]);
            // Written this way so that a NaN ends the walk too.
            if !next[axis].is_finite() || next[axis] > range {
                return None;
            }
            cell[axis] = cell[axis].saturating_add(step[axis]);
            next[axis] += between[axis];
        }
    }

    /// Distance along the ray to the cell's surface, if the ray comes down on it.
    fn hit_cell(&self, [ix, iz]: [i32; 2], origin: Vec3, direction: Vec3) -> Option<f32> {
        let [h00, h10, h01, h11] = self.cell(ix, iz)?;
        let size = self.cell_size();
        let corner = |dx: u8, dz: u8, height: f32| {
            Vec3::new(
                (ix as f32 + f32::from(dx)) * size,
                height,
                (iz as f32 + f32::from(dz)) * size,
            )
        };
        let (p10, p01) = (corner(1, 0, h10), corner(0, 1, h01));
        [[corner(0, 0, h00), p01, p10], [p10, p01, corner(1, 1, h11)]]
            .into_iter()
            .filter_map(|triangle| hit_triangle(triangle, origin, direction))
            .reduce(f32::min)
    }
}

impl Document {
    /// The id of the object seen first along a ray, unless the ground hides it.
    pub fn pick_object(&self, origin: Vec3, direction: Vec3) -> Option<u64> {
        let direction = direction.try_normalize()?;
        let (distance, id) = self
            .placements()
            .filter_map(|placed| Some((hit_object(&placed, origin, direction)?, placed.object.id)))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        // Parts sunk a little into the ground can still be picked.
        let hidden = self
            .terrain()
            .raycast(origin, direction, distance)
            .is_some_and(|ground| ground.distance(origin) < distance - 0.25);
        (!hidden).then_some(id)
    }
}

/// Distance along the ray to the model of an object or to its foundation.
fn hit_object(placed: &Placed, origin: Vec3, direction: Vec3) -> Option<f32> {
    let object = &placed.object;
    // The ray in the frame of something at `position`, turned by `yaw` and stretched by `scale`.
    // Distances along it stay those of the world ray.
    let local = |position: [f64; 2], y: f32, yaw: f64, scale: Vec3| {
        let back = Quat::from_rotation_y((-yaw).to_radians() as f32);
        let at = Vec3::new(position[0] as f32, y, position[1] as f32);
        ((back * (origin - at)) / scale, (back * direction) / scale)
    };
    let nearest = |triangles: &[Triangle], (from, along): (Vec3, Vec3)| {
        triangles
            .iter()
            .filter_map(|triangle| {
                let [a, b, c] = triangle.corners.map(Vec3::from);
                // Both sides: a model may have single faces, such as leaves.
                hit_triangle([a, b, c], from, along)
                    .or_else(|| hit_triangle([a, c, b], from, along))
            })
            .reduce(f32::min)
    };
    let model = nearest(
        object.asset.triangles(),
        local(object.position, placed.y, object.yaw, Vec3::ONE),
    );
    let foundation = placed
        .foundation
        .as_ref()
        .filter(|f| f.depth > 0.0 && f.size.iter().all(|s| *s > 0.0))
        .and_then(|f| {
            let scale = Vec3::new(f.size[0], f.depth, f.size[1]);
            nearest(f.asset.triangles(), local(f.centre, f.top, f.yaw, scale))
        });
    [model, foundation].into_iter().flatten().reduce(f32::min)
}

/// Möller-Trumbore, front side only. The margin closes the seams between triangles.
fn hit_triangle([a, b, c]: [Vec3; 3], origin: Vec3, direction: Vec3) -> Option<f32> {
    const MARGIN: f32 = 1e-4;
    let (ab, ac) = (b - a, c - a);
    let p = direction.cross(ac);
    let determinant = ab.dot(p);
    if determinant <= f32::EPSILON {
        return None;
    }
    let from_a = origin - a;
    let u = from_a.dot(p) / determinant;
    let q = from_a.cross(ab);
    let v = direction.dot(q) / determinant;
    let t = ac.dot(q) / determinant;
    (u >= -MARGIN && v >= -MARGIN && u + v <= 1.0 + MARGIN && t >= 0.0).then_some(t)
}
