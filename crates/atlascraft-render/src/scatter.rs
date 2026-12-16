//! Painted vegetation and other scattered instances. They are kept per square of the map in
//! buffers that only change when the square does. A square the camera cannot see is skipped,
//! a distant one is drawn with a plain stand-in shape per asset, and one beyond the draw
//! distance not at all.

use std::collections::BTreeMap;
use std::sync::Arc;

use atlascraft_core::{Asset, Scattered};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt as _;

use crate::camera::may_see;
use crate::objects::{Model, ModelVertex};

/// Squares nearer than this, in metres, are drawn with the full models.
const FULL_DETAIL: f32 = 130.0;
/// Models of no more triangles than this are drawn as they are at any distance.
const SIMPLE: usize = 40;
/// Squares further than this are not drawn.
const DRAW_DISTANCE: f32 = 2500.0;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ScatterData {
    /// Position and yaw in radians.
    place: [f32; 4],
    /// The model's up direction and scale.
    up: [f32; 4],
}

const ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4];

pub(crate) fn layouts() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    let [model, _] = crate::objects::layouts();
    [
        model,
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<ScatterData>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &ATTRIBUTES,
        }),
    ]
}

/// The two meshes of an asset.
struct Meshes {
    full: Model,
    far: Model,
}

struct Batch {
    mesh: usize,
    instances: wgpu::Buffer,
    count: u32,
}

struct Square {
    batches: Vec<Batch>,
    min: Vec3,
    max: Vec3,
}

#[derive(Default)]
pub(crate) struct Scatter {
    meshes: BTreeMap<usize, Meshes>,
    squares: BTreeMap<(i32, i32), Square>,
}

impl Scatter {
    pub(crate) fn clear(&mut self) {
        self.meshes.clear();
        self.squares.clear();
    }

