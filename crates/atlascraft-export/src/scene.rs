//! What stands on the ground: objects, their foundations, painted instances and the water, with
//! their models.

use std::collections::BTreeMap;

use atlascraft_core::asset::{Category, CollisionRule};
use atlascraft_core::preview::road_color;
use atlascraft_core::road_model::mesh::{Material as RoadPart, Meshes};
use atlascraft_core::water::Quad;
use atlascraft_core::{Asset, ChunkKey, Document, Surface, Surfaces};
use craft_mesh::{AlphaMode, Corner, Limits, Material, Mesh, Part, Scene, gltf};
use glam::DVec3;

use crate::EncodeError;
use crate::ground::{Ground, SEA_SURFACE, linear};

/// Asset ids of the water surfaces. Asset ids cannot hold a dash, so no asset has these.
pub(crate) const WATER: &str = "sea-water";
pub(crate) const INLAND_WATER: &str = "inland-water";

/// The limits for models written and read here: river and lake meshes may be large.
pub(crate) fn limits() -> Limits {
    Limits {
        max_vertices: 8_000_000,
        max_triangles: 4_000_000,
        max_nodes: 1_000_000,
        ..Limits::default()
    }
}

/// One placed model, in AtlasCraft coordinates.
pub(crate) struct Instance {
    pub(crate) name: String,
    pub(crate) asset: String,
    pub(crate) position: [f64; 3],
    pub(crate) yaw: f64,
    /// Scale along the model's own x, y and z.
    pub(crate) scale: [f64; 3],
    /// Where the model's up points, for instances tilted with the ground. The tilt is the
    /// shortest turn from +Y to it, applied after the yaw.
    pub(crate) up: Option<[f64; 3]>,
}

/// What is solid of a model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Collision {
    None,
    /// Its triangles.
    Mesh,
    /// The box around an asset's footprint, as high as the asset, in glTF coordinates.
    Box {
        low: [f64; 3],
        high: [f64; 3],
    },
}

impl Collision {
    fn of(asset: &Asset) -> Self {
        let info = asset.info();
        match info.collision {
            CollisionRule::None => Self::None,
            CollisionRule::Mesh => Self::Mesh,
            CollisionRule::Footprint => {
                let mut low = [f64::MAX, 0.0, f64::MAX];
                let mut high = [f64::MIN, f64::from(info.height), f64::MIN];
                for point in &info.footprint {
                    for (axis, value) in [(0, point[0]), (2, point[1])] {
                        low[axis] = low[axis].min(f64::from(value));
                        high[axis] = high[axis].max(f64::from(value));
                    }
                }
                Self::Box { low, high }
            }
        }
    }
}

/// A model file and the box around it, in glTF coordinates.
pub(crate) struct Model {
    pub(crate) collision: Collision,
    pub(crate) glb: Vec<u8>,
    pub(crate) low: [f64; 3],
    pub(crate) high: [f64; 3],
}

impl Model {
    fn of(asset: &Asset) -> Self {
        let mut low = [f64::MAX; 3];
        let mut high = [f64::MIN; 3];
        for corner in asset.triangles().iter().flat_map(|t| t.corners) {
            for axis in 0..3 {
                low[axis] = low[axis].min(f64::from(corner[axis]));
                high[axis] = high[axis].max(f64::from(corner[axis]));
            }
        }
        Self {
            // Foundations are blocks, and always solid.
            collision: match asset.info().category {
                Category::Foundations => Collision::Mesh,
                _ => Collision::of(asset),
            },
            glb: asset.model().to_vec(),
            low,
            high,
        }
    }

