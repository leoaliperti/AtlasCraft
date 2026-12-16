//! The brush the user holds, turned into strokes for the core.

use atlascraft_core::{Mode, Shape, Stroke};

/// Smallest and largest diameter in metres.
pub const SIZE_RANGE: (f64, f64) = (1.0, 512.0);
/// Size change of one press of `[` or `]`.
const SIZE_STEP: f64 = 1.25;

/// The settings of the options bar. Hardness and strength are percentages, as they are shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brush {
    pub mode: Mode,
    /// Diameter in metres.
    pub size: f64,
    pub hardness: f64,
    pub shape: Shape,
    pub strength: f64,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            mode: Mode::Raise,
            size: 24.0,
            hardness: 40.0,
            shape: Shape::Circle,
            strength: 50.0,
        }
    }
}

impl Brush {
    pub fn radius(&self) -> f64 {
        self.size * 0.5
    }

    /// Makes the brush one step larger or smaller, in whole metres.
    pub fn resize(&mut self, larger: bool) {
        let size = if larger {
            (self.size * SIZE_STEP).round().max(self.size + 1.0)
        } else {
            (self.size / SIZE_STEP).round().min(self.size - 1.0)
        };
        self.size = size.clamp(SIZE_RANGE.0, SIZE_RANGE.1);
    }

    pub fn stroke(&self, points: Vec<[f64; 2]>, continues: bool) -> Stroke {
        Stroke {
            mode: self.mode,
            radius: self.radius(),
            hardness: self.hardness / 100.0,
            shape: self.shape,
            strength: self.strength / 100.0,
            points,
            height: None,
            continues,
        }
    }
}