    /// Puts `instances` in place of those of a square; none removes it.
    pub(crate) fn set(
        &mut self,
        device: &wgpu::Device,
        key: (i32, i32),
        instances: &[Scattered<'_>],
    ) {
        let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
        let mut grouped: BTreeMap<usize, Vec<ScatterData>> = BTreeMap::new();
        for instance in instances {
            let asset = &instance.kind.asset;
            let id = Arc::as_ptr(asset).addr();
            let meshes = self.meshes.entry(id).or_insert_with(|| Meshes {
                full: Model::new(device, asset),
                // A model simpler than that is as cheap as its stand-in.
                far: match asset.triangles().len() {
                    ..=SIMPLE => Model::new(device, asset),
                    _ => stand_in(device, asset),
                },
            });
            let at = Vec3::new(
                instance.position[0] as f32,
                instance.y,
                instance.position[1] as f32,
            );
            // Far enough for any turn and tilt.
            let reach = meshes.full.min.abs().max(meshes.full.max.abs()).length() * instance.scale;
            (min, max) = (min.min(at - reach), max.max(at + reach));
            grouped.entry(id).or_default().push(ScatterData {
                place: at.extend(instance.yaw.to_radians() as f32).to_array(),
                up: instance.up.extend(instance.scale).to_array(),
            });
        }
        if grouped.is_empty() {
            self.squares.remove(&key);
            return;
        }
        let batches = grouped
            .into_iter()
            .map(|(mesh, data)| Batch {
                mesh,
                count: data.len() as u32,
                instances: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("scatter instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            })
            .collect();
        self.squares.insert(key, Square { batches, min, max });
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, view_projection: Mat4, eye: Vec3) {
        for square in self.squares.values() {
            let distance = eye.distance(eye.clamp(square.min, square.max));
            if distance > DRAW_DISTANCE || !may_see(view_projection, square.min, square.max) {
                continue;
            }
            for batch in &square.batches {
                let Some(meshes) = self.meshes.get(&batch.mesh) else {
                    continue;
                };
                let model = if distance < FULL_DETAIL {
                    &meshes.full
                } else {
                    &meshes.far
                };
                pass.set_vertex_buffer(0, model.vertices.slice(..));
                pass.set_vertex_buffer(1, batch.instances.slice(..));
                pass.draw(0..model.count, 0..batch.count);
            }
        }
    }
}

/// The stand-in of a model seen from far away: eight triangles around its box in its average
/// colour.
fn stand_in(device: &wgpu::Device, asset: &Arc<Asset>) -> Model {
    let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
    let (mut color, mut area) = (Vec3::ZERO, 0.0);
    for triangle in asset.triangles() {
        let [a, b, c] = triangle.corners.map(Vec3::from);
        (min, max) = (min.min(a).min(b).min(c), max.max(a).max(b).max(c));
        let size = (b - a).cross(c - a).length();
        color += Vec3::from(triangle.color.map(f32::from)) / 255.0 * size;
        area += size;
    }
    let color = (color / f32::max(area, f32::EPSILON)).to_array();
    Model::from_vertices(device, asset, &shape(min, max, color), min, max)
}

fn shape(min: Vec3, max: Vec3, color: [f32; 3]) -> Vec<ModelVertex> {
    let middle = (min + max) * 0.5;
    let waist = min.y + (max.y - min.y) * 0.35;
    let ring = [
        Vec3::new(min.x, waist, middle.z),
        Vec3::new(middle.x, waist, max.z),
        Vec3::new(max.x, waist, middle.z),
        Vec3::new(middle.x, waist, min.z),
    ];
    let size = max - min;
    // Low and wide things, such as cars and rocks, keep their box; tall ones, mostly trees, get
    // a point.
    if size.y < 1.2 * size.x.max(size.z) {
        return cuboid(min, max, color);
    }
    let top = Vec3::new(middle.x, max.y, middle.z);
    let bottom = Vec3::new(middle.x, min.y, middle.z);
    let mut vertices = Vec::with_capacity(24);
    for (a, b) in ring.into_iter().zip(ring.into_iter().cycle().skip(1)) {
        for (triangle, sky) in [([a, b, top], 0.8), ([b, a, bottom], 0.0)] {
            let [p, q, r] = triangle;
            let face = (q - p).cross(r - p).normalize_or(Vec3::Y);
            // The upper faces lean to the sky, or the shaded side of a far forest looks black.
            let normal = (face + Vec3::Y * sky).normalize_or(Vec3::Y);
            vertices.extend(triangle.map(|corner| ModelVertex {
                position: corner.to_array(),
                normal: normal.to_array(),
                color,
            }));
        }
    }
    vertices
}

fn cuboid(min: Vec3, max: Vec3, color: [f32; 3]) -> Vec<ModelVertex> {
    let corner = |i: usize| {
        let pick = |bit: usize, low: f32, high: f32| if i & bit == 0 { low } else { high };
        Vec3::new(
            pick(1, min.x, max.x),
            pick(2, min.y, max.y),
            pick(4, min.z, max.z),
        )
    };
    // The corners of the faces that can be seen from above, anticlockwise from outside.
    let faces = [
        ([2, 6, 7, 3], Vec3::Y),
        ([0, 4, 6, 2], Vec3::NEG_X),
        ([1, 3, 7, 5], Vec3::X),
        ([0, 2, 3, 1], Vec3::NEG_Z),
        ([4, 5, 7, 6], Vec3::Z),
    ];
    faces
        .into_iter()
        .flat_map(|([a, b, c, d], normal)| {
            [a, b, c, a, c, d].map(|i| ModelVertex {
                position: corner(i).to_array(),
                normal: normal.to_array(),
                color,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stand_ins_fill_the_models_box_and_face_outwards() {
        // A tall model and a low one.
        for size in [Vec3::new(4.0, 6.0, 2.0), Vec3::new(4.0, 1.5, 2.0)] {
            let (min, max) = (
                Vec3::new(-2.0, 0.0, -1.0),
                Vec3::new(-2.0, 0.0, -1.0) + size,
            );
            let vertices = shape(min, max, [0.0; 3]);
            let points = vertices.iter().map(|v| Vec3::from(v.position));
            assert_eq!(points.clone().reduce(Vec3::min), Some(min));
            assert_eq!(points.clone().reduce(Vec3::max), Some(max));
            let centre = (min + max) * 0.5;
            let corners: Vec<Vec3> = points.collect();
            for &[a, b, c] in corners.as_chunks::<3>().0 {
                // Wound anticlockwise from outside.
                assert!((b - a).cross(c - a).dot((a + b + c) / 3.0 - centre) > 0.0);
            }
        }
    }
}
