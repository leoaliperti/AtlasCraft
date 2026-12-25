//! A Landscape heightmap and weightmaps, and a manifest for the Unreal importer script.
//!
//! Images have one pixel per Landscape vertex: columns go east (Unreal +X), rows go south
//! (Unreal +Y). The height of pixel value `v` is `location.z + (v - 32768) * scale.z / 128`
//! centimetres.

use atlascraft_core::{Document, Surface};
use serde::Serialize;

use crate::game::{self, Convention, Game, Xyz};
use crate::ground::{Ground, MATERIALS, SEA_SURFACE, linear, weight_bytes};
use crate::scene::{self, Collision, Contents};
use crate::{EncodeError, ExportError, Output};

const IMPORTER: &str = include_str!("../importers/import_atlascraft.py");
const README: &str = include_str!("../importers/unreal_readme.txt");
/// The kinds of Landscape component: (quads per component side, sections per side, quads per
/// section side).
const COMPONENTS: [(u32, u32, u32); 3] = [(63, 1, 63), (126, 2, 63), (254, 2, 127)];
/// Most components along one side.
const MAX_COMPONENTS: u32 = 32;

/// The size of a Landscape that holds a number of map cells.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    sections: u32,
    section_quads: u32,
    components: [u32; 2],
    /// Vertices along X and Y.
    size: [u32; 2],
    /// Map cells per Landscape quad along X and Y: 1 unless the map is larger than the largest
    /// Landscape.
    step: [f64; 2],
}

fn layout(cells: [u32; 2]) -> Layout {
    let longest = cells[0].max(cells[1]);
    let [.., largest] = COMPONENTS;
    let (quads, sections, section_quads) = COMPONENTS
        .into_iter()
        .find(|(quads, ..)| longest.div_ceil(*quads) <= MAX_COMPONENTS)
        .unwrap_or(largest);
    let components = cells.map(|c| c.div_ceil(quads).clamp(1, MAX_COMPONENTS));
    let total = components.map(|c| c * quads);
    Layout {
        sections,
        section_quads,
        components,
        size: total.map(|t| t + 1),
        step: [0, 1].map(|a| (f64::from(cells[a]) / f64::from(total[a])).max(1.0)),
    }
}

#[derive(Serialize)]
struct Manifest {
    format: &'static str,
    version: u32,
    engine: &'static str,
    sea_level_cm: f64,
    landscape: Landscape,
    assets: Vec<ModelEntry>,
    instances: Vec<Placement>,
    #[serde(flatten)]
    game: Game,
}

#[derive(Serialize)]
struct Landscape {
    heightmap_png: &'static str,
    heightmap_r16: &'static str,
    size_x: u32,
    size_y: u32,
    components_x: u32,
    components_y: u32,
    /// Along one side: 1 or 2.
    sections_per_component: u32,
    quads_per_section: u32,
    /// World position of vertex (0, 0), in centimetres.
    location: Xyz,
    scale: Xyz,
    layers: Vec<Layer>,
}

#[derive(Serialize)]
struct Layer {
    name: &'static str,
    /// Linear RGB.
    color: [f32; 3],
    weightmap: String,
}

/// What is solid of a model.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Solidity {
    None,
    /// The model's own triangles.
    Mesh,
    /// A box in the model's space.
    Box {
        min: Xyz,
        max: Xyz,
    },
}

impl From<Collision> for Solidity {
    fn from(collision: Collision) -> Self {
        match collision {
            Collision::None => Self::None,
            Collision::Mesh => Self::Mesh,
            Collision::Box { low, high } => Self::Box {
                min: position(low),
                max: position(high),
            },
        }
    }
}

/// A model and the box it must have once Unreal has imported it, in centimetres.
#[derive(Serialize)]
struct ModelEntry {
    id: String,
    file: String,
    min: Xyz,
    max: Xyz,
    collision: Solidity,
}

#[derive(Serialize)]
struct Placement {
    name: String,
    asset: String,
    location: Xyz,
    yaw: f64,
    scale: Xyz,
    /// For instances tilted with the ground: where their up points.
    #[serde(skip_serializing_if = "Option::is_none")]
    up: Option<Xyz>,
}

/// Centimetres, and actors that look along their +X.
const CONVENTION: Convention = Convention {
    position,
    unit: 100.0,
    heading: |yaw| 90.0 - yaw,
};

/// AtlasCraft `(x, y, z)` in metres as an Unreal position in centimetres.
fn position([x, y, z]: [f64; 3]) -> Xyz {
    [x * 100.0, z * 100.0, y * 100.0].into()
}

fn png(size: [u32; 2], depth: png::BitDepth, data: &[u8]) -> Result<Vec<u8>, EncodeError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size[0], size[1]);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(depth);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(data)?;
    writer.finish()?;
    Ok(bytes)
}

