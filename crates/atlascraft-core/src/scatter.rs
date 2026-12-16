//! The programmable brush: declarative presets and the instances painted with them.
//!
//! A preset is data, not code: which assets, how dense, how they vary and where they may not
//! go. Painting turns a stroke and a seed into instances; the same map, stroke and seed give the
//! same instances. Assets that do not change the ground are stored compactly (16 bytes each);
//! assets with a ground rule (levelling or a foundation) become ordinary objects, so that they
//! keep that behaviour.
//!
//! An instance rests on the ground. It is not shown where the ground under it was erased, and,
//! if its preset says so, while water or an object covers it; it comes back when they go.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, is_valid_id};
use crate::command::{CommandError, within};
use crate::object::{Object, distance};
use crate::terrain::{MAX_COORDINATE, Terrain};
use crate::water::to_segment;

/// Most stored instances on a map.
pub const MAX_SCATTERED: usize = 500_000;
/// Most instances one paint command may add.
pub const MAX_PAINTED: usize = 100_000;
/// Most presets saved in a project.
pub const MAX_PRESETS: usize = 128;
/// Most assets in one preset.
pub const MAX_PRESET_ASSETS: usize = 32;
/// Instances per 100 square metres.
pub const DENSITY_RANGE: (f64, f64) = (0.01, 400.0);
/// Metres that may be kept between instances.
pub const SPACING_RANGE: (f64, f64) = (0.0, 50.0);
/// Factors an instance may be scaled by.
pub const SCALE_RANGE: (f64, f64) = (0.1, 10.0);
/// Most grid cells one paint command may look at.
const MAX_CANDIDATES: f64 = 2_000_000.0;
/// Side of the squares instances are stored in, in metres. At least the largest spacing.
pub(crate) const CELL: f64 = 64.0;
/// Side of those squares, for whoever keeps something per square.
pub const SQUARE_SIZE: f64 = CELL;

/// The squares that the box around a polygon reaches.
pub(crate) fn squares_under(polygon: &[[f64; 2]]) -> impl Iterator<Item = (i32, i32)> + use<> {
    let mut low = [f64::MAX; 2];
    let mut high = [f64::MIN; 2];
    for p in polygon {
        for axis in 0..2 {
            low[axis] = low[axis].min(p[axis]);
            high[axis] = high[axis].max(p[axis]);
        }
    }
    let (first, last) = (cell_of(low), cell_of(high));
    (first.1..=last.1).flat_map(move |z| (first.0..=last.0).map(move |x| (x, z)))
}

/// How an instance stands on a slope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    /// Vertical.
    #[default]
    Upright,
    /// Tilted with the ground.
    Slope,
    /// Vertical, its front turned to the nearest road.
    Road,
}

/// One asset of a preset and how often it is picked compared with the others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub asset: String,
    #[serde(default = "one")]
    pub weight: f64,
}

fn one() -> f64 {
    1.0
}

fn full_turn() -> f64 {
    360.0
}

fn unscaled() -> [f64; 2] {
    [1.0, 1.0]
}

fn any_slope() -> f64 {
    90.0
}

fn yes() -> bool {
    true
}

/// A saved brush.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    /// `[a-z0-9_]{1,64}`.
    pub name: String,
    pub assets: Vec<Choice>,
    /// Instances per 100 square metres, before exclusions and spacing.
    pub density: f64,
    /// Metres between two instances.
    #[serde(default)]
    pub min_spacing: f64,
    /// Degrees around the vertical axis the instances face before variation.
    #[serde(default)]
    pub yaw: f64,
    /// Width in degrees of the random turn around `yaw`.
    #[serde(default = "full_turn")]
    pub yaw_variation: f64,
    /// Smallest and largest scale factor.
    #[serde(default = "unscaled")]
    pub scale: [f64; 2],
    #[serde(default)]
    pub align: Align,
    /// Steepest ground in degrees to put anything on.
    #[serde(default = "any_slope")]
    pub max_slope: f64,
    #[serde(default = "yes")]
    pub avoid_water: bool,
    #[serde(default = "yes")]
    pub avoid_objects: bool,
}

impl Preset {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        if !is_valid_id(&self.name) {
            return Err(CommandError::PresetName);
        }
        if !(1..=MAX_PRESET_ASSETS).contains(&self.assets.len()) {
            return Err(CommandError::PresetAssets);
        }
        for choice in &self.assets {
            within("weight", choice.weight, 0.001, 1000.0)?;
        }
        within("density", self.density, DENSITY_RANGE.0, DENSITY_RANGE.1)?;
        within(
            "min_spacing",
            self.min_spacing,
            SPACING_RANGE.0,
            SPACING_RANGE.1,
        )?;
        within("yaw", self.yaw, -360.0, 360.0)?;
        within("yaw_variation", self.yaw_variation, 0.0, 360.0)?;
        within("scale", self.scale[0], SCALE_RANGE.0, SCALE_RANGE.1)?;
        within("scale", self.scale[1], self.scale[0], SCALE_RANGE.1)?;
        within("max_slope", self.max_slope, 0.0, 90.0)
    }
}

