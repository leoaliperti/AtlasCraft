//! Placed objects and what they do to the ground.
//!
//! The painted terrain is never written by an object. Each object that changes the ground has a
//! [`Layer`], derived from the painted base; the effective terrain is the base with the layers
//! applied, so moving or deleting an object restores the ground.
//!
//! Yaw turns around +Y in degrees. At 0 the front of a model faces +Z, at 90 it faces +X.

use std::sync::Arc;

use crate::asset::{Asset, CollisionRule, TerrainRule};
use crate::terrain::{CHUNK_SAMPLES, Chunk, ChunkKey, Terrain, locate};

/// Most objects on a map.
pub const MAX_OBJECTS: usize = 10_000;
/// Most terrain samples all object footprints and their slopes may cover together, which bounds
/// the time an edit or loading a project takes.
pub const MAX_COVERED_SAMPLES: u64 = 50_000_000;
/// Widest slope between the changed ground and the painted one, in metres.
const MAX_MARGIN: f32 = 8.0;

/// One object on the map.
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub id: u64,
    pub asset: Arc<Asset>,
    /// The foundation asset that fills the gap under the object.
    pub foundation: Option<Arc<Asset>>,
    /// World position `[x, z]` of the origin, in metres.
    pub position: [f64; 2],
    /// Degrees, `0..360`.
    pub yaw: f64,
    /// Whether the object may change the ground.
    pub adapt_terrain: bool,
    /// The brush preset that painted it, if one did; the scatter eraser removes only those.
    pub preset: Option<String>,
}

/// The block under an object: the unit block of a foundation asset scaled by
/// `(size[0], depth, size[1])`, turned by `yaw` and moved to `(centre[0], top, centre[1])`.
#[derive(Clone, Debug, PartialEq)]
pub struct Foundation {
    pub asset: Arc<Asset>,
    /// World `[x, z]` of the centre of the footprint's bounding box.
    pub centre: [f64; 2],
    /// Width and length of that box, along the object's own x and z.
    pub size: [f32; 2],
    pub yaw: f64,
    /// Height of the object's base.
    pub top: f32,
    /// How far the block reaches below `top`; 0 on level ground.
    pub depth: f32,
}

/// An object with the heights that follow from the ground.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub object: Object,
    /// Height of the object's origin.
    pub y: f32,
    pub foundation: Option<Foundation>,
}

/// An upright prism something cannot pass through.
#[derive(Clone, Debug, PartialEq)]
pub struct Solid {
    /// World `[x, z]` of the corners.
    pub polygon: Vec<[f32; 2]>,
    pub bottom: f32,
    pub top: f32,
}

/// Turns a point of the object's own ground plane into world coordinates.
pub fn to_world(position: [f64; 2], yaw: f64, local: [f32; 2]) -> [f64; 2] {
    let (sin, cos) = yaw.to_radians().sin_cos();
    let [x, z] = local.map(f64::from);
    [
        position[0] + x * cos + z * sin,
        position[1] - x * sin + z * cos,
    ]
}

/// Lowest and highest corner of the footprint in the object's own coordinates.
fn local_box(points: &[[f32; 2]]) -> ([f32; 2], [f32; 2]) {
    points
        .iter()
        .fold(([f32::MAX; 2], [f32::MIN; 2]), |(low, high), p| {
            (
                [low[0].min(p[0]), low[1].min(p[1])],
                [high[0].max(p[0]), high[1].max(p[1])],
            )
        })
}

impl Object {
    /// The footprint in world coordinates.
    pub fn footprint(&self) -> Vec<[f64; 2]> {
        self.asset
            .info()
            .footprint
            .iter()
            .map(|&p| to_world(self.position, self.yaw, p))
            .collect()
    }

    /// The footprint's bounding box in the object's own directions, in world coordinates.
    fn base_box(&self) -> Vec<[f64; 2]> {
        let (low, high) = local_box(&self.asset.info().footprint);
        [low, [high[0], low[1]], high, [low[0], high[1]]]
            .into_iter()
            .map(|p| to_world(self.position, self.yaw, p))
            .collect()
    }
}

