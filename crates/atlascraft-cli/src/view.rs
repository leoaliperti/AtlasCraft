//! The map through a perspective camera, rasterized on the CPU.

use std::collections::HashMap;

use atlascraft_core::asset::Category;
use atlascraft_core::preview::{Picture, SEA_COLOR, ground_color, road_color, water_color};
use atlascraft_core::{Document, Placed, Scattered, Surface, query, to_world};
use craft_raster3d::{
    Camera, Limits, Material, Projection, RenderError, Scene, Vertex, linear_to_srgb,
    srgb_to_linear, try_render_cpu,
};
use glam::Vec3;
use serde::Deserialize;
use serde_json::{Value, json};

/// Most terrain quads along one axis; larger maps are sampled more coarsely.
const MAX_QUADS: f64 = 512.0;
const SKY_COLOR: [u8; 3] = [168, 198, 230];
/// Just under 0, so that ground at exactly sea level stays visible.
const SEA_LEVEL: f32 = -0.02;
/// Crown radius of a stand-in tree, as a share of its height.
const CROWN_RADIUS: f64 = 0.22;

#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    #[error("give eye and target together, as finite positions that differ, within 1000000 m")]
    Camera,
    #[error("width must be 64 to 1600, height 64 to 1200 and fov_y 10 to 120")]
    Range,
    #[error("cannot render: {0}")]
    Render(#[from] RenderError),
}

#[derive(Deserialize)]
pub struct ViewArgs {
    eye: Option<[f64; 3]>,
    target: Option<[f64; 3]>,
    fov_y: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
}

impl ViewArgs {
    /// A given camera, with the picture brought into the allowed sizes.
    pub(crate) fn new(eye: [f64; 3], target: [f64; 3], fov_y: f64, size: [u32; 2]) -> Self {
        // Shrunk as a whole if it is too large, so that the framing stays the same.
        let [w, h] = size.map(f64::from);
        let scale = (1280.0 / w.max(1.0)).min(960.0 / h.max(1.0)).min(1.0);
        let side = |length: f64| ((length * scale).round() as u32).max(64);
        Self {
            eye: Some(eye),
            target: Some(target),
            fov_y: Some(fov_y),
            width: Some(side(w)),
            height: Some(side(h)),
        }
    }
}

/// Most model triangles drawn; maps with more show boxes.
const MAX_MODEL_TRIANGLES: usize = 400_000;

/// Colour of an asset category in pictures.
pub(crate) fn category_color(category: Category) -> [u8; 3] {
    match category {
        Category::Buildings => [196, 92, 72],
        Category::Vegetation => [36, 92, 40],
        Category::Street => [236, 196, 64],
        Category::Vehicles => [64, 112, 208],
        Category::Nature => [120, 116, 108],
        Category::Foundations => [150, 110, 90],
    }
}

/// Lowest and highest `[x, z]` of the painted ground, the objects and the roads, if there are
/// any.
pub(crate) fn extent(document: &Document) -> Option<([f64; 2], [f64; 2])> {
    let painted = query::summary(document.terrain()).map(|s| (s.min, s.max));
    document
        .objects()
        .flat_map(|o| o.footprint())
        .chain(
            document
                .road_geometry()
                .meshes
                .0
                .values()
                .flat_map(|m| m.positions.iter().map(|p| [p[0], p[2]])),
        )
        .fold(painted, |found, p| {
            let (min, max) = found.unwrap_or((p, p));
            Some((
                [min[0].min(p[0]), min[1].min(p[1])],
                [max[0].max(p[0]), max[1].max(p[1])],
            ))
        })
}

/// Triangles of one flat colour each.
#[derive(Default)]
struct Mesh {
    scene: Scene,
    materials: HashMap<[u8; 3], u32>,
}

impl Mesh {
    fn triangle(&mut self, corners: [Vec3; 3], color: [u8; 3]) {
        // Rounding the colour keeps the number of materials small.
        let color = color.map(|c| c & 0xfc);
        let materials = &mut self.scene.materials;
        let material = *self.materials.entry(color).or_insert_with(|| {
            let [r, g, b] = color.map(|c| srgb_to_linear(f32::from(c) / 255.0));
            materials.push(Material {
                base: [r, g, b, 1.0],
                unlit: true,
                double_sided: true,
                ..Material::default()
            });
            materials.len() as u32 - 1
        });
        for corner in corners {
            self.scene.indices.push(self.scene.vertices.len() as u32);
            self.scene.vertices.push(Vertex {
                pos: corner.to_array(),
                material,
                ..Vertex::default()
            });
        }
    }

