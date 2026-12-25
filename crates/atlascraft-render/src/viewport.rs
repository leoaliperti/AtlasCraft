//! Draws the terrain, the roads, the placed objects, the painted instances, the water, the ground
//! grid and the brush outline into an offscreen texture.
//! Nothing is drawn until the owner asks for it, so an idle viewport costs no GPU time.

use std::collections::{BTreeMap, BTreeSet};

use atlascraft_core::road_model::mesh::Meshes;
use atlascraft_core::surface::Surfaces;
use atlascraft_core::water::Quad;
use atlascraft_core::{ChunkKey, Scattered, Terrain};
use glam::Vec3;
use wgpu::util::DeviceExt as _;

use crate::Camera;
use crate::camera::may_see;
use crate::mesh::{Vertex, chunk_mesh};
use crate::objects::{self, Instance, Objects};
use crate::roads::{self, Roads};
use crate::scatter::{self, Scatter};
use crate::water::{self, Water};

/// Format of the colour texture; the values in it are ready for display.
pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;
/// Half the side of the grid and sea squares, which follow the camera.
const GROUND_HALF_EXTENT: f32 = 8192.0;

/// The outline of the brush, drawn on whatever surface is under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushOutline {
    /// World position `[x, z]` of the centre.
    pub center: [f32; 2],
    pub radius: f32,
    /// Part of the radius that works at full strength, drawn as a second, fainter line.
    pub hardness: f32,
    pub square: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_projection: [[f32; 4]; 4],
    eye: [f32; 4],
    sun: [f32; 4],
    brush: [f32; 4],
    /// Hardness, square, whether there is a brush, whether there is a sea.
    flags: [f32; 4],
}

struct Targets {
    size: [u32; 2],
    multisampled: wgpu::TextureView,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}

struct ChunkBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
    min: Vec3,
    max: Vec3,
}

/// GPU state of the viewport.
pub struct Viewport {
    terrain_pipeline: wgpu::RenderPipeline,
    sea_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    object_pipeline: wgpu::RenderPipeline,
    water_pipeline: wgpu::RenderPipeline,
    scatter_pipeline: wgpu::RenderPipeline,
    road_pipeline: wgpu::RenderPipeline,
    roads: Roads,
    water: Water,
    scatter: Scatter,
    ghost_pipeline: wgpu::RenderPipeline,
    objects: Objects,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    /// One mesh for every chunk that draws a cell.
    chunks: BTreeMap<ChunkKey, ChunkBuffers>,
    targets: Option<Targets>,
}

impl Viewport {
    /// Creates the pipelines for an empty map.
    pub fn new(device: &wgpu::Device) -> Self {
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
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x4];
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
        let sea_pipeline = pipeline(
            "sea",
            "sea_vertex",
            "sea_fragment",
            &[],
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
        );
        let grid_pipeline = pipeline(
            "grid",
            "grid_vertex",
            "grid_fragment",
            &[],
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
        );

        let object_pipeline = pipeline(
            "objects",
            "object_vertex",
            "object_fragment",
            &objects::layouts(),
            None,
            true,
        );
        let water_pipeline = pipeline(
            "water",
            "water_vertex",
            "water_fragment",
            &[Some(water::layout())],
            Some(wgpu::BlendState::ALPHA_BLENDING),
            false,
        );
        let scatter_pipeline = pipeline(
            "scatter",
            "scatter_vertex",
            "object_fragment",
            &scatter::layouts(),
            None,
            true,
        );
        let road_pipeline = pipeline(
            "roads",
            "road_vertex",
            "road_fragment",
            &[Some(roads::layout())],
            None,
            true,
        );
        // Writes depth so that only the front of the ghost shows.
        let ghost_pipeline = pipeline(
            "ghost",
            "object_vertex",
            "ghost_fragment",
            &objects::layouts(),
            Some(wgpu::BlendState::ALPHA_BLENDING),
            true,
        );