/// Distance from `p` to a polygon, 0 inside it.
pub(crate) fn distance(polygon: &[[f64; 2]], p: [f64; 2]) -> f64 {
    let mut inside = false;
    let mut nearest = f64::MAX;
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon.get((i + 1) % polygon.len()).copied().unwrap_or(a);
        let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let length = ab[0] * ab[0] + ab[1] * ab[1];
        let t = if length > 0.0 {
            ((ap[0] * ab[0] + ap[1] * ab[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        nearest = nearest.min((ap[0] - ab[0] * t).hypot(ap[1] - ab[1] * t));
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + ab[0] * (p[1] - a[1]) / ab[1] {
            inside = !inside;
        }
    }
    if inside { 0.0 } else { nearest }
}

/// A rectangle of samples, both corners included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rect {
    low: [i32; 2],
    high: [i32; 2],
}

impl Rect {
    fn around(polygon: &[[f64; 2]], margin: f64, cell: f64) -> Self {
        let mut low = [f64::MAX; 2];
        let mut high = [f64::MIN; 2];
        for p in polygon {
            for axis in 0..2 {
                low[axis] = low[axis].min(p[axis]);
                high[axis] = high[axis].max(p[axis]);
            }
        }
        Self {
            low: low.map(|v| ((v - margin) / cell).floor() as i32),
            high: high.map(|v| ((v + margin) / cell).ceil() as i32),
        }
    }

    pub(crate) fn samples(&self) -> u64 {
        let side = |axis: usize| (self.high[axis] - self.low[axis]).max(0) as u64 + 1;
        side(0) * side(1)
    }

    fn each(self) -> impl Iterator<Item = (i32, i32)> {
        (self.low[1]..=self.high[1])
            .flat_map(move |z| (self.low[0]..=self.high[0]).map(move |x| (x, z)))
    }

    /// The chunks holding its samples.
    pub(crate) fn chunks(self) -> impl Iterator<Item = ChunkKey> {
        let low = self.low.map(|v| v.div_euclid(CHUNK_SAMPLES));
        let high = self.high.map(|v| v.div_euclid(CHUNK_SAMPLES));
        (low[1]..=high[1]).flat_map(move |z| (low[0]..=high[0]).map(move |x| (x, z)))
    }

    fn clipped(self, (cx, cz): ChunkKey) -> Self {
        let first = [cx * CHUNK_SAMPLES, cz * CHUNK_SAMPLES];
        Self {
            low: [0, 1].map(|a| self.low[a].max(first[a])),
            high: [0, 1].map(|a| self.high[a].min(first[a] + CHUNK_SAMPLES - 1)),
        }
    }

    fn overlaps(&self, key: ChunkKey) -> bool {
        let part = self.clipped(key);
        part.low[0] <= part.high[0] && part.low[1] <= part.high[1]
    }
}

/// The change one object makes to the ground.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layer {
    polygon: Vec<[f64; 2]>,
    pub(crate) rect: Rect,
    level: f32,
    /// Lower the ground where it is higher than the level, but never raise it.
    cut_only: bool,
    /// Samples this close to the polygon get the full change, so that every cell touching the
    /// footprint is level.
    core: f64,
    margin: f64,
}

impl Layer {
    /// Part of the change that applies at a world position.
    fn weight(&self, p: [f64; 2]) -> f32 {
        let beyond = distance(&self.polygon, p) - self.core;
        if beyond <= 0.0 {
            1.0
        } else if beyond >= self.margin {
            0.0
        } else {
            let t = (beyond / self.margin) as f32;
            1.0 - t * t * (3.0 - 2.0 * t)
        }
    }

    fn apply(&self, height: f32, weight: f32) -> f32 {
        let target = match self.cut_only {
            true => self.level.min(height),
            false => self.level,
        };
        height + (target - height) * weight
    }
}

/// What the painted ground decides for one object.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Site {
    /// The samples this was computed from.
    pub(crate) reads: Rect,
    /// Height of the origin, or `None` to rest on the effective ground.
    y: Option<f32>,
    depth: f32,
    pub(crate) layer: Option<Layer>,
}

/// Samples an object can make the editor visit, whatever the ground under it.
pub(crate) fn cost(cell_size: f32, object: &Object) -> u64 {
    let cell = f64::from(cell_size);
    let margin = f64::from(MAX_MARGIN).max(2.0 * cell) + cell * std::f64::consts::SQRT_2;
    Rect::around(&object.base_box(), margin, cell).samples()
}

impl Site {
    /// Whether the object's height is that of the ground under it.
    pub(crate) fn rests(&self) -> bool {
        self.y.is_none()
    }

    pub(crate) fn placed(&self, object: &Object, effective: &Terrain) -> Placed {
        let y = self.y.unwrap_or_else(|| {
            effective
                .height_at(object.position[0] as f32, object.position[1] as f32)
                .unwrap_or(0.0)
        });
        let foundation = object.foundation.clone().map(|asset| {
            let (low, high) = local_box(&object.asset.info().footprint);
            let centre = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0];
            Foundation {
                asset,
                centre: to_world(object.position, object.yaw, centre),
                size: [high[0] - low[0], high[1] - low[1]],
                yaw: object.yaw,
                top: y,
                depth: self.depth,
            }
        });
        Placed {
            object: object.clone(),
            y,
            foundation,
        }
    }
}

