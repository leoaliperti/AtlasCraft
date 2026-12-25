//! Terrain tiles, splatmaps and a manifest for the Unity importer script.
//!
//! A tile file holds `resolution` rows of `resolution` little-endian `u16`, the southmost row
//! first (lowest Unity Z), each row from west to east: the order of `TerrainData.SetHeights`.
//! Splatmaps have the same order, three bytes (sand, grass, rock) per texel.

use atlascraft_core::Document;
use serde::Serialize;

use crate::game::{self, Convention, Game, Xyz};
use crate::ground::{Ground, MATERIALS, SEA_SURFACE, srgb, weight_bytes};
use crate::scene::{self, Contents};
use crate::{ExportError, Options, Output};

const IMPORTER: &str = include_str!("../importers/AtlasCraftImporter.cs");
const README: &str = include_str!("../importers/unity_readme.txt");
/// Most tiles of one export.
const MAX_TILES: usize = 1024;

#[derive(Serialize)]
struct Manifest {
    format: &'static str,
    version: u32,
    engine: &'static str,
    sea_level: f32,
    height_resolution: u32,
    splat_resolution: u32,
    tile_size: Xyz,
    tiles: Vec<Tile>,
    layers: Vec<Layer>,
    assets: Vec<ModelEntry>,
    instances: Vec<Placement>,
    #[serde(flatten)]
    game: Game,
}

#[derive(Serialize)]
struct Tile {
    name: String,
    height: String,
    splat: String,
    position: Xyz,
}

#[derive(Serialize)]
struct Layer {
    name: &'static str,
    r: u8,
    g: u8,
    b: u8,
}

/// A model and the box it must have once Unity has imported it.
#[derive(Serialize)]
struct ModelEntry {
    id: String,
    file: String,
    min: Xyz,
    max: Xyz,
}

#[derive(Serialize)]
struct Placement {
    name: String,
    asset: String,
    position: Xyz,
    yaw: f64,
    scale: Xyz,
    /// For instances tilted with the ground: where their up points.
    #[serde(skip_serializing_if = "Option::is_none")]
    up: Option<Xyz>,
}

/// Metres, and objects that look along their +Z.
const CONVENTION: Convention = Convention {
    position: |[x, y, z]| [x, y, -z].into(),
    unit: 1.0,
    heading: |yaw| 180.0 - yaw,
};

/// Cells along one side of a tile: the power of two that holds the map, at most as asked.
fn tile_cells(ground: &Ground, tile_size: u32) -> Option<u32> {
    let largest = tile_size.checked_sub(1)?;
    if !largest.is_power_of_two() || !(32..=4096).contains(&largest) {
        return None;
    }
    let needed = ground.cells[0].max(ground.cells[1]).max(32);
    Some(needed.checked_next_power_of_two()?.min(largest))
}

/// Whether any sample of the tile, its edges included, was painted.
fn has_ground(ground: &Ground, [x0, z0]: [i32; 2], cells: i32) -> bool {
    (z0..=z0 + cells).any(|z| (x0..=x0 + cells).any(|x| ground.painted(x, z)))
}

