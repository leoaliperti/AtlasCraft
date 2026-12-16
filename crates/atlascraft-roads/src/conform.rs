//! What the roads ask of the terrain, as data the caller applies.
//!
//! The base terrain is never edited: the caller evaluates [`Earthworks::apply`]
//! over its own cells and shows the result, so removing a road restores it.

use crate::geom;
use crate::mesh::xz;
use crate::stroke::Point;

/// Flat margin beyond the paved edge.
const SHOULDER: f64 = 0.5;
/// The ground sits this far below the road surface.
const BED: f64 = 0.05;
/// Farthest distance an embankment or cutting reaches.
pub const MAX_REACH: f64 = 40.0;

/// A flat piece of road the ground must meet.
#[derive(Debug, Clone, Copy)]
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
    /// Cost is linear in the footprints: for many cells, take [`Self::near`]
    /// of each chunk first.
    pub fn apply(&self, x: f64, z: f64, ground: f64) -> f64 {
        let p = geom::pt(x, z);
        let mut flat: Option<(f64, f64, bool)> = None;
        let (mut lower, mut upper) = (f64::NEG_INFINITY, f64::INFINITY);
        for f in &self.footprints {
            let [a, b, c] = f.triangle;
            let outside = |i: usize, v: f64| {
                v < a[i].min(b[i]).min(c[i]) - MAX_REACH || v > a[i].max(b[i]).max(c[i]) + MAX_REACH
            };
            if outside(0, x) || outside(2, z) {
                continue;
            }
            let (distance, road) = measure(&f.triangle, p);
            let level = road - BED;
            if distance <= SHOULDER {
                // The nearest wins; where roads overlap, the lower one.
                if flat.is_none_or(|(d, h, _)| {
                    distance < d - 1e-9 || (distance <= d + 1e-9 && level < h)
                }) {
                    flat = Some((distance, level, f.cut_only));
                }
            } else if distance <= MAX_REACH {
                let outer = distance - SHOULDER;
                upper = upper.min(level + outer / self.cut_run);
                if !f.cut_only {
                    lower = lower.max(level - outer / self.fill_run);
                }
            }
        }
        match flat {
            Some((_, level, true)) => ground.min(level),
            Some((_, level, false)) => level,
            None if lower > upper => 0.5 * (lower + upper),
            None => ground.max(lower).min(upper),
        }
    }
}