/// The presets every map has: the forests. Their names cannot be saved over or deleted.
pub fn builtin_presets() -> Vec<Preset> {
    let forest = |name: &str, assets: &[(&str, f64)], density, min_spacing, max_slope| Preset {
        name: name.to_owned(),
        assets: assets
            .iter()
            .map(|&(asset, weight)| Choice {
                asset: asset.to_owned(),
                weight,
            })
            .collect(),
        density,
        min_spacing,
        yaw: 0.0,
        yaw_variation: 360.0,
        scale: [0.8, 1.3],
        align: Align::Upright,
        max_slope,
        avoid_water: true,
        avoid_objects: true,
    };
    vec![
        forest(
            "forest_mixed",
            &[
                ("tree_broadleaf", 4.0),
                ("tree_pine", 3.0),
                ("bush", 2.0),
                ("rock", 0.3),
            ],
            5.0,
            2.5,
            38.0,
        ),
        forest(
            "forest_pine",
            &[("tree_pine", 6.0), ("bush", 1.0), ("rock", 0.5)],
            6.0,
            2.2,
            40.0,
        ),
        forest(
            "forest_broadleaf",
            &[("tree_broadleaf", 5.0), ("bush", 2.0)],
            4.0,
            3.0,
            35.0,
        ),
        forest(
            "forest_palm",
            &[("tree_palm", 5.0), ("bush", 1.0)],
            2.0,
            3.0,
            25.0,
        ),
    ]
}

/// What instances painted alike share.
#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    /// The preset they were painted with, as it was called then.
    pub preset: String,
    pub asset: Arc<Asset>,
    pub align: Align,
    pub avoid_water: bool,
    pub avoid_objects: bool,
}

/// One stored instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stored {
    /// Index of the [`Kind`].
    pub(crate) kind: u16,
    /// Centimetres.
    pub(crate) x: i32,
    pub(crate) z: i32,
    /// Full turn in 65536 steps.
    pub(crate) yaw: u16,
    /// Thousandths.
    pub(crate) scale: u16,
}

impl Stored {
    pub(crate) fn position(&self) -> [f64; 2] {
        [f64::from(self.x) / 100.0, f64::from(self.z) / 100.0]
    }

    pub(crate) fn cell(&self) -> (i32, i32) {
        cell_of(self.position())
    }
}

pub(crate) fn cell_of(p: [f64; 2]) -> (i32, i32) {
    ((p[0] / CELL).floor() as i32, (p[1] / CELL).floor() as i32)
}

/// Instances by the square they stand in.
pub(crate) type Cells = BTreeMap<(i32, i32), Arc<Vec<Stored>>>;

/// An instance as it stands on the map.
#[derive(Clone, Copy, Debug)]
pub struct Scattered<'a> {
    pub kind: &'a Kind,
    /// World `[x, z]`.
    pub position: [f64; 2],
    /// Height of the model's origin.
    pub y: f32,
    /// Degrees around the model's vertical axis.
    pub yaw: f64,
    pub scale: f32,
    /// Where the model's up points: the ground's normal for slope alignment, else straight up.
    pub up: Vec3,
}

impl Scattered<'_> {
    /// The turn that tilts an upright model with the ground.
    pub fn tilt(&self) -> Quat {
        Quat::from_rotation_arc(Vec3::Y, self.up)
    }

    /// A point of the asset's model in world coordinates.
    pub fn to_world(&self, local: [f32; 3]) -> Vec3 {
        let turned =
            Quat::from_rotation_y(self.yaw.to_radians() as f32) * (Vec3::from(local) * self.scale);
        let origin = Vec3::new(self.position[0] as f32, self.y, self.position[1] as f32);
        origin + self.tilt() * turned
    }

    /// The footprint in world coordinates, ignoring the tilt.
    pub fn footprint(&self) -> Vec<[f64; 2]> {
        let scale = self.scale;
        self.kind
            .asset
            .info()
            .footprint
            .iter()
            .map(|p| crate::to_world(self.position, self.yaw, [p[0] * scale, p[1] * scale]))
            .collect()
    }
}

/// Footprints by the square of 32 m they reach into.
#[derive(Debug, Default)]
pub(crate) struct Footprints {
    polygons: Vec<Vec<[f64; 2]>>,
    squares: HashMap<(i32, i32), Vec<usize>>,
}

const SQUARE: f64 = 32.0;

fn squares(low: [f64; 2], high: [f64; 2]) -> impl Iterator<Item = (i32, i32)> {
    let index = |v: f64| (v / SQUARE).floor() as i32;
    (index(low[1])..=index(high[1]))
        .flat_map(move |z| (index(low[0])..=index(high[0])).map(move |x| (x, z)))
}