    /// An upright box between two heights over the corners of a polygon, shaded by face.
    fn prism(&mut self, polygon: &[[f64; 2]], bottom: f32, top: f32, color: [u8; 3]) {
        let at = |p: [f64; 2], y: f32| Vec3::new(p[0] as f32, y, p[1] as f32);
        let shade = |factor: u16| color.map(|c| (u16::from(c) * factor / 100).min(255) as u8);
        let first = polygon.first().copied().unwrap_or_default();
        for pair in polygon.windows(2) {
            if let &[a, b] = pair {
                // A fan covers the convex footprints that assets normally have.
                self.triangle([at(first, top), at(a, top), at(b, top)], shade(115));
            }
        }
        for (i, (&a, &b)) in polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .enumerate()
        {
            let side = shade(if i % 2 == 0 { 85 } else { 65 });
            self.triangle([at(a, bottom), at(b, bottom), at(b, top)], side);
            self.triangle([at(a, bottom), at(b, top), at(a, top)], side);
        }
    }

    /// A four-sided pyramid, the stand-in for a tree.
    fn cone(&mut self, centre: [f64; 2], radius: f64, bottom: f32, top: f32, color: [u8; 3]) {
        let [x, z] = centre.map(|c| c as f32);
        let r = radius as f32;
        let apex = Vec3::new(x, top, z);
        let base = [(r, 0.0), (0.0, r), (-r, 0.0), (0.0, -r)]
            .map(|(dx, dz)| Vec3::new(x + dx, bottom, z + dz));
        for (i, (&a, &b)) in base.iter().zip(base.iter().cycle().skip(1)).enumerate() {
            let factor: u16 = if i % 2 == 0 { 100 } else { 75 };
            let shade = color.map(|c| (u16::from(c) * factor / 100).min(255) as u8);
            self.triangle([a, b, apex], shade);
        }
    }

    /// The model of an object, or a box over its footprint, and its foundation.
    fn object(&mut self, placed: &Placed, model: bool) {
        let object = &placed.object;
        let info = object.asset.info();
        if model {
            for triangle in object.asset.triangles() {
                let corners = triangle.corners.map(|[x, y, z]| {
                    let [wx, wz] = to_world(object.position, object.yaw, [x, z]);
                    Vec3::new(wx as f32, placed.y + y, wz as f32)
                });
                let [a, b, c] = corners;
                let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
                let sun = Vec3::new(-1.0, 1.4, -1.0).normalize();
                let light = 0.55 + 0.55 * normal.dot(sun).max(0.0);
                let color = triangle
                    .color
                    .map(|c| (f32::from(c) * light).clamp(0.0, 255.0) as u8);
                self.triangle(corners, color);
            }
        } else {
            let color = category_color(info.category);
            let top = placed.y + info.height;
            self.prism(&object.footprint(), placed.y, top, color);
        }
        if let Some(foundation) = &placed.foundation
            && foundation.depth > 0.0
        {
            // The unit block of the foundation asset, scaled to the footprint's box.
            for triangle in foundation.asset.triangles() {
                let corners = triangle.corners.map(|[x, y, z]| {
                    let local = [x * foundation.size[0], z * foundation.size[1]];
                    let [wx, wz] = to_world(foundation.centre, foundation.yaw, local);
                    Vec3::new(wx as f32, foundation.top + y * foundation.depth, wz as f32)
                });
                self.triangle(corners, triangle.color);
            }
        }
    }

    /// The model of a painted instance, or a box over its footprint.
    fn instance(&mut self, instance: &Scattered, model: bool) {
        let asset = &instance.kind.asset;
        if !model {
            let info = asset.info();
            let top = instance.y + info.height * instance.scale;
            let color = category_color(info.category);
            if info.category == Category::Vegetation {
                // A tree's footprint is its trunk, which alone would look like a pole.
                let radius = f64::from(info.height * instance.scale) * CROWN_RADIUS;
                self.cone(instance.position, radius, instance.y, top, color);
            } else {
                self.prism(&instance.footprint(), instance.y, top, color);
            }
            return;
        }
        for triangle in asset.triangles() {
            let corners = triangle.corners.map(|c| instance.to_world(c));
            let [a, b, c] = corners;
            let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
            let sun = Vec3::new(-1.0, 1.4, -1.0).normalize();
            let light = 0.55 + 0.55 * normal.dot(sun).max(0.0);
            let color = triangle
                .color
                .map(|c| (f32::from(c) * light).clamp(0.0, 255.0) as u8);
            self.triangle(corners, color);
        }
    }

