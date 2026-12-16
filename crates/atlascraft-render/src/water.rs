//! River and lake surfaces: one mesh per chunk of the water layer.

use std::collections::BTreeMap;

use atlascraft_core::ChunkKey;
use atlascraft_core::water::Quad;
use glam::Vec3;
use wgpu::util::DeviceExt as _;

use crate::camera::may_see;

struct Surface {
    vertices: wgpu::Buffer,
    count: u32,
    min: Vec3,
    max: Vec3,
}

#[derive(Default)]
pub(crate) struct Water {
    chunks: BTreeMap<ChunkKey, Surface>,
}

pub(crate) const ATTRIBUTES: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![0 => Float32x3];

pub(crate) fn layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: size_of::<[f32; 3]>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRIBUTES,
    }
}

impl Water {
    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
    }

    /// Puts `quads` in place of the surface of a chunk; none removes it.
    pub(crate) fn set(&mut self, device: &wgpu::Device, key: ChunkKey, quads: &[Quad]) {
        if quads.is_empty() {
            self.chunks.remove(&key);
            return;
        }
        let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
        let mut vertices: Vec<[f32; 3]> = Vec::with_capacity(quads.len() * 6);
        for quad in quads {
            let [a, b, c, d] = quad.map(|corner| corner.map(|v| v as f32));
            for corner in [a, b, c, a, c, d] {
                (min, max) = (min.min(corner.into()), max.max(corner.into()));
                vertices.push(corner);
            }
        }
        let surface = Surface {
            count: vertices.len() as u32,
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("water vertices"),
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