        Self {
            terrain_pipeline,
            sea_pipeline,
            grid_pipeline,
            object_pipeline,
            water_pipeline,
            scatter_pipeline,
            road_pipeline,
            roads: Roads::default(),
            water: Water::default(),
            scatter: Scatter::default(),
            ghost_pipeline,
            objects: Objects::default(),
            uniform,
            bind_group,
            chunks: BTreeMap::new(),
            targets: None,
        }
    }

    /// Puts `quads` in place of the river and lake surface of a chunk.
    pub fn set_water(&mut self, device: &wgpu::Device, chunk: ChunkKey, quads: &[Quad]) {
        self.water.set(device, chunk, quads);
    }

    /// Puts `meshes` in place of the roads and bridges of a chunk; none removes them.
    /// `surfaces` is what is painted on them.
    pub fn set_roads(
        &mut self,
        device: &wgpu::Device,
        chunk: ChunkKey,
        meshes: Option<&Meshes>,
        surfaces: &Surfaces,
    ) {
        self.roads.set(device, chunk, meshes, surfaces);
    }

    /// Puts `instances` in place of the painted instances of a square of the map.
    pub fn set_scatter(
        &mut self,
        device: &wgpu::Device,
        square: (i32, i32),
        instances: &[Scattered<'_>],
    ) {
        self.scatter.set(device, square, instances);
    }

    /// Uploads a whole map in place of the previous one. Its roads, water and painted
    /// instances are dropped; set them again.
    pub fn load(&mut self, device: &wgpu::Device, terrain: &Terrain, surfaces: &Surfaces) {
        self.chunks.clear();
        self.roads.clear();
        self.water.clear();
        self.scatter.clear();
        let keys = terrain.chunks().map(|(key, _)| key).collect();
        self.update(device, terrain, surfaces, &keys);
    }

    /// Uploads the chunks named in `stale` again, as [`atlascraft_core::Changes::remesh`] names
    /// them; the others stay as they are.
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        terrain: &Terrain,
        surfaces: &Surfaces,
        stale: &BTreeSet<ChunkKey>,
    ) {
        for &key in stale {
            let Some(mesh) = chunk_mesh(terrain, surfaces, key) else {
                self.chunks.remove(&key);
                continue;
            };
            let buffer = |label, contents, usage| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                })
            };
            let buffers = ChunkBuffers {
                vertices: buffer(
                    "chunk vertices",
                    bytemuck::cast_slice(&mesh.vertices),
                    wgpu::BufferUsages::VERTEX,
                ),
                indices: buffer(
                    "chunk indices",
                    bytemuck::cast_slice(&mesh.indices),
                    wgpu::BufferUsages::INDEX,
                ),
                index_count: mesh.indices.len() as u32,
                min: mesh.min,
                max: mesh.max,
            };
            self.chunks.insert(key, buffers);
        }
    }

    /// Takes the objects to draw from now on: the ones on the map and the see-through ones of
    /// a drag.
    pub fn set_objects(
        &mut self,
        device: &wgpu::Device,
        solid: Vec<Instance>,
        ghost: Vec<Instance>,
    ) {
        self.objects.set(device, solid, ghost);
    }

    /// The box around everything drawn of the map, or `None` while it has no cell.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.chunks
            .values()
            .map(|chunk| (chunk.min, chunk.max))
            .reduce(|(min, max), (low, high)| (min.min(low), max.max(high)))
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
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera: &Camera,
        brush: Option<BrushOutline>,
    ) {
        let Some(targets) = &self.targets else {
            return;
        };
        let aspect = targets.size[0] as f32 / targets.size[1] as f32;
        let sun = Vec3::new(-0.45, 0.7, 0.35).normalize();
        let view_projection = camera.view_projection(aspect);
        self.objects.prepare(device, queue, view_projection);
        let sea = !self.chunks.is_empty();
        let outline = brush.unwrap_or(BrushOutline {
            center: [0.0, 0.0],
            radius: 1.0,
            hardness: 0.0,
            square: false,
        });
        let flag = |on| f32::from(u8::from(on));
        let uniform = FrameUniform {
            view_projection: view_projection.to_cols_array_2d(),
            eye: camera.eye.extend(1.0).to_array(),
            sun: sun.extend(GROUND_HALF_EXTENT).to_array(),
            brush: [outline.center[0], outline.center[1], outline.radius, 0.0],
            flags: [
                outline.hardness,
                flag(outline.square),
                flag(brush.is_some()),
                flag(sea),
            ],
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
            pass.set_pipeline(&self.terrain_pipeline);
            for chunk in self
                .chunks
                .values()
                .filter(|chunk| may_see(view_projection, chunk.min, chunk.max))
            {
                pass.set_vertex_buffer(0, chunk.vertices.slice(..));
                pass.set_index_buffer(chunk.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..chunk.index_count, 0, 0..1);
            }
            pass.set_pipeline(&self.road_pipeline);
            self.roads.draw(&mut pass, view_projection);
            pass.set_pipeline(&self.object_pipeline);
            self.objects.draw_solid(&mut pass);
            pass.set_pipeline(&self.scatter_pipeline);
            self.scatter.draw(&mut pass, view_projection, camera.eye);
            // The sea and the grid are transparent, so they go after everything opaque.
            if sea {
                pass.set_pipeline(&self.sea_pipeline);
                pass.draw(0..6, 0..1);
            }
            pass.set_pipeline(&self.water_pipeline);
            self.water.draw(&mut pass, view_projection);
            pass.set_pipeline(&self.grid_pipeline);
            pass.draw(0..6, 0..1);
            if self.objects.has_ghost() {
                pass.set_pipeline(&self.ghost_pipeline);
                self.objects.draw_ghost(&mut pass);
            }
        }
        queue.submit([encoder.finish()]);
    }
}