/// Works out an object's heights and layer from the painted ground.
///
/// Void samples stay void: an object never turns sea into land. Under an object, void counts as
/// the sea surface at height 0 where there is no painted ground at all, and for the depth of a
/// foundation.
pub(crate) fn site(base: &Terrain, object: &Object) -> Site {
    let cell = f64::from(base.cell_size());
    let info = object.asset.info();
    let rule = info.terrain;
    // A foundation block spans the footprint's box, so the ground is read and cut under all of it.
    let polygon = match rule {
        TerrainRule::Foundation => object.base_box(),
        _ => object.footprint(),
    };
    let core = cell * std::f64::consts::SQRT_2;
    let reads = Rect::around(&polygon, core, cell);
    let embedded = rule == TerrainRule::Embed;
    let mut site = Site {
        reads,
        y: None,
        depth: 0.0,
        layer: None,
    };
    if rule == TerrainRule::None || (!object.adapt_terrain && rule == TerrainRule::Adapt) {
        return site;
    }
    let at = |(x, z): (i32, i32)| [f64::from(x) * cell, f64::from(z) * cell];
    let (mut sum, mut count) = (0.0f64, 0u32);
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for (x, z) in reads.each() {
        if distance(&polygon, at((x, z))) > core {
            continue;
        }
        let height = base.sample(x, z);
        if let Some(height) = height {
            sum += f64::from(height);
            count += 1;
            high = high.max(height);
        }
        low = low.min(height.unwrap_or(0.0));
    }
    let mean = if count > 0 {
        (sum / f64::from(count)) as f32
    } else {
        0.0
    };
    let low = low.min(mean);
    let high = high.max(mean);
    let flatten = object.adapt_terrain && !embedded;
    let level = match rule {
        // Without changes to the ground the base goes on top of the highest point under it.
        TerrainRule::Foundation if !object.adapt_terrain => high,
        _ => mean,
    };
    site.y = Some(if embedded {
        level - info.embed_depth
    } else {
        level
    });
    if rule == TerrainRule::Foundation {
        site.depth = level - low;
    }
    // Embedding changes no heights yet; the hole in the terrain is reserved for it.
    if flatten && count > 0 {
        let cut_only = rule == TerrainRule::Foundation;
        let step = if cut_only {
            high - level
        } else {
            (high - level).max(level - low)
        };
        let margin = f64::from(step.min(MAX_MARGIN)).max(2.0 * cell);
        site.layer = Some(Layer {
            rect: Rect::around(&polygon, core + margin, cell),
            polygon,
            level,
            cut_only,
            core,
            margin,
        });
    }
    site
}

/// The effective version of one chunk: the base with every layer over it. Slopes are applied
/// first and level ground after, so that a neighbour's slope does not tilt a footprint.
pub(crate) fn compose(
    base: &Terrain,
    key: ChunkKey,
    layers: &[&Layer],
    keep: Option<&[bool]>,
) -> Option<Arc<Chunk>> {
    let painted = base.chunk(key)?;
    let cell = f64::from(base.cell_size());
    let mut heights: Option<Chunk> = None;
    let over: Vec<&&Layer> = layers.iter().filter(|l| l.rect.overlaps(key)).collect();
    for full in [false, true] {
        for layer in &over {
            for (x, z) in layer.rect.clipped(key).each() {
                let index = locate(x, z).1;
                if keep.is_some_and(|keep| keep.get(index) == Some(&true)) {
                    continue;
                }
                let Some(height) = heights.as_ref().unwrap_or(painted).get(index) else {
                    continue;
                };
                let weight = layer.weight([f64::from(x) * cell, f64::from(z) * cell]);
                if weight <= 0.0 || (weight >= 1.0) != full {
                    continue;
                }
                let new = layer.apply(height, weight);
                if new != height {
                    heights
                        .get_or_insert_with(|| (**painted).clone())
                        .set(index, Some(new));
                }
            }
        }
    }
    Some(heights.map_or_else(|| Arc::clone(painted), Arc::new))
}

/// One upright prism for each triangle of a model standing at `position` and height `y`.
pub(crate) fn mesh_solids(
    asset: &Asset,
    position: [f64; 2],
    yaw: f64,
    y: f32,
    scale: f32,
    into: &mut Vec<Solid>,
) {
    into.extend(asset.triangles().iter().map(|triangle| {
        let heights = triangle.corners.map(|corner| y + corner[1] * scale);
        Solid {
            polygon: triangle
                .corners
                .iter()
                .map(|c| to_world(position, yaw, [c[0] * scale, c[2] * scale]).map(|v| v as f32))
                .collect(),
            bottom: heights.into_iter().fold(f32::INFINITY, f32::min),
            top: heights.into_iter().fold(f32::NEG_INFINITY, f32::max),
        }
    }));
}

/// What is solid of a placed object.
pub(crate) fn solids(placed: &Placed, into: &mut Vec<Solid>) {
    let object = &placed.object;
    let info = object.asset.info();
    if info.collision == CollisionRule::None {
        return;
    }
    let flat = |points: Vec<[f64; 2]>| points.iter().map(|p| p.map(|c| c as f32)).collect();
    if info.collision == CollisionRule::Mesh {
        mesh_solids(
            &object.asset,
            object.position,
            object.yaw,
            placed.y,
            1.0,
            into,
        );
    } else {
        into.push(Solid {
            polygon: flat(object.footprint()),
            bottom: placed.y,
            top: placed.y + info.height,
        });
    }
    if let Some(foundation) = &placed.foundation
        && foundation.depth > 0.0
    {
        into.push(Solid {
            polygon: flat(object.base_box()),
            bottom: foundation.top - foundation.depth,
            top: foundation.top,
        });
    }
}
