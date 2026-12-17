//! What the roads ask of the terrain, as data the caller applies.
//!
//! The base terrain is never edited: the caller evaluates [`Earthworks::apply`]
//! over its own cells and shows the result, so removing a road restores it.

use crate::geom;
use crate::mesh::xz;
use crate::stroke::Point;

/// Width of road bed beyond the paved edge.
const SHOULDER: f64 = 0.5;
/// Flat margin of a grid, in cells: beyond a cell diagonal, so that no triangle or square of
/// ground between samples can rise above the edge of the road.
const SHOULDER_CELLS: f64 = 1.5;
/// The ground sits this far below the road surface.
const BED: f64 = 0.05;
/// Farthest distance an embankment or cutting reaches.
pub const MAX_REACH: f64 = 40.0;

/// The nearest water to a sample of dry ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shore {
    /// Horizontal metres to the water.
    pub distance: f64,
    /// Height of the water there.
    pub level: f64,
}

/// A flat piece of road the ground must meet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footprint {
    pub triangle: [[f64; 3]; 3],
    /// Footpaths dig but never fill.
    pub cut_only: bool,
}

#[derive(Debug, Clone)]
pub struct Earthworks {
    pub footprints: Vec<Footprint>,
    /// Horizontal metres per metre of height in cuttings.
    pub cut_run: f64,
    /// Horizontal metres per metre of height on embankments.
    pub fill_run: f64,
}

impl Default for Earthworks {
    fn default() -> Self {
        Self {
            footprints: Vec::new(),
            cut_run: 1.0,
            fill_run: 1.5,
        }
    }
}

/// Highest the ground may be at sample `p` so that, up to its neighbours `cell` metres away, no
/// ground between samples rises above the triangle: the height of its plane at `p`. Between
/// samples that all stay under one plane the ground stays under it too, so that on an even slope
/// nothing is dug and only creases are.
fn ceiling(t: &[[f64; 3]; 3], p: Point, cell: f64) -> Option<f64> {
    // Triangles that only touch the square do not reach any ground of this sample.
    let half = cell - 1e-3;
    // Most samples of a footprint's reach are nowhere near it: decide that without clipping.
    let apart = |axis: usize, centre: f64| {
        t.iter().all(|v| v[axis] > centre + half) || t.iter().all(|v| v[axis] < centre - half)
    };
    if apart(0, p.x) || apart(2, p.z) {
        return None;
    }
    let mut part = t.to_vec();
    for (axis, sign, centre) in [(0, 1.0, p.x), (0, -1.0, p.x), (2, 1.0, p.z), (2, -1.0, p.z)] {
        let inside = |v: [f64; 3]| half - sign * (v[axis] - centre);
        let mut kept = Vec::with_capacity(part.len() + 1);
        for (i, &v) in part.iter().enumerate() {
            let w = part[(i + 1) % part.len()];
            let (s, t) = (inside(v), inside(w));
            if s >= 0.0 {
                kept.push(v);
            }
            if s * t < 0.0 {
                kept.push([0, 1, 2].map(|k| v[k] + (w[k] - v[k]) * s / (s - t)));
            }
        }
        part = kept;
    }
    let lowest = part.iter().map(|v| v[1]).reduce(f64::min)?;
    let [a, b, c] = t.map(xz);
    let den = geom::cross(geom::sub(b, a), geom::sub(c, a));
    if den.abs() < 1e-9 {
        return Some(lowest);
    }
    let v = geom::cross(geom::sub(p, a), geom::sub(c, a)) / den;
    let w = geom::cross(geom::sub(b, a), geom::sub(p, a)) / den;
    let plane = t[0][1] * (1.0 - v - w) + t[1][1] * v + t[2][1] * w;
    // A sliver can tilt its plane wildly: never dig more than a 45 degree slope would need.
    Some(plane.max(lowest - cell))
}

/// Horizontal distance from `p` to the triangle and the road height there.
fn measure(t: &[[f64; 3]; 3], p: Point) -> (f64, f64) {
    let [a, b, c] = t.map(xz);
    let den = geom::cross(geom::sub(b, a), geom::sub(c, a));
    if den.abs() > 1e-12 {
        let v = geom::cross(geom::sub(p, a), geom::sub(c, a)) / den;
        let w = geom::cross(geom::sub(b, a), geom::sub(p, a)) / den;
        if v >= 0.0 && w >= 0.0 && v + w <= 1.0 {
            return (0.0, t[0][1] * (1.0 - v - w) + t[1][1] * v + t[2][1] * w);
        }
    }
    [(0, 1), (1, 2), (2, 0)]
        .into_iter()
        .map(|(i, j)| {
            let (from, to) = (xz(t[i]), xz(t[j]));
            let (gap, along, _) = geom::project(&[from, to], p);
            let share = along / geom::dist(from, to).max(1e-9);
            (gap, t[i][1] + (t[j][1] - t[i][1]) * share)
        })
        .fold((f64::INFINITY, 0.0), |best, next| {
            if next.0 < best.0 { next } else { best }
        })
}

