//! Road geometry for AtlasCraft. No UI or GPU dependencies.
//!
//! [`graph::Network`] is the editable model (and what gets saved),
//! [`scene::build`] turns it into meshes and terrain changes. Coordinates are
//! metres with Y up, so a top view has +x to the right and +z downwards.

pub mod conform;
mod geom;
pub mod graph;
pub mod junction;
pub mod lines;
pub mod mesh;
mod paths;
pub mod profile;
pub mod roundabout;
pub mod scene;
mod skirt;
pub mod stroke;

/// Ground heights supplied by the caller.
pub trait Terrain {
    /// Height at (`x`, `z`), or `None` where there is no ground (sea, holes).
    fn height(&self, x: f64, z: f64) -> Option<f64>;

    /// Height of the water surface at (`x`, `z`). Where it stands above the ground, roads
    /// cross on a bridge.
    fn water(&self, _x: f64, _z: f64) -> Option<f64> {
        None
    }
}

/// Height the road keeps above water it crosses.
pub const WATER_CLEARANCE: f64 = 1.5;

impl<F: Fn(f64, f64) -> Option<f64>> Terrain for F {
    fn height(&self, x: f64, z: f64) -> Option<f64> {
        self(x, z)
    }
}