pub(crate) fn export<E: std::error::Error + 'static>(
    document: &Document,
    ground: &Ground,
    out: &mut Output<E>,
) -> Result<(), ExportError<E>> {
    let layout = layout(ground.cells);
    let [width, height] = layout.size;
    let (floor, top) = (f64::from(ground.floor), f64::from(ground.top));
    let middle = (floor + top) / 2.0;
    let half = ((top - floor) / 2.0).max(1.0);
    let first = ground.first.map(f64::from);
    // The position in sample units of every pixel, row by row.
    let pixels = || {
        (0..height).flat_map(move |row| {
            (0..width).map(move |column| {
                (
                    first[0] + f64::from(column) * layout.step[0],
                    first[1] + f64::from(row) * layout.step[1],
                )
            })
        })
    };
    let values: Vec<u16> = pixels()
        .map(|(u, v)| {
            let height = f64::from(ground.height_between(u, v));
            (32768.0 + (height - middle) / half * 32767.0)
                .round()
                .clamp(0.0, f64::from(u16::MAX)) as u16
        })
        .collect();
    let big: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
    let image = png(layout.size, png::BitDepth::Sixteen, &big)?;
    out.file("terrain/height.png", &image)?;
    let little: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    out.file("terrain/height.r16", &little)?;

    // The natural materials, then a layer for each painted surface that is not one of them.
    let mut kinds: Vec<_> = MATERIALS.iter().map(|m| (m.name, m.albedo)).collect();
    for surface in document.surfaces().used() {
        if kinds.iter().all(|(name, _)| *name != surface.name()) {
            kinds.push((surface.name(), linear(surface.color())));
        }
    }
    let weights: Vec<([u8; 3], Option<Surface>)> = pixels()
        .map(|(u, v)| {
            let natural = weight_bytes(ground.weights_between(u, v));
            (natural, ground.surface(u, v))
        })
        .collect();
    let mut layers = Vec::new();
    for (index, (name, color)) in kinds.into_iter().enumerate() {
        let channel: Vec<u8> = weights
            .iter()
            .map(|(natural, painted)| match painted {
                Some(surface) => u8::MAX * u8::from(surface.name() == name),
                None => natural.get(index).copied().unwrap_or(0),
            })
            .collect();
        let weightmap = format!("terrain/weight_{name}.png");
        let image = png(layout.size, png::BitDepth::Eight, &channel)?;
        out.file(&weightmap, &image)?;
        layers.push(Layer {
            name,
            color,
            weightmap,
        });
    }

    let cell = ground.cell_size();
    let quad = layout.step.map(|s| s * cell);
    let min = first.map(|i| i * cell);
    let max = [
        min[0] + f64::from(width - 1) * quad[0],
        min[1] + f64::from(height - 1) * quad[1],
    ];
    let Contents { instances, models } = scene::contents(document, min, max)?;
    let mut assets = Vec::new();
    for (id, model) in &models {
        let file = format!("models/{id}.glb");
        out.file(&file, &model.glb)?;
        assets.push(ModelEntry {
            id: id.clone(),
            file,
            min: position(model.low),
            max: position(model.high),
            collision: model.collision.into(),
        });
    }
    let instances = instances
        .into_iter()
        .map(|i| Placement {
            name: i.name,
            asset: i.asset,
            location: position(i.position),
            yaw: (-i.yaw).rem_euclid(360.0),
            // The model's y axis is up, which is Unreal's z.
            scale: [i.scale[0], i.scale[2], i.scale[1]].into(),
            up: i.up.map(|[x, y, z]| [x, z, y].into()),
        })
        .collect();
    let (game, grid) = game::collect(document, &CONVENTION);
    if let Some(grid) = grid {
        out.file(game::GRID, &grid)?;
    }
    out.json(
        "manifest.json",
        &Manifest {
            format: "atlascraft-export",
            version: 3,
            engine: "unreal",
            sea_level_cm: f64::from(SEA_SURFACE) * 100.0,
            landscape: Landscape {
                heightmap_png: "terrain/height.png",
                heightmap_r16: "terrain/height.r16",
                size_x: width,
                size_y: height,
                components_x: layout.components[0],
                components_y: layout.components[1],
                sections_per_component: layout.sections,
                quads_per_section: layout.section_quads,
                location: position([min[0], middle, min[1]]),
                // At scale 100 one heightmap unit is 1/128 cm.
                scale: [
                    quad[0] * 100.0,
                    quad[1] * 100.0,
                    half * 100.0 * 128.0 / 32767.0,
                ]
                .into(),
                layers,
            },
            assets,
            instances,
            game,
        },
    )?;
    out.file("import_atlascraft.py", IMPORTER.as_bytes())?;
    out.file("README.txt", README.as_bytes())?;
    if layout.step != [1.0, 1.0] {
        out.report.notes.push(format!(
            "The map is larger than the largest Landscape: heights were resampled to {} x {} m \
             per quad.",
            quad[0], quad[1]
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landscapes_hold_the_map_and_have_valid_sizes() {
        for cells in [[1, 1], [64, 900], [4033, 2], [5000, 5000], [20_000, 300]] {
            let found = layout(cells);
            for (axis, &cells) in cells.iter().enumerate() {
                let quads = found.components[axis] * found.sections * found.section_quads;
                assert_eq!(found.size[axis], quads + 1);
                assert!(found.components[axis] <= MAX_COMPONENTS);
                assert!(f64::from(quads) * found.step[axis] >= f64::from(cells));
            }
        }
        assert_eq!(layout([5000, 5000]).step, [1.0, 1.0]);
        assert!(layout([20_000, 300]).step[0] > 2.0);
    }
}