impl Earthworks {
    /// Rectangle (min, max) outside which the ground never changes.
    pub fn bounds(&self) -> Option<(Point, Point)> {
        let points: Vec<Point> = self
            .footprints
            .iter()
            .flat_map(|f| f.triangle.map(xz))
            .collect();
        let (lo, hi) = geom::bounding_box(&points);
        let margin = geom::pt(MAX_REACH, MAX_REACH);
        (!self.footprints.is_empty()).then(|| (geom::sub(lo, margin), geom::add(hi, margin)))
    }

    /// Only the footprints that can change the ground inside the rectangle.
    pub fn near(&self, min: Point, max: Point) -> Self {
        let reaches = |f: &&Footprint| {
            let (lo, hi) = geom::bounding_box(&f.triangle.map(xz));
            lo.x - MAX_REACH <= max.x
                && hi.x + MAX_REACH >= min.x
                && lo.z - MAX_REACH <= max.z
                && hi.z + MAX_REACH >= min.z
        };
        Self {
            footprints: self.footprints.iter().filter(reaches).copied().collect(),
            ..*self
        }
    }

    /// New ground height at (`x`, `z`) where the natural height is `ground`.
    /// Cost is linear in the footprints: for many cells use [`grade`].
    pub fn apply(&self, x: f64, z: f64, ground: f64) -> f64 {
        let p = geom::pt(x, z);
        let mut sample = Sample::default();
        for f in &self.footprints {
            let [a, b, c] = f.triangle;
            let outside = |i: usize, v: f64| {
                v < a[i].min(b[i]).min(c[i]) - MAX_REACH || v > a[i].max(b[i]).max(c[i]) + MAX_REACH
            };
            if outside(0, x) || outside(2, z) {
                continue;
            }
            sample.add(f, p, SHOULDER, self.cut_run, self.fill_run, None);
        }
        sample.height(ground, SHOULDER)
    }
}

/// What the footprints near one place ask of it.
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Distance and height of the road bed here.
    flat: Option<(f64, f64)>,
    /// Distance and height of a footpath here. It only lowers what the roads make of the
    /// ground: replacing that would dig their embankments away from under the path.
    cap: Option<(f64, f64)>,
    /// Limit that keeps the ground between samples under every road surface.
    ceiling: f64,
    lower: f64,
    upper: f64,
    /// Distance from the shoulder of the footprint that sets `lower`, and of the one that sets
    /// `upper`.
    lower_from: f64,
    upper_from: f64,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            flat: None,
            cap: None,
            ceiling: f64::INFINITY,
            lower: f64::NEG_INFINITY,
            upper: f64::INFINITY,
            lower_from: f64::INFINITY,
            upper_from: f64::INFINITY,
        }
    }
}

impl Sample {
    fn add(
        &mut self,
        f: &Footprint,
        p: Point,
        shoulder: f64,
        cut_run: f64,
        fill_run: f64,
        shore: Option<Shore>,
    ) {
        let (distance, road) = measure(&f.triangle, p);
        let level = road - BED;
        if distance <= shoulder {
            // The nearest wins; where roads overlap, the lower one.
            let best = if f.cut_only {
                &mut self.cap
            } else {
                &mut self.flat
            };
            if best.is_none_or(|(d, h)| distance < d - 1e-9 || (distance <= d + 1e-9 && level < h))
            {
                *best = Some((distance, level));
            }
        } else if distance < MAX_REACH {
            let outer = distance - shoulder;
            // Slopes steepen towards the farthest reach, so that a tall one meets the ground
            // instead of ending in a step.
            let steepen = 1.0 / (1.0 - (distance / MAX_REACH).powi(4));
            let cut = level + outer / cut_run * steepen;
            if cut < self.upper || (cut <= self.upper && outer < self.upper_from) {
                (self.upper, self.upper_from) = (cut, outer);
            }
            if !f.cut_only {
                let mut fill = level - outer / fill_run * steepen;
                // An embankment that would run into water comes down to its edge instead,
                // as steeply as it takes, so that no wall is left along the shore.
                if let Some(water) = shore.filter(|water| water.level < level) {
                    let part = water.distance / (water.distance + outer);
                    fill = fill.min(water.level + (level - water.level) * part);
                }
                if fill > self.lower || (fill >= self.lower && outer < self.lower_from) {
                    (self.lower, self.lower_from) = (fill, outer);
                }
            }
        }
    }