pub(crate) fn export<E: std::error::Error + 'static>(
    document: &Document,
    ground: &Ground,
    options: Options,
    out: &mut Output<E>,
) -> Result<(), ExportError<E>> {
    let cells = tile_cells(ground, options.tile_size).ok_or(ExportError::TileSize)?;
    let count = ground.cells.map(|c| c.div_ceil(cells));
    if u64::from(count[0]) * u64::from(count[1]) > 16 * MAX_TILES as u64 {
        return Err(ExportError::TooLarge("use a larger tile_size"));
    }
    let side = cells as i32;
    let tiles: Vec<([u32; 2], [i32; 2])> = (0..count[1])
        .flat_map(|z| (0..count[0]).map(move |x| [x, z]))
        .map(|tile| {
            let origin = [0, 1].map(|a| ground.first[a] + tile[a] as i32 * side);
            (tile, origin)
        })
        .filter(|(_, origin)| has_ground(ground, *origin, side))
        .collect();
    if tiles.len() > MAX_TILES {
        return Err(ExportError::TooLarge("use a larger tile_size"));
    }

    let cell = ground.cell_size();
    let range = f64::from((ground.top - ground.floor).max(1.0));
    let floor = f64::from(ground.floor);
    let quantize = |height: f32| {
        ((f64::from(height) - floor) / range * f64::from(u16::MAX))
            .round()
            .clamp(0.0, f64::from(u16::MAX)) as u16
    };
    let mut entries = Vec::new();
    for ([tx, tz], [x0, z0]) in tiles {
        let name = format!("tile_{tx}_{tz}");
        let height = format!("terrain/{name}.raw");
        // Unity Z is AtlasCraft -Z, so its first row is the last one here.
        let bytes: Vec<u8> = (0..=side)
            .rev()
            .flat_map(|z| (0..=side).map(move |x| (x0 + x, z0 + z)))
            .flat_map(|(x, z)| quantize(ground.height(x, z)).to_le_bytes())
            .collect();
        out.file(&height, &bytes)?;
        // Unity puts the first and last texel of a splatmap on the edges of the tile.
        let step = f64::from(cells) / f64::from(cells - 1);
        let splat = format!("terrain/{name}_splat.raw");
        let bytes: Vec<u8> = (0..cells)
            .rev()
            .flat_map(|z| (0..cells).map(move |x| (x, z)))
            .flat_map(|(x, z)| {
                let u = f64::from(x0) + f64::from(x) * step;
                let v = f64::from(z0) + f64::from(z) * step;
                weight_bytes(ground.weights_between(u, v))
            })
            .collect();
        out.file(&splat, &bytes)?;
        entries.push(Tile {
            name,
            height,
            splat,
            position: [f64::from(x0) * cell, floor, -(f64::from(z0 + side) * cell)].into(),
        });
    }

    let (min, max) = scene::area(ground, count.map(|c| c * cells));
    let Contents { instances, models } = scene::contents(document, min, max)?;
    let mut assets = Vec::new();
    for (id, model) in &models {
        let file = format!("models/{id}.glb");
        out.file(&file, &model.glb)?;
        let (low, high) = (model.low, model.high);
        assets.push(ModelEntry {
            id: id.clone(),
            file,
            // glTFast negates X.
            min: [-high[0], low[1], low[2]].into(),
            max: [-low[0], high[1], high[2]].into(),
        });
    }
    let instances = instances
        .into_iter()
        .map(|i| Placement {
            name: i.name,
            asset: i.asset,
            position: [i.position[0], i.position[1], -i.position[2]].into(),
            yaw: (180.0 - i.yaw).rem_euclid(360.0),
            scale: i.scale.into(),
            up: i.up.map(|[x, y, z]| [x, y, -z].into()),
        })
        .collect();
    let layers = MATERIALS
        .iter()
        .map(|m| {
            let [r, g, b] = srgb(m.albedo);
            Layer {
                name: m.name,
                r,
                g,
                b,
            }
        })
        .collect();
    let (game, grid) = game::collect(document, &CONVENTION);
    if let Some(grid) = grid {
        out.file(game::GRID, &grid)?;
        out.report.notes.push(format!(
            "The Unity terrain does not show the painted surfaces; they are in {}.",
            game::GRID
        ));
    }
    out.json(
        "manifest.json",
        &Manifest {
            format: "atlascraft-export",
            version: 1,
            engine: "unity",
            sea_level: SEA_SURFACE,
            height_resolution: cells + 1,
            splat_resolution: cells,
            tile_size: [f64::from(cells) * cell, range, f64::from(cells) * cell].into(),
            tiles: entries,
            layers,
            assets,
            instances,
            game,
        },
    )?;
    out.file("Editor/AtlasCraftImporter.cs", IMPORTER.as_bytes())?;
    out.file("README.txt", README.as_bytes())?;
    out.report.notes.push(
        "Importing GLB files in Unity needs the glTFast package (com.unity.cloud.gltfast)."
            .to_owned(),
    );
    Ok(())
}