impl Footprints {
    pub(crate) fn of<'a>(objects: impl Iterator<Item = &'a Object>) -> Self {
        let mut all = Self::default();
        for object in objects {
            all.add(object.footprint());
        }
        all
    }

    pub(crate) fn add(&mut self, polygon: Vec<[f64; 2]>) {
        let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &polygon {
            for axis in 0..2 {
                low[axis] = low[axis].min(p[axis]);
                high[axis] = high[axis].max(p[axis]);
            }
        }
        for square in squares(low, high) {
            self.squares
                .entry(square)
                .or_default()
                .push(self.polygons.len());
        }
        self.polygons.push(polygon);
    }

    /// Whether a footprint comes closer to `p` than `margin`, or holds it.
    pub(crate) fn near(&self, p: [f64; 2], margin: f64) -> bool {
        squares(p.map(|v| v - margin), p.map(|v| v + margin))
            .filter_map(|square| self.squares.get(&square))
            .flatten()
            .filter_map(|&i| self.polygons.get(i))
            .any(|polygon| {
                let d = distance(polygon, p);
                d <= 0.0 || d < margin
            })
    }
}

/// Whether water stands over the ground at a point; below sea level counts.
pub(crate) fn under_water(ground: f32, water: &Terrain, p: [f64; 2]) -> bool {
    ground < 0.0
        || water
            .height_at(p[0] as f32, p[1] as f32)
            .is_some_and(|level| level > ground)
}

/// What one paint command did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PaintReport {
    /// Compact instances added.
    pub instances: usize,
    /// Objects added, for assets with a ground rule.
    pub objects: usize,
    /// Positions left out, by the first reason that applied.
    pub off_map: usize,
    pub in_water: usize,
    pub too_steep: usize,
    pub on_objects: usize,
    pub on_roads: usize,
    pub too_close: usize,
}

/// A stroke of the programmable brush or its eraser.
pub(crate) fn check_stroke(points: &[[f64; 2]], radius: f64) -> Result<(), CommandError> {
    let (low, high) = crate::RADIUS_RANGE;
    within("radius", radius, low, high)?;
    if points.is_empty() || points.len() > crate::MAX_POINTS {
        return Err(CommandError::PointCount);
    }
    for value in points.iter().flatten() {
        within("points", *value, -MAX_COORDINATE, MAX_COORDINATE)?;
    }
    Ok(())
}

/// The segments of a stroke; a single point is a segment of no length.
pub(crate) fn segments(points: &[[f64; 2]]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
    let alone = (points.len() == 1)
        .then(|| points.first().map(|&p| (p, p)))
        .flatten();
    points
        .windows(2)
        .filter_map(|w| match w {
            &[a, b] => Some((a, b)),
            _ => None,
        })
        .chain(alone)
}

/// Every position of a grid of `spacing` metres, shaken by `seed`, within `radius` of the stroke.
/// The grid is fixed in the world, so the result does not depend on how the line was sampled.
pub(crate) fn candidates(
    points: &[[f64; 2]],
    radius: f64,
    spacing: f64,
    seed: u64,
) -> Result<Vec<([f64; 2], Random)>, CommandError> {
    let range = |a: f64, b: f64| {
        let low = ((a.min(b) - radius) / spacing).floor() as i64;
        let high = ((a.max(b) + radius) / spacing).floor() as i64;
        (low, high)
    };
    let mut visits = 0.0;
    let mut found = BTreeSet::new();
    for (a, b) in segments(points) {
        let (x, z) = (range(a[0], b[0]), range(a[1], b[1]));
        visits += (x.1 - x.0 + 1) as f64 * (z.1 - z.0 + 1) as f64;
        if visits > MAX_CANDIDATES {
            return Err(CommandError::PaintTooLarge);
        }
        for iz in z.0..=z.1 {
            for ix in x.0..=x.1 {
                let mut random = Random::new(seed, ix, iz);
                let p = [
                    (ix as f64 + random.next()) * spacing,
                    (iz as f64 + random.next()) * spacing,
                ];
                if to_segment(p, a, b).0 <= radius {
                    found.insert((iz, ix));
                }
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(iz, ix)| {
            let mut random = Random::new(seed, ix, iz);
            let p = [
                (ix as f64 + random.next()) * spacing,
                (iz as f64 + random.next()) * spacing,
            ];
            (p, random)
        })
        .collect())
}

/// SplitMix64, started from a seed and a grid cell.
pub(crate) struct Random(u64);

impl Random {
    fn new(seed: u64, ix: i64, iz: i64) -> Self {
        let mut start = Self(seed);
        let a = start.bits() ^ ix as u64;
        let b = Self(a).bits() ^ iz as u64;
        Self(Self(b).bits())
    }

    fn bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..1`.
    pub(crate) fn next(&mut self) -> f64 {
        (self.bits() >> 11) as f64 / (1u64 << 53) as f64
    }
}