    /// `shoulder` is the one the footprints were added with.
    fn height(&self, ground: f64, shoulder: f64) -> f64 {
        let roads = match self.flat {
            Some((_, level)) => level,
            // An embankment meets a cutting: a slope from one bed to the other, each side
            // counting more the nearer it is, so that it joins both without a step.
            None if self.lower > self.upper => {
                let share = self.lower_from / (self.lower_from + self.upper_from).max(1e-9);
                self.lower + (self.upper - self.lower) * share
            }
            None => ground.max(self.lower).min(self.upper),
        };
        let height = match (self.flat, self.cap) {
            // A footpath running below a road must not pull the road bed down with it: between
            // the two the ground goes from one to the other. The ceiling still keeps it under
            // both.
            (Some((road, _)), Some((path, level))) if level < roads => {
                let near_road = (shoulder - road) * path;
                let near_path = (shoulder - path) * road;
                if near_road + near_path > 1e-9 {
                    (roads * near_road + level * near_path) / (near_road + near_path)
                } else {
                    level
                }
            }
            (_, Some((_, level))) => roads.min(level),
            _ => roads,
        };
        height.min(self.ceiling)
    }

    /// Whether the place is on the road bed or a footpath.
    fn bed(&self) -> bool {
        [self.flat, self.cap]
            .iter()
            .flatten()
            .any(|&(d, _)| d <= SHOULDER)
    }
}

/// A square grid of ground samples, row by row along x.
#[derive(Debug, Clone, Copy)]
pub struct Grid {
    /// Position of the first sample.
    pub origin: Point,
    /// Metres between samples.
    pub spacing: f64,
    /// Samples along one side.
    pub side: usize,
}

/// A sample after the earthworks.
#[derive(Debug, Clone, Copy)]
pub struct Graded {
    pub height: f64,
    /// The sample is on the road bed (the paved surface or its shoulder).
    pub bed: bool,
}

impl Earthworks {
    /// [`Earthworks::apply`] over a whole grid, visiting for each footprint only the samples
    /// it can change. `ground` holds NaN where there is no ground; it stays NaN.
    /// `shores` holds the nearest water of each sample, or is empty where there is none.
    pub fn grade(&self, grid: Grid, ground: &[f64], shores: &[Option<Shore>]) -> Vec<Graded> {
        let (low, high) = ground
            .iter()
            .filter(|h| h.is_finite())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &h| {
                (lo.min(h), hi.max(h))
            });
        // Where an embankment and a cutting meet, each counts even off the ground: reach as far
        // as the beds of other footprints too.
        let (low, high) = self
            .footprints
            .iter()
            .flat_map(|f| f.triangle)
            .fold((low, high), |(lo, hi), p| {
                (lo.min(p[1] - BED), hi.max(p[1] - BED))
            });
        let shoulder = SHOULDER.max(grid.spacing * SHOULDER_CELLS);
        let mut samples = vec![Sample::default(); ground.len()];
        let last = grid.side.saturating_sub(1) as f64;
        for f in &self.footprints {
            if !ground.iter().any(|h| h.is_finite()) {
                break;
            }
            let levels = f.triangle.map(|p| p[1] - BED);
            let bottom = levels[0].min(levels[1]).min(levels[2]);
            let top = levels[0].max(levels[1]).max(levels[2]);
            // Farther than this the slopes stay clear of the ground of this grid.
            let cut = (high - bottom) * self.cut_run;
            let fill = if f.cut_only {
                0.0
            } else {
                (top - low) * self.fill_run
            };
            let reach = (shoulder + cut.max(fill).max(0.0) + 1.0).min(MAX_REACH);
            let (lo, hi) = geom::bounding_box(&f.triangle.map(xz));
            let range = |from: f64, to: f64, origin: f64| {
                let first = ((from - reach - origin) / grid.spacing).ceil().max(0.0);
                let end = ((to + reach - origin) / grid.spacing).floor().min(last);
                (first <= end).then_some(first as usize..=end as usize)
            };
            let (Some(xs), Some(zs)) = (
                range(lo.x, hi.x, grid.origin.x),
                range(lo.z, hi.z, grid.origin.z),
            ) else {
                continue;
            };
            for iz in zs {
                for ix in xs.clone() {
                    let index = iz * grid.side + ix;
                    let p = geom::pt(
                        grid.origin.x + ix as f64 * grid.spacing,
                        grid.origin.z + iz as f64 * grid.spacing,
                    );
                    if let Some(sample) = samples.get_mut(index)
                        && ground.get(index).is_some_and(|h| h.is_finite())
                    {
                        let shore = shores.get(index).copied().flatten();
                        sample.add(f, p, shoulder, self.cut_run, self.fill_run, shore);
                        if let Some(limit) = ceiling(&f.triangle, p, grid.spacing) {
                            sample.ceiling = sample.ceiling.min(limit - BED);
                        }
                    }
                }
            }
        }
        samples
            .iter()
            .zip(ground)
            .map(|(sample, &ground)| Graded {
                height: if ground.is_finite() {
                    sample.height(ground, shoulder)
                } else {
                    ground
                },
                bed: sample.bed(),
            })
            .collect()
    }
}
