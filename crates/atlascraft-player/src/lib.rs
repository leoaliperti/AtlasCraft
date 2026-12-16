//! Player View of AtlasCraft: a first-person character that walks or flies on a map. No UI or
//! GPU code, so the movement is tested without a window.

mod collide;
mod player;

pub use collide::{Body, Collider, Sea, Surface};
pub use player::{EYE_HEIGHT, HEIGHT, Input, Mode, Player};
