//! Side faces under the edges of surfaces that lie on the ground. Where the ground stops short
//! of an edge (beside a footpath on a side slope, a shore, a lower cutting) they keep the view
//! from passing under the surface.

use std::collections::BTreeMap;

use crate::Terrain;
use crate::conform::Footprint;
use crate::geom;
use crate::mesh::{Material, Meshes, xz};

/// Depth below an edge that a skirt always has, and the most it ever has.
const LEAST: f64 = 0.25;
const MOST: f64 = 4.0;
/// Edges higher than this over water belong to a crossing and get no skirt: it would hang as a
/// wall down to the water.
const OVER_WATER: f64 = 1.0;
/// A skirt ends this far below the lowest ground it has to meet.
const SINK: f64 = 0.2;
/// Side of the squares that hold the lowest surface around.
const CELL: f64 = 2.0;

type Key = [i64; 3];
type Edge = (usize, [[f64; 3]; 3]);

fn key(p: [f64; 3]) -> Key {
    p.map(|v| (v * 100.0).round() as i64)
}

fn square(x: f64, z: f64) -> (i64, i64) {
    ((x / CELL).floor() as i64, (z / CELL).floor() as i64)
}

/// Adds a skirt under every edge that only one footprint has; `terrain` is the graded ground.
pub(crate) fn add(meshes: &mut Meshes, footprints: &[Footprint], terrain: &dyn Terrain) {
    // Edge -> how many footprints have it, its ends and the third corner of one of them. A
    // path trimmed against a road shares edges with it, so the two are counted apart.
    let mut edges: BTreeMap<(bool, Key, Key), Edge> = BTreeMap::new();
    // Lowest surface of each square: another one may cut the ground away beside an edge.
    let mut lowest: BTreeMap<(i64, i64), f64> = BTreeMap::new();
    for &Footprint {
        triangle: t,
        cut_only,
    } in footprints
    {
        for i in 0..3 {
            let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            let (from, to) = (key(a), key(b));
            edges
                .entry((cut_only, from.min(to), from.max(to)))
                .or_insert((0, [a, b, c]))
                .0 += 1;
            let low = lowest.entry(square(a[0], a[2])).or_insert(a[1]);
            *low = low.min(a[1]);
        }
    }
    for &(_, [a, b, c]) in edges.values().filter(|(count, _)| *count == 1) {
        let middle = geom::scale(geom::add(xz(a), xz(b)), 0.5);
        let crossing = terrain.water(middle.x, middle.z).is_some_and(|water| {
            (a[1] + b[1]) * 0.5 - water > OVER_WATER
                && terrain.height(middle.x, middle.z).is_none_or(|g| water > g)
        });
        if crossing {
            continue;
        }
        let along = geom::unit(geom::sub(xz(b), xz(a)));
        let mut out = geom::perp(along);
        if geom::cross(along, geom::sub(xz(c), xz(a))) * geom::cross(along, out) > 0.0 {
            out = geom::scale(out, -1.0);
        }
        let bottom = |v: [f64; 3]| {
            let beyond = geom::add(xz(v), out);
            let (x, z) = square(v[0], v[2]);
            let cut = (x - 1..=x + 1)
                .flat_map(|x| (z - 1..=z + 1).map(move |z| (x, z)))
                .filter_map(|at| lowest.get(&at).copied());
            let ground = [xz(v), geom::add(xz(v), geom::scale(out, 0.5)), beyond]
                .into_iter()
                .filter_map(|p| {
                    let ground = terrain.height(p.x, p.z)?;
                    // Water hides what is below it.
                    Some(terrain.water(p.x, p.z).map_or(ground, |w| ground.max(w)))
                });
            let floor = ground.chain(cut).fold(f64::INFINITY, f64::min);
            let y = (floor - SINK).min(v[1] - LEAST).max(v[1] - MOST);
            [v[0], y, v[2]]
        };
        meshes.quad(
            Material::Skirt,
            [a, b, bottom(b), bottom(a)],
            [out.x, 0.0, out.z],
        );
    }
}
