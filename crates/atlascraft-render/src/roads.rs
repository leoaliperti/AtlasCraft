//! Road, path and bridge surfaces: the meshes of one chunk in a single buffer.

use std::collections::BTreeMap;

use atlascraft_core::ChunkKey;
use atlascraft_core::preview::road_color;
use atlascraft_core::road_model::mesh::Meshes;
use atlascraft_core::surface::Surfaces;
use glam::Vec3;
use wgpu::util::DeviceExt as _;

use crate::camera::may_see;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
}

struct Surface {
    vertices: wgpu::Buffer,
    count: u32,
    min: Vec3,
    max: Vec3,
}

#[derive(Default)]
pub(crate) struct Roads {
    chunks: BTreeMap<ChunkKey, Surface>,
}

pub(crate) const ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3];

pub(crate) fn layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

/// Every triangle with its own corners, so that edges such as kerbs stay sharp.
fn vertices(meshes: &Meshes, surfaces: &Surfaces) -> Vec<Vertex> {
    let mut vertices = Vec::new();
    for ((material, surface), mesh) in &surfaces.over_roads(meshes) {
        let color = surface.map_or_else(|| road_color(*material), |s| s.color());
        let color = color.map(|c| f32::from(c) / 255.0);
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corner = |i: usize| {
                let position = mesh.positions.get(triangle[i] as usize)?;
                Some(Vec3::from_array(position.map(|v| v as f32)))
            };
            let (Some(a), Some(b), Some(c)) = (corner(0), corner(1), corner(2)) else {
                continue;
            };
            let normal = (b - a).cross(c - a).normalize_or(Vec3::Y).to_array();
            vertices.extend([a, b, c].map(|position| Vertex {
                position: position.to_array(),
                normal,
                color,
            }));
        }
    }
    vertices
}

impl Roads {
    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
    }

    /// Puts `meshes` in place of the roads of a chunk; none removes them.
    pub(crate) fn set(
        &mut self,
        device: &wgpu::Device,
        key: ChunkKey,
        meshes: Option<&Meshes>,
        surfaces: &Surfaces,
    ) {
        let vertices = meshes.map_or_else(Vec::new, |meshes| vertices(meshes, surfaces));
        if vertices.is_empty() {
            self.chunks.remove(&key);
            return;
        }
        let (min, max) = vertices
            .iter()
            .map(|v| Vec3::from_array(v.position))
            .fold((Vec3::MAX, Vec3::MIN), |(min, max), p| {
                (min.min(p), max.max(p))
            });
        let surface = Surface {
            count: vertices.len() as u32,
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("road vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            min,
            max,
        };
        self.chunks.insert(key, surface);
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, view_projection: glam::Mat4) {
        for surface in self
            .chunks
            .values()
            .filter(|s| may_see(view_projection, s.min, s.max))
        {
            pass.set_vertex_buffer(0, surface.vertices.slice(..));
            pass.draw(0..surface.count, 0..1);
        }
    }
}
