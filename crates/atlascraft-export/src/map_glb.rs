//! The whole map as one GLB file: the ground with vertex colours, the water and every object.
//! Objects of one asset share its meshes.

use std::collections::BTreeMap;

use atlascraft_core::Document;
use craft_mesh::{Corner, Material, Mesh, Node, Part, Scene, TextureRef, Trs, gltf, no_external};
use glam::{DQuat, DVec3};

use crate::ground::{Ground, MATERIALS, linear};
use crate::scene::{self, Contents, without_uv};
use crate::{EncodeError, ExportError, Output};

/// Most ground vertices; larger maps are drawn with every second, third... sample.
const MAX_VERTICES: u64 = 2_000_000;
/// Quads along one side of one ground mesh.
const BLOCK: u32 = 128;

/// The ground sample spacing that keeps the vertex count within the limit.
fn stride(cells: [u32; 2]) -> u32 {
    (1..)
        .find(|s| {
            let side = |c: u32| u64::from(c.div_ceil(*s)) + 1;
            side(cells[0]) * side(cells[1]) <= MAX_VERTICES
        })
        .unwrap_or(1)
}

/// The mesh of one block of the ground, or `None` if nothing in it was painted.
fn block(ground: &Ground, origin: [i32; 2], quads: [u32; 2], stride: i32) -> Option<Mesh> {
    let cell = ground.cell_size();
    let width = quads[0] as usize + 1;
    let mut mesh = Mesh::default();
    let mut vertices = vec![None; width * (quads[1] as usize + 1)];
    let mut corners = Vec::new();
    for z in 0..quads[1] as usize {
        for x in 0..quads[0] as usize {
            let quad = [(x, z), (x + 1, z), (x, z + 1), (x + 1, z + 1)];
            let at = |(x, z): (usize, usize)| {
                (origin[0] + x as i32 * stride, origin[1] + z as i32 * stride)
            };
            if !quad.iter().any(|&p| {
                let (ix, iz) = at(p);
                ground.painted(ix, iz)
            }) {
                continue;
            }
            let [a, b, c, d] = quad.map(|p| {
                let slot = vertices.get_mut(p.1 * width + p.0)?;
                Some(*slot.get_or_insert_with(|| {
                    let (ix, iz) = at(p);
                    mesh.positions.push([
                        f64::from(ix) * cell,
                        f64::from(ground.height(ix, iz)),
                        f64::from(iz) * cell,
                    ]);
                    mesh.normals
                        .push(ground.normal(ix, iz).to_array().map(f64::from));
                    let mut color = [0.0, 0.0, 0.0, 1.0];
                    for (material, weight) in MATERIALS.iter().zip(ground.weights(ix, iz)) {
                        for (channel, albedo) in color.iter_mut().zip(material.albedo) {
                            *channel += albedo * weight;
                        }
                    }
                    if let Some(surface) = ground.surface(f64::from(ix), f64::from(iz)) {
                        let [r, g, b] = linear(surface.color());
                        color = [r, g, b, 1.0];
                    }
                    mesh.colors.push(color);
                    mesh.positions.len() as u32 - 1
                }))
            });
            if let (Some(a), Some(b), Some(c), Some(d)) = (a, b, c, d) {
                corners.extend([a, c, b, b, c, d].map(|i| without_uv(Corner::all(i))));
            }
        }
    }
    if corners.is_empty() {
        return None;
    }
    mesh.parts.push(Part {
        material: Some(0),
        corners,
        ..Part::default()
    });
    Some(mesh)
}

fn shift(texture: &mut Option<TextureRef>, images: usize) {
    if let Some(texture) = texture {
        texture.image += images;
    }
}

