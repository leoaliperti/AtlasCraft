//! Draws the terrain and the ground grid into an offscreen texture. Nothing is drawn until
//! the owner asks for it, so an idle viewport costs no GPU time.

use atlascraft_core::{Terrain, terrain};
use glam::Vec3;
use wgpu::util::DeviceExt as _;

use crate::Camera;

/// Format of the colour texture; the values in it are ready for display.
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;
const GRID_HALF_EXTENT: f32 = 1024.0;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_projection: [[f32; 4]; 4],
    eye: [f32; 4],
    sun: [f32; 4],
    grid: [f32; 4],
}

struct Targets {
    size: [u32; 2],
    multisampled: wgpu::TextureView,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}

struct Mesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

/// GPU state of the viewport.
pub struct Viewport {
    terrain_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// `None` while the map has no cell.
    mesh: Option<Mesh>,
    grid_center: [f32; 2],
    targets: Option<Targets>,
}

impl Viewport {
    /// Creates the pipelines and uploads `terrain`.
    pub fn new(device: &wgpu::Device, terrain: &Terrain) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("viewport.wgsl"));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewport frame"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport frame"),
            size: size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewport frame"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let pipeline = |label,
                        vertex,
                        fragment,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                        blend,
                        depth_write| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    // Depth is reversed: nearer fragments are greater.
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        };
        let terrain_pipeline = pipeline(
            "terrain",
            "terrain_vertex",
            "terrain_fragment",
            &[Some(vertex_layout)],
            None,
            true,
        );
        let grid_pipeline = pipeline(
            "grid",
            "grid_vertex",
            "grid_fragment",
            &[],
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
        );

        let (vertices, indices) = mesh(terrain);
        // The grid is centred on the terrain, or on the origin of an empty map.
        let (low, high) = vertices
            .iter()
            .map(|v| Vec3::from(v.position))
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
                (low.min(p), high.max(p))
            });
        let center = match vertices.is_empty() {
            true => Vec3::ZERO,
            false => (low + high) * 0.5,
        };
        let mesh = (!indices.is_empty()).then(|| Mesh {
            index_count: indices.len() as u32,
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("terrain vertices"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("terrain indices"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
        });
        Self {
            terrain_pipeline,
            grid_pipeline,
            uniform,
            bind_group,
            mesh,
            grid_center: [center.x, center.z],
            targets: None,
        }
    }

    /// Changes the size of the picture in pixels. Returns the new colour view when the texture
    /// was recreated, so the caller can hand it to whoever displays it.
    pub fn resize(&mut self, device: &wgpu::Device, size: [u32; 2]) -> Option<&wgpu::TextureView> {
        let limit = device.limits().max_texture_dimension_2d;
        let size = size.map(|side| side.clamp(1, limit));
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return None;
        }
        let texture = |label, format, sample_count, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let targets = self.targets.insert(Targets {
            size,
            multisampled: texture("viewport samples", COLOR_FORMAT, SAMPLES, attachment),
            color: texture(
                "viewport color",
                COLOR_FORMAT,
                1,
                attachment | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
            depth: texture("viewport depth", DEPTH_FORMAT, SAMPLES, attachment),
        });
        Some(&targets.color)
    }

    /// Draws the scene as `camera` sees it. Does nothing before the first [`Viewport::resize`].
    pub fn render(&self, device: &wgpu::Device, queue: &wgpu::Queue, camera: &Camera) {
        let Some(targets) = &self.targets else {
            return;
        };
        let aspect = targets.size[0] as f32 / targets.size[1] as f32;
        let sun = Vec3::new(-0.45, 0.7, 0.35).normalize();
        let uniform = FrameUniform {
            view_projection: camera.view_projection(aspect).to_cols_array_2d(),
            eye: camera.eye.extend(1.0).to_array(),
            sun: sun.extend(GRID_HALF_EXTENT).to_array(),
            grid: [self.grid_center[0], self.grid_center[1], 0.0, 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewport"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.multisampled,
                    depth_slice: None,
                    resolve_target: Some(&targets.color),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.09,
                            g: 0.11,
                            b: 0.15,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.bind_group, &[]);
            if let Some(mesh) = &self.mesh {
                pass.set_pipeline(&self.terrain_pipeline);
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..mesh.index_count, 0, 0..1);
            }
            // The grid is transparent, so it goes after everything opaque.
            pass.set_pipeline(&self.grid_pipeline);
            pass.draw(0..6, 0..1);
        }
        queue.submit([encoder.finish()]);
    }
}

/// Two triangles for every existing cell; corners are shared within a chunk.
fn mesh(terrain: &Terrain) -> (Vec<Vertex>, Vec<u32>) {
    const CELLS: i32 = terrain::CHUNK_SAMPLES;
    const SIDE: i32 = CELLS + 1;
    let size = terrain.cell_size();
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for ((key_x, key_z), _) in terrain.chunks() {
        let mut shared = vec![None; (SIDE * SIDE) as usize];
        for z in 0..CELLS {
            for x in 0..CELLS {
                let (ix, iz) = (key_x * CELLS + x, key_z * CELLS + z);
                let Some([h00, h10, h01, h11]) = terrain.cell(ix, iz) else {
                    continue;
                };
                let corners = [(0, 0, h00), (1, 0, h10), (0, 1, h01), (1, 1, h11)];
                let [a, b, c, d] = corners.map(|(dx, dz, height)| {
                    let slot = &mut shared[((z + dz) * SIDE + x + dx) as usize];
                    *slot.get_or_insert_with(|| {
                        let (ix, iz) = (ix + dx, iz + dz);
                        vertices.push(Vertex {
                            position: [ix as f32 * size, height, iz as f32 * size],
                            normal: terrain.normal(ix, iz).to_array(),
                        });
                        vertices.len() as u32 - 1
                    })
                });
                indices.extend([a, c, b, b, c, d]);
            }
        }
    }
    (vertices, indices)
}