    /// Road and bridge surfaces, shaded by where they face.
    fn roads(&mut self, document: &Document) {
        let meshes = &document.road_geometry().meshes;
        for ((material, paint), mesh) in document.surfaces().over_roads(meshes) {
            let base = paint.map_or_else(|| road_color(material), Surface::color);
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = triangle.map(|i| {
                    let p = mesh.positions.get(i as usize).copied().unwrap_or_default();
                    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
                });
                let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
                let sun = Vec3::new(-1.0, 1.4, -1.0).normalize();
                let light = 0.55 + 0.55 * normal.dot(sun).max(0.0);
                let color = base.map(|c| (f32::from(c) * light).clamp(0.0, 255.0) as u8);
                self.triangle([a, b, c], color);
            }
        }
    }

    /// The ground between `min` and `max`, one quad every `step` samples.
    fn terrain(&mut self, document: &Document, min: [i32; 2], max: [i32; 2], step: i32) {
        let terrain = document.terrain();
        let cell = terrain.cell_size();
        let height = |x: i32, z: i32| terrain.sample(x, z);
        let at = |x: i32, z: i32, y: f32| Vec3::new(x as f32 * cell, y, z as f32 * cell);
        let exists = |x: i32, z: i32| {
            height(x, z).is_some()
                && height(x + step, z).is_some()
                && height(x, z + step).is_some()
                && height(x + step, z + step).is_some()
        };
        for z in (min[1]..max[1]).step_by(step as usize) {
            for x in (min[0]..max[0]).step_by(step as usize) {
                let (Some(h00), Some(h10), Some(h01), Some(h11)) = (
                    height(x, z),
                    height(x + step, z),
                    height(x, z + step),
                    height(x + step, z + step),
                ) else {
                    continue;
                };
                let p00 = at(x, z, h00);
                let p10 = at(x + step, z, h10);
                let p01 = at(x, z + step, h01);
                let p11 = at(x + step, z + step, h11);
                let painted = document.surfaces().sample(x, z);
                for [a, b, c] in [[p00, p01, p10], [p10, p01, p11]] {
                    let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
                    let color = ground_color((a.y + b.y + c.y) / 3.0, normal, painted);
                    self.triangle([a, b, c], color);
                }
                // Walls down to the water where raised ground borders nothing.
                for (neighbour, a, b) in [
                    ((x - step, z), p00, p01),
                    ((x + step, z), p11, p10),
                    ((x, z - step), p10, p00),
                    ((x, z + step), p01, p11),
                ] {
                    if a.y.max(b.y) <= 0.5 || exists(neighbour.0, neighbour.1) {
                        continue;
                    }
                    let (low_a, low_b) = (a.with_y(SEA_LEVEL), b.with_y(SEA_LEVEL));
                    let color = [96, 82, 66];
                    self.triangle([a, b, low_a], color);
                    self.triangle([low_a, b, low_b], color);
                }
            }
        }
    }
}