/// Appends the meshes, materials and images of `model` and returns its nodes and roots, with mesh
/// indices into `scene`.
fn append(scene: &mut Scene, mut model: Scene) -> (Vec<Node>, Vec<usize>) {
    let (meshes, materials, images) = (
        scene.meshes.len(),
        scene.materials.len(),
        scene.images.len(),
    );
    for material in &mut model.materials {
        for texture in [
            &mut material.base_color_texture,
            &mut material.metallic_roughness_texture,
            &mut material.normal_texture,
            &mut material.occlusion_texture,
            &mut material.emissive_texture,
            &mut material.clearcoat_texture,
            &mut material.clearcoat_roughness_texture,
            &mut material.sheen_color_texture,
            &mut material.sheen_roughness_texture,
        ] {
            shift(texture, images);
        }
    }
    for part in model.meshes.iter_mut().flat_map(|m| &mut m.parts) {
        part.material = part.material.map(|m| m + materials);
    }
    for node in &mut model.nodes {
        node.mesh = node.mesh.map(|m| m + meshes);
    }
    scene.meshes.append(&mut model.meshes);
    scene.materials.append(&mut model.materials);
    scene.images.append(&mut model.images);
    (model.nodes, model.roots)
}

fn build(document: &Document, ground: &Ground) -> Result<(Scene, u32), EncodeError> {
    let stride = stride(ground.cells);
    let quads = ground.cells.map(|c| c.div_ceil(stride));
    let mut scene = Scene {
        materials: vec![Material {
            name: "ground".to_owned(),
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.95,
            ..Material::default()
        }],
        ..Scene::default()
    };
    for bz in 0..quads[1].div_ceil(BLOCK) {
        for bx in 0..quads[0].div_ceil(BLOCK) {
            let offset = [bx * BLOCK, bz * BLOCK];
            let origin = [0, 1].map(|a| ground.first[a] + (offset[a] * stride) as i32);
            let size = [0, 1].map(|a| BLOCK.min(quads[a] - offset[a]));
            if let Some(mesh) = block(ground, origin, size, stride as i32) {
                scene.roots.push(scene.nodes.len());
                scene.nodes.push(Node {
                    name: format!("terrain_{bx}_{bz}"),
                    mesh: Some(scene.meshes.len()),
                    ..Node::default()
                });
                scene.meshes.push(mesh);
            }
        }
    }

    let (min, max) = scene::area(ground, ground.cells);
    let Contents { instances, models } = scene::contents(document, min, max)?;
    let limits = scene::limits();
    let mut loaded = BTreeMap::new();
    for (id, model) in &models {
        let model = gltf::read(&model.glb, &limits, &mut no_external)?;
        loaded.insert(id.as_str(), append(&mut scene, model));
    }
    for instance in instances {
        let Some((nodes, roots)) = loaded.get(instance.asset.as_str()) else {
            continue;
        };
        // Every instance has its own copy of the model's nodes under one that places it.
        let base = scene.nodes.len();
        scene.nodes.extend(nodes.iter().map(|node| Node {
            children: node.children.iter().map(|c| c + base).collect(),
            ..node.clone()
        }));
        let turn = DQuat::from_rotation_y(instance.yaw.to_radians());
        let tilt = instance.up.map_or(DQuat::IDENTITY, |up| {
            DQuat::from_rotation_arc(DVec3::Y, DVec3::from(up).normalize())
        });
        let trs = Trs {
            translation: instance.position,
            rotation: (tilt * turn).to_array(),
            scale: instance.scale,
        };
        scene.roots.push(scene.nodes.len());
        scene.nodes.push(Node {
            name: instance.name,
            transform: trs.matrix(),
            trs: Some(trs),
            children: roots.iter().map(|r| r + base).collect(),
            ..Node::default()
        });
    }
    Ok((scene, stride))
}

pub(crate) fn export<E: std::error::Error + 'static>(
    document: &Document,
    ground: &Ground,
    out: &mut Output<E>,
) -> Result<(), ExportError<E>> {
    if u64::from(ground.cells[0]) * u64::from(ground.cells[1]) > 64 * MAX_VERTICES {
        return Err(ExportError::TooLarge("one GLB file cannot hold this area"));
    }
    let (scene, stride) = build(document, ground)?;
    let bytes = gltf::write_glb(&scene, &scene::limits()).map_err(EncodeError::from)?;
    out.file("map.glb", &bytes)?;
    if stride > 1 {
        out.report.notes.push(format!(
            "The ground was simplified to one vertex every {stride} samples."
        ));
    }
    Ok(())
}