    /// A water surface made of quads, at least one.
    fn water(name: &str, quads: &[Quad]) -> Result<Self, EncodeError> {
        let mut low = [f64::MAX; 3];
        let mut high = [f64::MIN; 3];
        for corner in quads.iter().flatten() {
            for axis in 0..3 {
                low[axis] = low[axis].min(corner[axis]);
                high[axis] = high[axis].max(corner[axis]);
            }
        }
        let mesh = Mesh {
            name: name.to_owned(),
            positions: quads.iter().flatten().copied().collect(),
            normals: vec![[0.0, 1.0, 0.0]; 4 * quads.len()],
            parts: vec![Part {
                material: Some(0),
                corners: (0..quads.len() as u32)
                    .flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| without_uv(Corner::all(4 * q + i))))
                    .collect(),
                ..Part::default()
            }],
            ..Mesh::default()
        };
        let material = Material {
            name: "water".to_owned(),
            base_color: [0.03, 0.15, 0.25, 0.7],
            roughness: 0.15,
            metallic: 0.0,
            alpha_mode: AlphaMode::Blend,
            ..Material::default()
        };
        let scene = Scene::from_meshes(vec![mesh], vec![material]);
        Ok(Self {
            collision: Collision::None,
            glb: gltf::write_glb(&scene, &limits())?,
            low,
            high,
        })
    }
}

/// The name of a part of a road in exported materials.
fn part_name(part: RoadPart) -> &'static str {
    match part {
        RoadPart::Asphalt => "asphalt",
        RoadPart::Footpath => "footpath",
        RoadPart::Marking => "road-marking",
        RoadPart::Sidewalk => "sidewalk",
        RoadPart::Island => "traffic-island",
        RoadPart::Concrete => "bridge-concrete",
        RoadPart::Skirt => "road-side",
    }
}

impl Model {
    /// The roads and bridges of one chunk, with vertices relative to `origin` and one material
    /// per surface.
    fn roads(
        name: &str,
        meshes: &Meshes,
        surfaces: &Surfaces,
        origin: [f64; 3],
    ) -> Result<Self, EncodeError> {
        let mut low = [f64::MAX; 3];
        let mut high = [f64::MIN; 3];
        let mut mesh = Mesh {
            name: name.to_owned(),
            ..Mesh::default()
        };
        let mut materials: Vec<Material> = Vec::new();
        for ((kind, paint), part) in surfaces.over_roads(meshes) {
            let mut corners = Vec::with_capacity(part.indices.len());
            for triangle in part.indices.as_chunks::<3>().0 {
                let [a, b, c] = triangle.map(|i| {
                    part.positions
                        .get(i as usize)
                        .map_or(DVec3::ZERO, |p| DVec3::from(*p) - DVec3::from(origin))
                });
                let normal = (b - a).cross(c - a).normalize_or(DVec3::Y);
                for p in [a, b, c] {
                    for axis in 0..3 {
                        low[axis] = low[axis].min(p[axis]);
                        high[axis] = high[axis].max(p[axis]);
                    }
                    corners.push(without_uv(Corner::all(mesh.positions.len() as u32)));
                    mesh.positions.push(p.to_array());
                    mesh.normals.push(normal.to_array());
                }
            }
            let name = paint.map_or_else(
                || part_name(kind).to_owned(),
                |surface| format!("surface-{}", surface.name()),
            );
            // The same paint may lie on several parts of the road.
            let known = materials.iter().position(|m| m.name == name);
            mesh.parts.push(Part {
                material: Some(known.unwrap_or(materials.len())),
                corners,
                ..Part::default()
            });
            if known.is_some() {
                continue;
            }
            // glTF colours are linear.
            let [r, g, b] = linear(paint.map_or_else(|| road_color(kind), Surface::color));
            materials.push(Material {
                name,
                base_color: [r, g, b, 1.0],
                roughness: 0.9,
                metallic: 0.0,
                ..Material::default()
            });
        }
        let scene = Scene::from_meshes(vec![mesh], materials);
        Ok(Self {
            collision: Collision::Mesh,
            glb: gltf::write_glb(&scene, &limits())?,
            low,
            high,
        })
    }
}

/// The model id of the roads of a chunk.
fn road_id((x, z): ChunkKey) -> String {
    format!("road-network_{x}_{z}")
}

pub(crate) fn without_uv(corner: Corner) -> Corner {
    Corner {
        uv: craft_mesh::NONE,
        ..corner
    }
}

/// The instances on the map and the models they use.
pub(crate) struct Contents {
    pub(crate) instances: Vec<Instance>,
    pub(crate) models: BTreeMap<String, Model>,
}