pub fn render(document: &Document, args: &ViewArgs) -> Result<(Picture, Value), ViewError> {
    let terrain = document.terrain();
    let width = args.width.unwrap_or(960);
    let height = args.height.unwrap_or(640);
    let fov_y = args.fov_y.unwrap_or(50.0);
    if !(64..=1600).contains(&width)
        || !(64..=1200).contains(&height)
        || !(10.0..=120.0).contains(&fov_y)
    {
        return Err(ViewError::Range);
    }
    let cell = f64::from(terrain.cell_size());
    let summary = query::summary(terrain);
    let (min, max) = self::extent(document).unwrap_or(([-64.0; 2], [64.0; 2]));
    let extent = (max[0] - min[0]).max(max[1] - min[1]).max(32.0);
    let (eye, target) = match (args.eye, args.target) {
        (Some(eye), Some(target)) => (eye, target),
        (None, None) => {
            let top = summary.map_or(0.0, |s| f64::from(s.max_height.max(0.0)));
            let target = [(min[0] + max[0]) / 2.0, top * 0.3, (min[1] + max[1]) / 2.0];
            let distance = extent * 0.9 + top;
            let (up, back) = 35f64.to_radians().sin_cos();
            let eye = [
                target[0],
                target[1] + distance * up,
                target[2] + distance * back,
            ];
            (eye, target)
        }
        _ => return Err(ViewError::Camera),
    };
    let far_off = eye
        .iter()
        .chain(&target)
        .any(|c| c.is_nan() || c.abs() > 1e6);
    let offset = [0, 1, 2].map(|i| target[i] - eye[i]);
    let distance = offset.iter().map(|d| d * d).sum::<f64>().sqrt();
    if far_off || distance < 0.1 {
        return Err(ViewError::Camera);
    }

    let mut mesh = Mesh::default();
    let mut step = 1;
    if summary.is_some() {
        step = (extent / cell / MAX_QUADS).ceil().max(1.0) as i32;
        let sample = |metres: f64| (metres / cell).round() as i32;
        mesh.terrain(
            document,
            [sample(min[0]), sample(min[1])],
            [sample(max[0]), sample(max[1])],
            step,
        );
    }
    mesh.roads(document);
    let mut budget = MAX_MODEL_TRIANGLES;
    let mut boxes = 0;
    for placed in document.placements() {
        let left = budget.checked_sub(placed.object.asset.triangles().len());
        match left {
            Some(left) => budget = left,
            None => boxes += 1,
        }
        mesh.object(&placed, left.is_some());
    }
    for instance in document.instances() {
        let left = budget.checked_sub(instance.kind.asset.triangles().len());
        match left {
            Some(left) => budget = left,
            None => boxes += 1,
        }
        mesh.instance(&instance, left.is_some());
    }
    for quad in document.water_quads() {
        let [a, b, c, d] = quad.map(|[x, y, z]| Vec3::new(x as f32, y as f32, z as f32));
        let color = water_color(2.0);
        mesh.triangle([a, b, c], color);
        mesh.triangle([a, c, d], color);
    }
    // The sea reaches far enough to meet the horizon.
    let reach = (extent + distance).max(2000.0) as f32 * 20.0;
    let centre = Vec3::new(eye[0] as f32, SEA_LEVEL, eye[2] as f32);
    let corner = |x: f32, z: f32| centre + Vec3::new(x * reach, 0.0, z * reach);
    let sea = SEA_COLOR.map(|c| c.saturating_add(20));
    mesh.triangle(
        [corner(-1.0, -1.0), corner(-1.0, 1.0), corner(1.0, -1.0)],
        sea,
    );
    mesh.triangle(
        [corner(1.0, -1.0), corner(-1.0, 1.0), corner(1.0, 1.0)],
        sea,
    );

    let mut scene = mesh.scene;
    scene.opaque_count = scene.indices.len() as u32;
    scene.ssaa = 2;
    scene.width = width * scene.ssaa;
    scene.height = height * scene.ssaa;
    // Looking straight up or down needs another direction for the top of the picture: north.
    let vertical = offset[0].hypot(offset[2]) < distance * 1e-3;
    Camera {
        eye,
        target,
        up: if vertical {
            [0.0, 0.0, -1.0]
        } else {
            [0.0, 1.0, 0.0]
        },
        projection: Projection::Perspective { fov_y },
    }
    .apply(&mut scene)?;
    let (image, _) = try_render_cpu(&scene, &Limits::default())?;
    let sky = SKY_COLOR.map(|c| srgb_to_linear(f32::from(c) / 255.0));
    let rgb = image
        .data
        .iter()
        .flat_map(|&[r, g, b, alpha]| {
            // Premultiplied colour over the sky.
            let color = [r, g, b];
            [0, 1, 2].map(|i| {
                let linear = color[i] + sky[i] * (1.0 - alpha);
                (linear_to_srgb(linear.clamp(0.0, 1.0)) * 255.0).round() as u8
            })
        })
        .collect();
    let picture = Picture {
        width: image.width,
        height: image.height,
        rgb,
        grid_spacing: 0.0,
    };
    let info = json!({
        "eye": eye, "target": target, "fov_y": fov_y,
        "terrain_sampled_every_m": f64::from(step) * cell,
        "objects_drawn_as_boxes": boxes,
    });
    Ok((picture, info))
}
