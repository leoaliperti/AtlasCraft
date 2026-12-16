//! Placed objects and their foundations, drawn from the models of their assets: one mesh per
//! asset, one instance per object, only what the camera may see.

use std::collections::BTreeMap;
use std::sync::Arc;

use atlascraft_core::{Asset, Placed, Scattered};
use glam::{Mat4, Quat, Vec3};
use wgpu::util::DeviceExt as _;

use crate::camera::may_see;

/// Mixed into the colours of a selected object: the colour and how much of it.
const SELECTED: [f32; 4] = [1.0, 0.82, 0.2, 0.35];
/// Mixed into the colours of the ghost of a drag.
const GHOST: [f32; 4] = [0.55, 0.8, 1.0, 0.3];

/// One model to draw, standing somewhere.
#[derive(Clone, Debug)]
pub struct Instance {
    asset: Arc<Asset>,
    position: Vec3,
    /// Radians around +Y.
    yaw: f32,
    scale: Vec3,
    tint: [f32; 4],
}

/// How an object is to look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    Selected,
    /// See-through, for something not placed yet.
    Ghost,
}

/// A painted instance that is only being previewed; its tilt is left out.
pub fn scattered(instance: &Scattered<'_>, into: &mut Vec<Instance>) {
    let [x, z] = instance.position;
    into.push(Instance {
        asset: Arc::clone(&instance.kind.asset),
        position: Vec3::new(x as f32, instance.y, z as f32),
        yaw: instance.yaw.to_radians() as f32,
        scale: Vec3::splat(instance.scale),
        tint: GHOST,
    });
}