/// Collects the objects, the foundations that show and a water surface over the area from
/// `min` to `max` (`[x, z]` in metres).
pub(crate) fn contents(
    document: &Document,
    min: [f64; 2],
    max: [f64; 2],
) -> Result<Contents, EncodeError> {
    let mut instances = Vec::new();
    let mut models = BTreeMap::new();
    for placed in document.placements() {
        let object = &placed.object;
        let id = object.asset.id();
        models
            .entry(id.to_owned())
            .or_insert_with(|| Model::of(&object.asset));
        instances.push(Instance {
            name: format!("{id}_{}", object.id),
            asset: id.to_owned(),
            position: [object.position[0], f64::from(placed.y), object.position[1]],
            yaw: object.yaw,
            scale: [1.0; 3],
            up: None,
        });
        if let Some(block) = placed.foundation.filter(|f| f.depth > 0.0) {
            let id = block.asset.id();
            models
                .entry(id.to_owned())
                .or_insert_with(|| Model::of(&block.asset));
            instances.push(Instance {
                name: format!("{id}_{}", object.id),
                asset: id.to_owned(),
                position: [block.centre[0], f64::from(block.top), block.centre[1]],
                yaw: block.yaw,
                scale: [
                    f64::from(block.size[0]),
                    f64::from(block.depth),
                    f64::from(block.size[1]),
                ],
                up: None,
            });
        }
    }
    for (number, painted) in document.instances().enumerate() {
        let asset = &painted.kind.asset;
        let id = asset.id();
        models
            .entry(id.to_owned())
            .or_insert_with(|| Model::of(asset));
        let [x, z] = painted.position;
        instances.push(Instance {
            name: format!("{id}_p{number}"),
            asset: id.to_owned(),
            position: [x, f64::from(painted.y), z],
            yaw: painted.yaw,
            scale: [f64::from(painted.scale); 3],
            up: (painted.up.y < 0.9999).then(|| painted.up.to_array().map(f64::from)),
        });
    }
    let chunk = 128.0 * f64::from(document.terrain().cell_size());
    for (key, meshes) in document.road_chunks() {
        let id = road_id(key);
        let origin = [f64::from(key.0) * chunk, 0.0, f64::from(key.1) * chunk];
        models.insert(
            id.clone(),
            Model::roads(&id, meshes, document.surfaces(), origin)?,
        );
        instances.push(Instance {
            name: id.clone(),
            asset: id,
            position: origin,
            yaw: 0.0,
            scale: [1.0; 3],
            up: None,
        });
    }
    let inland = document.water_quads();
    if !inland.is_empty() {
        models.insert(
            INLAND_WATER.to_owned(),
            Model::water(INLAND_WATER, &inland)?,
        );
        instances.push(Instance {
            name: "rivers_and_lakes".to_owned(),
            asset: INLAND_WATER.to_owned(),
            position: [0.0; 3],
            yaw: 0.0,
            scale: [1.0; 3],
            up: None,
        });
    }
    let square = [[
        [-0.5, 0.0, -0.5],
        [-0.5, 0.0, 0.5],
        [0.5, 0.0, 0.5],
        [0.5, 0.0, -0.5],
    ]];
    models.insert(WATER.to_owned(), Model::water(WATER, &square)?);
    instances.push(Instance {
        name: "sea".to_owned(),
        asset: WATER.to_owned(),
        position: [
            (min[0] + max[0]) / 2.0,
            f64::from(SEA_SURFACE),
            (min[1] + max[1]) / 2.0,
        ],
        yaw: 0.0,
        scale: [max[0] - min[0], 1.0, max[1] - min[1]],
        up: None,
    });
    Ok(Contents { instances, models })
}

/// The ground area `[x, z]` covered by `cells` from the first sample.
pub(crate) fn area(ground: &Ground, cells: [u32; 2]) -> ([f64; 2], [f64; 2]) {
    let cell = ground.cell_size();
    let min = ground.first.map(|i| f64::from(i) * cell);
    let max = [0, 1].map(|a| min[a] + f64::from(cells[a]) * cell);
    (min, max)
}
