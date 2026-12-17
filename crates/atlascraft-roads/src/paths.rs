//! Meeting footpaths with roads: paths share no junction with a road, so they are solved over
//! the graded ground and trimmed where the road's pavement already covers them.

use std::collections::BTreeMap;

use crate::Terrain;
use crate::conform::{Earthworks, Footprint, MAX_REACH};
use crate::geom;
use crate::mesh::xz;
use crate::stroke::Point;

/// Side of the squares of the lookup grids.
const SURFACE_CELL: f64 = 8.0;
/// Paths this far above or below a road surface pass it instead of meeting it.
const CLEARANCE: f64 = 2.0;
/// Plan areas below this are slivers.
const AREA: f64 = 1e-6;

type Triangle = [[f64; 3]; 3];

fn cell(v: f64, side: f64) -> i64 {
    (v / side).floor() as i64
}

fn cells(lo: Point, hi: Point, side: f64) -> impl Iterator<Item = (i64, i64)> {
    let zs = cell(lo.z, side)..=cell(hi.z, side);
    (cell(lo.x, side)..=cell(hi.x, side)).flat_map(move |x| zs.clone().map(move |z| (x, z)))
}

/// Twice the signed plan area of a convex polygon.
fn area(polygon: &[[f64; 3]]) -> f64 {
    let Some(&first) = polygon.first() else {
        return 0.0;
    };
    polygon
        .windows(2)
        .map(|w| {
            geom::cross(
                geom::sub(xz(w[0]), xz(first)),
                geom::sub(xz(w[1]), xz(first)),
            )
        })
        .sum()
}

/// Parts of a convex polygon left and right of the line from `a` to `b`.
fn split(polygon: &[[f64; 3]], a: Point, b: Point) -> (Vec<[f64; 3]>, Vec<[f64; 3]>) {
    let edge = geom::sub(b, a);
    let length = geom::dist(a, b).max(1e-9);
    let side = |p: [f64; 3]| geom::cross(edge, geom::sub(xz(p), a)) / length;
    let (mut inside, mut outside) = (Vec::new(), Vec::new());
    for (i, &p) in polygon.iter().enumerate() {
        let q = polygon[(i + 1) % polygon.len()];
        let (s, t) = (side(p), side(q));
        if s >= 0.0 {
            inside.push(p);
        }
        if s <= 0.0 {
            outside.push(p);
        }
        if s * t < 0.0 {
            let k = s / (s - t);
            let hit = [0, 1, 2].map(|j| p[j] + (q[j] - p[j]) * k);
            inside.push(hit);
            outside.push(hit);
        }
    }
    (inside, outside)
}

/// Edges of a road triangle, turned so that its inside is on the positive side.
fn edges(t: &Triangle) -> [(Point, Point); 3] {
    let [a, mut b, mut c] = t.map(xz);
    if geom::cross(geom::sub(b, a), geom::sub(c, a)) < 0.0 {
        std::mem::swap(&mut b, &mut c);
    }
    [(a, b), (b, c), (c, a)]
}

/// Height of a triangle at `p`, if `p` is on it.
fn height_on(t: &Triangle, p: Point) -> Option<f64> {
    let [a, b, c] = t.map(xz);
    let den = geom::cross(geom::sub(b, a), geom::sub(c, a));
    if den.abs() < AREA {
        return None;
    }
    let v = geom::cross(geom::sub(p, a), geom::sub(c, a)) / den;
    let w = geom::cross(geom::sub(b, a), geom::sub(p, a)) / den;
    (v >= -1e-4 && w >= -1e-4 && v + w <= 1.0 + 1e-4)
        .then(|| t[0][1] * (1.0 - v - w) + t[1][1] * v + t[2][1] * w)
}

/// Top surfaces of the roads, by level.
#[derive(Default)]
pub(crate) struct Surfaces {
    triangles: Vec<(i8, Triangle)>,
    grid: BTreeMap<(i64, i64), Vec<usize>>,
}

