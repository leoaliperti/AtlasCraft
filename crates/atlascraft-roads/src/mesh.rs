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

impl Meshes {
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
