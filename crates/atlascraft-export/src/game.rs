//! What a game needs besides the picture of the map: centre lines of the roads, painted surfaces,
//! the start, the bounds and the zones. Both engine manifests hold it in the same form, with
//! positions in the engine's own coordinates.

use atlascraft_core::road_model::graph::SegmentKind;
use atlascraft_core::{Document, Surface};
use serde::Serialize;

/// Path of the grid of painted surfaces.
pub(crate) const GRID: &str = "terrain/surfaces.r8";

#[derive(Serialize)]
pub(crate) struct Xyz {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
}

impl From<[f64; 3]> for Xyz {
    fn from([x, y, z]: [f64; 3]) -> Self {
        Self { x, y, z }
    }
}

/// How an engine writes positions, lengths and yaws.
pub(crate) struct Convention {
    pub(crate) position: fn([f64; 3]) -> Xyz,
    /// Units in one metre.
    pub(crate) unit: f64,
    /// The yaw of something that looks along its own forward axis, from the map's yaw.
    pub(crate) heading: fn(f64) -> f64,
}

#[derive(Serialize)]
pub(crate) struct Game {
    roads: Vec<Road>,
    #[serde(skip_serializing_if = "Option::is_none")]
    surfaces: Option<Grid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<Start>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bounds: Option<Outline>,
    zones: Vec<Zone>,
}

/// The middle of a road, joined across junctions wherever the road goes straight on.
#[derive(Serialize)]
struct Road {
    /// The lowest id of its segments.
    id: u32,
    kind: &'static str,
    /// From edge to edge of the lanes, without sidewalks.
    width: f64,
    /// Lanes along the line and against it; a path has none.
    lanes_forward: u8,
    lanes_backward: u8,
    /// A loop: the last point is joined to the first, which is not repeated.
    closed: bool,
    length: f64,
    points: Vec<Xyz>,
}

/// One byte per sample: an index into `names`, 0 where nothing is painted. A sample covers the
/// square of one `spacing` around it.
#[derive(Serialize)]
struct Grid {
    file: &'static str,
    /// Samples from west to east.
    columns: u32,
    /// Samples from north to south, the northmost row first.
    rows: u32,
    /// Position of the first sample; its height means nothing.
    first: Xyz,
    spacing: f64,
    names: Vec<&'static str>,
}

#[derive(Serialize)]
struct Start {
    /// On the ground.
    position: Xyz,
    /// Where the engine's forward axis must turn to look along the start.
    yaw: f64,
}

/// Corners on the ground, without repeating the first.
#[derive(Serialize)]
struct Outline {
    points: Vec<Xyz>,
}

#[derive(Serialize)]
struct Zone {
    id: u64,
    name: String,
    points: Vec<Xyz>,
}

/// Collects the data, and the contents of [`GRID`] if anything is painted.
pub(crate) fn collect(document: &Document, to: &Convention) -> (Game, Option<Vec<u8>>) {
    let ground = |[x, z]: [f64; 2]| {
        let height = document.terrain().height_at(x as f32, z as f32);
        (to.position)([x, height.map_or(0.0, f64::from), z])
    };
    let outline = |points: &[[f64; 2]]| points.iter().map(|p| ground(*p)).collect();
    let lines = document.road_lines();
    let roads = lines
        .iter()
        .filter_map(|line| {
            let (kind, lanes) = match line.kind {
                SegmentKind::Road { forward, backward } => ("road", (forward, backward)),
                SegmentKind::Path { .. } => ("path", (0, 0)),
            };
            Some(Road {
                id: line.segments.iter().min()?.0,
                kind,
                width: line.kind.width() * to.unit,
                lanes_forward: lanes.0,
                lanes_backward: lanes.1,
                closed: line.closed,
                length: line.length() * to.unit,
                points: line.points.iter().map(|p| (to.position)(*p)).collect(),
            })
        })
        .collect();
    let places = document.places();
    let (grid, bytes) = match grid(document, to) {
        Some((grid, bytes)) => (Some(grid), Some(bytes)),
        None => (None, None),
    };
    let game = Game {
        roads,
        surfaces: grid,
        start: places.start().map(|start| Start {
            position: ground(start.position),
            yaw: (to.heading)(start.yaw).rem_euclid(360.0),
        }),
        bounds: places.bounds().map(|points| Outline {
            points: outline(points),
        }),
        zones: places
            .zones()
            .map(|zone| Zone {
                id: zone.id,
                name: zone.name.clone(),
                points: outline(&zone.points),
            })
            .collect(),
    };
    (game, bytes)
}

fn grid(document: &Document, to: &Convention) -> Option<(Grid, Vec<u8>)> {
    let surfaces = document.surfaces();
    let ([x0, z0], [x1, z1]) = surfaces.extent()?;
    let cell = f64::from(document.terrain().cell_size());
    let bytes = (z0..=z1)
        .flat_map(|z| (x0..=x1).map(move |x| surfaces.sample(x, z).map_or(0, Surface::code)))
        .collect();
    let mut names = vec![""];
    names.extend(Surface::ALL.map(Surface::name));
    let grid = Grid {
        file: GRID,
        columns: (x1 - x0).unsigned_abs() + 1,
        rows: (z1 - z0).unsigned_abs() + 1,
        first: (to.position)([f64::from(x0) * cell, 0.0, f64::from(z0) * cell]),
        spacing: cell * to.unit,
        names,
    };
    Some((grid, bytes))
}