/// Adds the model of an object and, where the ground falls away under it, its foundation.
pub fn instances(placed: &Placed, look: Look, into: &mut Vec<Instance>) {
    let object = &placed.object;
    let tint = match look {
        Look::Plain => [0.0; 4],
        Look::Selected => SELECTED,
        Look::Ghost => GHOST,
    };
    let at = |[x, z]: [f64; 2], y| Vec3::new(x as f32, y, z as f32);
    into.push(Instance {
        asset: Arc::clone(&object.asset),
        position: at(object.position, placed.y),
        yaw: object.yaw.to_radians() as f32,
        scale: Vec3::ONE,
        tint,
    });
    if let Some(foundation) = &placed.foundation
        && foundation.depth > 0.0
    {
        // The unit block of the foundation asset, stretched to the footprint's box.
        into.push(Instance {
            asset: Arc::clone(&foundation.asset),
            position: at(foundation.centre, foundation.top),
            yaw: foundation.yaw.to_radians() as f32,
            scale: Vec3::new(foundation.size[0], foundation.depth, foundation.size[1]),
            tint,
        });
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ModelVertex {
    pub(crate) position: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) color: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct InstanceData {
    /// Position and the sine of the yaw.
    position: [f32; 4],
    /// Scale and the cosine of the yaw.
    scale: [f32; 4],
    tint: [f32; 4],
}

pub(crate) struct Model {
    /// Held so that no other asset can take its address, which is the key of the mesh.
    _asset: Arc<Asset>,
    pub(crate) vertices: wgpu::Buffer,
    pub(crate) count: u32,
    pub(crate) min: Vec3,
    pub(crate) max: Vec3,
}

impl Model {
    pub(crate) fn new(device: &wgpu::Device, asset: &Arc<Asset>) -> Self {
        let mut vertices = Vec::with_capacity(asset.triangles().len() * 3);
        let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
        for triangle in asset.triangles() {
            let [a, b, c] = triangle.corners.map(Vec3::from);
            let normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
            let color = triangle.color.map(|v| f32::from(v) / 255.0);
            for corner in [a, b, c] {
                (min, max) = (min.min(corner), max.max(corner));
                vertices.push(ModelVertex {
                    position: corner.to_array(),
                    normal: normal.to_array(),
                    color,
                });
            }
        }
        Self::from_vertices(device, asset, &vertices, min, max)
    }

    /// A mesh of an asset with the box around it.
    pub(crate) fn from_vertices(
        device: &wgpu::Device,
        asset: &Arc<Asset>,
        vertices: &[ModelVertex],
        min: Vec3,
        max: Vec3,
    ) -> Self {
        Self {
            _asset: Arc::clone(asset),
            count: vertices.len() as u32,
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("model vertices"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            min,
            max,
        }
    }
}

fn key(asset: &Arc<Asset>) -> usize {
    Arc::as_ptr(asset).addr()
}

/// The box around an instance in the world.
fn bounds(model: &Model, instance: &Instance) -> (Vec3, Vec3) {
    let transform = Mat4::from_scale_rotation_translation(
        instance.scale,
        Quat::from_rotation_y(instance.yaw),
        instance.position,
    );
    (0..8).fold((Vec3::MAX, Vec3::MIN), |(low, high), corner| {
        let pick = |bit: u8, a: f32, b: f32| if corner & bit == 0 { a } else { b };
        let point = transform.transform_point3(Vec3::new(
            pick(1, model.min.x, model.max.x),
            pick(2, model.min.y, model.max.y),
            pick(4, model.min.z, model.max.z),
        ));
        (low.min(point), high.max(point))
    })
}

/// Instances of one mesh that follow each other in the instance buffer.
struct Batch {
    model: usize,
    instances: std::ops::Range<u32>,
}

/// The objects of the viewport: what is to be drawn and the GPU buffers for it.
#[derive(Default)]
pub(crate) struct Objects {
    models: BTreeMap<usize, Model>,
    solid: Vec<Instance>,
    ghost: Vec<Instance>,
    buffer: Option<wgpu::Buffer>,
    solid_batches: Vec<Batch>,
    ghost_batches: Vec<Batch>,
}

impl Objects {
    /// Takes over what is to be drawn from now on.
    pub(crate) fn set(
        &mut self,
        device: &wgpu::Device,
        solid: Vec<Instance>,
        ghost: Vec<Instance>,
    ) {
        let used =
            |key: &usize, list: &[Instance]| list.iter().any(|i| self::key(&i.asset) == *key);
        for instance in solid.iter().chain(&ghost) {
            self.models
                .entry(key(&instance.asset))
                .or_insert_with(|| Model::new(device, &instance.asset));
        }
        // Meshes of assets that are gone, as after opening another map.
        if self.models.len() > 2 * atlascraft_core::asset::MAX_ASSETS {
            self.models
                .retain(|key, _| used(key, &solid) || used(key, &ghost));
        }
        (self.solid, self.ghost) = (solid, ghost);
    }

    /// Writes the instances the camera may see into the buffer, grouped by mesh.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view_projection: Mat4,
    ) {
        let mut data = Vec::new();
        let mut batches = |list: &[Instance], models: &BTreeMap<usize, Model>| {
            let mut visible: BTreeMap<usize, Vec<InstanceData>> = BTreeMap::new();
            for instance in list {
                let key = key(&instance.asset);
                let Some(model) = models.get(&key) else {
                    continue;
                };
                let (min, max) = bounds(model, instance);
                if !may_see(view_projection, min, max) {
                    continue;
                }
                let (sin, cos) = instance.yaw.sin_cos();
                visible.entry(key).or_default().push(InstanceData {
                    position: instance.position.extend(sin).to_array(),
                    scale: instance.scale.extend(cos).to_array(),
                    tint: instance.tint,
                });
            }
            visible
                .into_iter()
                .map(|(model, list)| {
                    let start = data.len() as u32;
                    data.extend(list);
                    Batch {
                        model,
                        instances: start..data.len() as u32,
                    }
                })
                .collect::<Vec<_>>()
        };
        self.solid_batches = batches(&self.solid, &self.models);
        self.ghost_batches = batches(&self.ghost, &self.models);
        if data.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(&data);
        let size = bytes.len() as u64;
        if self.buffer.as_ref().is_none_or(|b| b.size() < size) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("instances"),
                size: size.next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &self.buffer {
            queue.write_buffer(buffer, 0, bytes);
        }
    }

    pub(crate) fn draw_solid(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw(pass, &self.solid_batches);
    }

    pub(crate) fn draw_ghost(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw(pass, &self.ghost_batches);
    }

    pub(crate) fn has_ghost(&self) -> bool {
        !self.ghost_batches.is_empty()
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, batches: &[Batch]) {
        let Some(buffer) = &self.buffer else {
            return;
        };
        for batch in batches {
            let Some(model) = self.models.get(&batch.model) else {
                continue;
            };
            pass.set_vertex_buffer(0, model.vertices.slice(..));
            pass.set_vertex_buffer(1, buffer.slice(..));
            pass.draw(0..model.count, batch.instances.clone());
        }
    }
}

/// How the pipelines read the two buffers.
pub(crate) const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3];
pub(crate) const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![3 => Float32x4, 4 => Float32x4, 5 => Float32x4];

pub(crate) fn layouts() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<ModelVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &VERTEX_ATTRIBUTES,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<InstanceData>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INSTANCE_ATTRIBUTES,
        }),
    ]
}
