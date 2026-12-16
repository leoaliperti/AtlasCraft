//! What stands on the ground: objects, their foundations and the water, with their models.

use std::collections::BTreeMap;

use atlascraft_core::{Asset, Document};
use craft_mesh::{AlphaMode, Corner, Limits, Material, Mesh, Part, Scene, gltf};

use crate::EncodeError;
use crate::ground::{Ground, SEA_SURFACE};

/// Asset id of the water surface. Asset ids cannot hold a dash, so no asset has this one.
pub(crate) const WATER: &str = "sea-water";

/// One placed model, in AtlasCraft coordinates.
pub(crate) struct Instance {
    pub(crate) name: String,
    pub(crate) asset: String,
    pub(crate) position: [f64; 3],
    pub(crate) yaw: f64,
    /// Scale along the model's own x, y and z.
    pub(crate) scale: [f64; 3],
}

/// A model file and the box around it, in glTF coordinates.
pub(crate) struct Model {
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
            glb: asset.model().to_vec(),
            low,
            high,
        }
    }

    /// A flat square of side 1 around the origin, facing up.
    fn water() -> Result<Self, EncodeError> {
        let mesh = Mesh {
            name: WATER.to_owned(),
            positions: vec![
                [-0.5, 0.0, -0.5],
                [-0.5, 0.0, 0.5],
                [0.5, 0.0, 0.5],
                [0.5, 0.0, -0.5],
            ],
            normals: vec![[0.0, 1.0, 0.0]; 4],
            parts: vec![Part {
                material: Some(0),
                corners: [0, 1, 2, 0, 2, 3]
                    .map(|i| without_uv(Corner::all(i)))
                    .to_vec(),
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
            glb: gltf::write_glb(&scene, &Limits::default())?,
            low: [-0.5, 0.0, -0.5],
            high: [0.5, 0.0, 0.5],
        })
    }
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
            });
        }
    }
    models.insert(WATER.to_owned(), Model::water()?);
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
