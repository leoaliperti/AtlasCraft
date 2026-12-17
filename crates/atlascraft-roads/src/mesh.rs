//! Triangle meshes, one per material, in map coordinates (x, y up, z).

use std::collections::BTreeMap;

use crate::geom;
use crate::stroke::Point;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Material {
    Asphalt,
    Footpath,
    Marking,
    Sidewalk,
    /// Roundabout centre and splitter islands.
    Island,
    /// Bridge decks and pillars.
    Concrete,
    /// Sides of surfaces on the ground, reaching down into it.
    Skirt,
}

/// Positions are kept in double precision; renderers should make them
/// camera-relative before narrowing. Triangles wind anticlockwise seen from
/// their visible side.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f64; 3]>,
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meshes(pub BTreeMap<Material, Mesh>);

pub(crate) fn p3(p: Point, y: f64) -> [f64; 3] {
    [p.x, y, p.z]
}

pub(crate) fn xz(p: [f64; 3]) -> Point {
    geom::pt(p[0], p[2])
}

fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn normal(t: &[[f64; 3]; 3]) -> [f64; 3] {
    let (u, v) = (minus(t[1], t[0]), minus(t[2], t[0]));
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}

impl Mesh {
    /// The triangles from the `first` position on.
    fn triangles_from(&self, first: usize) -> impl Iterator<Item = [[f64; 3]; 3]> {
        self.positions
            .get(first..)
            .unwrap_or_default()
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
    }

    /// The triangles of a mesh built here: three positions of their own each.
    pub(crate) fn triangles(&self) -> impl Iterator<Item = [[f64; 3]; 3]> {
        self.triangles_from(0)
    }
}

/// How many positions the road tops had at some moment.
pub(crate) type Marks = [(Material, usize); 3];

impl Meshes {
    pub(crate) fn marks(&self) -> Marks {
        [Material::Asphalt, Material::Sidewalk, Material::Island]
            .map(|m| (m, self.0.get(&m).map_or(0, |mesh| mesh.positions.len())))
    }

    /// Visits the asphalt, sidewalk and island triangles added after `marks`.
    pub(crate) fn tops_since(&self, marks: &Marks, mut visit: impl FnMut([[f64; 3]; 3])) {
        for &(material, first) in marks {
            if let Some(mesh) = self.0.get(&material) {
                mesh.triangles_from(first).for_each(&mut visit);
            }
        }
    }

    /// Adds a triangle facing towards `facing`; slivers are dropped.
    fn triangle(&mut self, material: Material, mut t: [[f64; 3]; 3], facing: [f64; 3]) {
        let n = normal(&t);
        if n.iter().map(|v| v * v).sum::<f64>() < 1e-10 {
            return;
        }
        if n[0] * facing[0] + n[1] * facing[1] + n[2] * facing[2] < 0.0 {
            t.swap(1, 2);
        }
        let mesh = self.0.entry(material).or_default();
        for p in t {
            // Scene limits keep the vertex count far below `u32::MAX`.
            mesh.indices.push(mesh.positions.len() as u32);
            mesh.positions.push(p);
        }
    }

    pub(crate) fn surface(&mut self, material: Material, t: [[f64; 3]; 3]) {
        self.triangle(material, t, [0.0, 1.0, 0.0]);
    }

    /// Upward surface between two lines of equal length.
    pub(crate) fn strip(&mut self, material: Material, pairs: &[([f64; 3], [f64; 3])]) {
        for w in pairs.windows(2) {
            self.surface(material, [w[0].0, w[0].1, w[1].1]);
            self.surface(material, [w[0].0, w[1].1, w[1].0]);
        }
    }

    /// Quad `a b c d` visible from the direction `facing`.
    pub(crate) fn quad(&mut self, material: Material, q: [[f64; 3]; 4], facing: [f64; 3]) {
        self.triangle(material, [q[0], q[1], q[2]], facing);
        self.triangle(material, [q[0], q[2], q[3]], facing);
    }

    /// Upward surface over a simple polygon.
    pub(crate) fn polygon(&mut self, material: Material, polygon: &[[f64; 3]]) {
        let flat: Vec<Point> = polygon.iter().map(|&p| xz(p)).collect();
        for t in geom::triangulate(&flat) {
            self.surface(material, t.map(|i| polygon[i]));
        }
    }

    /// Total number of triangles.
    pub fn triangles(&self) -> usize {
        self.0.values().map(|m| m.indices.len() / 3).sum()
    }
}
