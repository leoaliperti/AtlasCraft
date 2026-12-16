//! 3D viewport of AtlasCraft on wgpu: the camera, the meshes and the offscreen renderer.

pub mod camera;
pub mod mesh;
pub mod objects;
mod roads;
mod scatter;
pub mod viewport;
mod water;

pub use camera::Camera;
pub use objects::{Instance, Look};
pub use viewport::{BrushOutline, Viewport};