impl Surfaces {
    pub(crate) fn add(&mut self, level: i8, t: Triangle) {
        let (lo, hi) = geom::bounding_box(&t.map(xz));
        for key in cells(lo, hi, SURFACE_CELL) {
            self.grid.entry(key).or_default().push(self.triangles.len());
        }
        self.triangles.push((level, t));
    }

    /// Highest road surface of `level` at `p`.
    pub(crate) fn height(&self, p: Point, level: i8) -> Option<f64> {
        let key = (cell(p.x, SURFACE_CELL), cell(p.z, SURFACE_CELL));
        self.grid
            .get(&key)?
            .iter()
            .filter_map(|&i| self.triangles.get(i))
            .filter(|(l, _)| *l == level)
            .filter_map(|(_, t)| height_on(t, p))
            .reduce(f64::max)
    }

    /// What remains of a footpath triangle outside the roads of `level`, ending at the
    /// height of the road where it meets one.
    pub(crate) fn trim(&self, level: i8, t: Triangle) -> Vec<Triangle> {
        let (lo, hi) = geom::bounding_box(&t.map(xz));
        let mut near: Vec<usize> = cells(lo, hi, SURFACE_CELL)
            .filter_map(|key| self.grid.get(&key))
            .flatten()
            .copied()
            .collect();
        near.sort_unstable();
        near.dedup();
        let middle = (t[0][1] + t[1][1] + t[2][1]) / 3.0;
        let mut pieces = vec![t.to_vec()];
        for (l, road) in near.iter().filter_map(|&i| self.triangles.get(i)) {
            let height = (road[0][1] + road[1][1] + road[2][1]) / 3.0;
            if *l != level || (height - middle).abs() > CLEARANCE || area(road).abs() < AREA {
                continue;
            }
            let edges = edges(road);
            pieces = pieces
                .into_iter()
                .flat_map(|piece| {
                    let covered = edges
                        .iter()
                        .fold(piece.clone(), |rest, &(a, b)| split(&rest, a, b).0);
                    if area(&covered).abs() < AREA {
                        return vec![piece];
                    }
                    let mut rest = piece;
                    let mut kept = Vec::new();
                    for &(a, b) in &edges {
                        let (inside, outside) = split(&rest, a, b);
                        if area(&outside).abs() >= AREA {
                            kept.push(outside);
                        }
                        rest = inside;
                    }
                    kept
                })
                .collect();
        }
        let mut out = Vec::new();
        for mut piece in pieces {
            for p in &mut piece {
                if let Some(height) = self.height(xz(*p), level)
                    && (height - p[1]).abs() <= CLEARANCE
                {
                    p[1] = height;
                }
            }
            for i in 2..piece.len() {
                out.push([piece[0], piece[i - 1], piece[i]]);
            }
        }
        out
    }
}

/// The ground as the roads leave it.
pub(crate) struct Graded<'a> {
    terrain: &'a dyn Terrain,
    near: BTreeMap<(i64, i64), Earthworks>,
}

impl<'a> Graded<'a> {
    pub(crate) fn new(terrain: &'a dyn Terrain, roads: &Earthworks) -> Self {
        let mut near: BTreeMap<(i64, i64), Earthworks> = BTreeMap::new();
        let margin = geom::pt(MAX_REACH, MAX_REACH);
        for &footprint in &roads.footprints {
            let Footprint { triangle, .. } = footprint;
            let (lo, hi) = geom::bounding_box(&triangle.map(xz));
            for key in cells(geom::sub(lo, margin), geom::add(hi, margin), MAX_REACH) {
                near.entry(key)
                    .or_insert_with(|| Earthworks {
                        footprints: Vec::new(),
                        ..*roads
                    })
                    .footprints
                    .push(footprint);
            }
        }
        Self { terrain, near }
    }
}

impl Terrain for Graded<'_> {
    fn height(&self, x: f64, z: f64) -> Option<f64> {
        let ground = self.terrain.height(x, z)?;
        let key = (cell(x, MAX_REACH), cell(z, MAX_REACH));
        Some(
            self.near
                .get(&key)
                .map_or(ground, |works| works.apply(x, z, ground)),
        )
    }

    fn water(&self, x: f64, z: f64) -> Option<f64> {
        self.terrain.water(x, z)
    }
}
