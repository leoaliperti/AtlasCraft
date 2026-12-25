//! Turns one chunk of the terrain into triangles.

use atlascraft_core::surface::{Surface, Surfaces};
use atlascraft_core::{ChunkKey, Terrain, terrain};
use glam::Vec3;

/// Cells along one side of a chunk.
const CELLS: i32 = terrain::CHUNK_SAMPLES;
/// Samples read for a chunk: its own, one row before and two after, for normals and edges.
const WINDOW: i32 = CELLS + 3;
/// Edges no higher than this end under water, where the side of the map needs no wall.
const SHORE_HEIGHT: f32 = 0.5;
/// How far below sea level (or below the edge itself, if lower) the sides of the map reach.
const SKIRT_DEPTH: f32 = 8.0;

/// One corner of a triangle.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Linear colour of the surface painted here and how much of it shows, premultiplied so that
    /// it fades out evenly towards ground that is not painted.
    pub paint: [f32; 4],
}

fn paint_of(surface: Option<Surface>) -> [f32; 4] {
    surface.map_or([0.0; 4], |surface| {
        let [r, g, b] = surface.color().map(|c| (f32::from(c) / 255.0).powf(2.2));
        [r, g, b, 1.0]
    })
}

/// The triangles of one chunk and the box around them.
#[derive(Debug)]
pub struct ChunkMesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub min: Vec3,
    pub max: Vec3,
}

/// Two triangles for every cell whose lowest corner is in the chunk, and a wall under every
/// cell edge above the shore that borders nothing. `None` when the chunk draws no cell.
pub fn chunk_mesh(
    terrain: &Terrain,
    surfaces: &Surfaces,
    (key_x, key_z): ChunkKey,
) -> Option<ChunkMesh> {
    let size = terrain.cell_size();
    let (base_x, base_z) = (key_x.checked_mul(CELLS)?, key_z.checked_mul(CELLS)?);
    let heights: Vec<Option<f32>> = (0..WINDOW)
        .flat_map(|z| (0..WINDOW).map(move |x| (x, z)))
        .map(|(x, z)| terrain.sample(base_x + x - 1, base_z + z - 1))
        .collect();
    // Coordinates below are relative to the first sample of the chunk.
    let sample = |x: i32, z: i32| -> Option<f32> {
        if !(-1..=CELLS + 1).contains(&x) || !(-1..=CELLS + 1).contains(&z) {
            return None;
        }
        *heights.get(((z + 1) * WINDOW + x + 1) as usize)?
    };
    let corners = |x: i32, z: i32| {
        Some([
            sample(x, z)?,
            sample(x + 1, z)?,
            sample(x, z + 1)?,
            sample(x + 1, z + 1)?,
        ])
    };
    let position = |x: i32, z: i32, height: f32| {
        [
            (base_x + x) as f32 * size,
            height,
            (base_z + z) as f32 * size,
        ]
    };

    let mut vertices: Vec<Vertex> = Vec::new();
    let mut indices = Vec::new();
    let mut shared = vec![None; ((CELLS + 1) * (CELLS + 1)) as usize];
    for z in 0..CELLS {
        for x in 0..CELLS {
            let Some([h00, h10, h01, h11]) = corners(x, z) else {
                continue;
            };
            let quad = [(0, 0, h00), (1, 0, h10), (0, 1, h01), (1, 1, h11)];
            let [a, b, c, d] = quad.map(|(dx, dz, height)| {
                let slot = shared.get_mut(((z + dz) * (CELLS + 1) + x + dx) as usize);
                if let Some(Some(index)) = slot {
                    return *index;
                }
                let index = vertices.len() as u32;
                vertices.push(Vertex {
                    position: position(x + dx, z + dz, height),
                    normal: terrain::normal_from(sample, x + dx, z + dz, size).to_array(),
                    paint: paint_of(surfaces.sample(base_x + x + dx, base_z + z + dz)),
                });
                if let Some(slot) = slot {
                    *slot = Some(index);
                }
                index
            });
            indices.extend([a, c, b, b, c, d]);

            // The neighbour across each edge, the two ends of the edge and the way out.
            let edges = [
                ((-1, 0), (0, 0, h00), (0, 1, h01), Vec3::NEG_X),
                ((1, 0), (1, 1, h11), (1, 0, h10), Vec3::X),
                ((0, -1), (1, 0, h10), (0, 0, h00), Vec3::NEG_Z),
                ((0, 1), (0, 1, h01), (1, 1, h11), Vec3::Z),
            ];
            for ((dx, dz), from, to, out) in edges {
                if from.2.max(to.2) <= SHORE_HEIGHT || corners(x + dx, z + dz).is_some() {
                    continue;
                }
                let bottom = from.2.min(to.2).min(0.0) - SKIRT_DEPTH;
                let first = vertices.len() as u32;
                for (end, height) in [(from, from.2), (to, to.2), (from, bottom), (to, bottom)] {
                    vertices.push(Vertex {
                        position: position(x + end.0, z + end.1, height),
                        normal: out.to_array(),
                        paint: [0.0; 4],
                    });
                }
                indices.extend([0, 1, 2, 2, 1, 3].map(|i| first + i));
            }
        }
    }
    if indices.is_empty() {
        return None;
    }
    let (min, max) = vertices
        .iter()
        .map(|v| Vec3::from(v.position))
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
            (low.min(p), high.max(p))
        });
    Some(ChunkMesh {
        vertices,
        indices,
        min,
        max,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use atlascraft_core::{Command, Document, Mode, Shape, Stroke};

    use super::*;

    /// A plateau painted across the corner where four chunks meet.
    fn island() -> Document {
        let mut document = Document::default();
        let stroke = Stroke {
            mode: Mode::Raise,
            radius: 12.0,
            hardness: 0.5,
            shape: Shape::Circle,
            strength: 1.0,
            points: vec![[0.0, 0.0]],
            height: None,
            continues: false,
        };
        assert!(document.execute(&Command::Stroke(stroke)).is_ok());
        document
    }

    #[test]
    fn chunks_meet_without_seams_or_walls_between_them() {
        let mut document = island();
        let paint = Command::SurfacePaint {
            surface: Surface::Mud,
            points: vec![[0.0, 0.0]],
            radius: 5.0,
        };
        assert!(document.execute(&paint).is_ok());
        let terrain = document.terrain();
        let meshes: Vec<_> = terrain
            .chunks()
            .filter_map(|(key, _)| chunk_mesh(terrain, document.surfaces(), key))
            .collect();
        assert_eq!(meshes.len(), 4);
        let mut surface = BTreeMap::new();
        let mut shared = 0;
        for vertex in meshes.iter().flat_map(|mesh| &mesh.vertices) {
            // Walls have horizontal normals.
            if vertex.normal[1] == 0.0 {
                let [x, _, z] = vertex.position;
                // Never along the chunk borders inside the island.
                assert!(x.hypot(z) > 9.0, "wall inside the island at {x} {z}");
                continue;
            }
            let at = [vertex.position[0] as i32, vertex.position[2] as i32];
            let inside = vertex.position[0].hypot(vertex.position[2]) <= 5.0;
            assert_eq!(vertex.paint[3] == 1.0, inside, "{at:?}");
            if let Some(other) = surface.insert(at, *vertex) {
                assert_eq!(other, *vertex);
                shared += 1;
            }
        }
        assert!(shared > 0);
    }
}
