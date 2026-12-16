//! Small pictures of assets, drawn on the CPU from their models.

use atlascraft_core::Asset;
use eframe::egui::{Color32, ColorImage};
use glam::Vec3;

/// Side of a thumbnail in pixels.
const SIZE: usize = 96;
/// Pixels drawn per pixel of the thumbnail, for smooth edges.
const OVERSAMPLE: usize = 2;

/// The model seen from the front, a little to the right and above, on a transparent ground.
pub fn render(asset: &Asset) -> ColorImage {
    let (around, down) = (35f32.to_radians(), 28f32.to_radians());
    // Towards the viewer, to the right and up on the picture.
    let towards = Vec3::new(
        around.sin() * down.cos(),
        down.sin(),
        around.cos() * down.cos(),
    );
    let right = Vec3::new(around.cos(), 0.0, -around.sin());
    let up = towards.cross(right);
    let view = |p: [f32; 3]| {
        let p = Vec3::from(p);
        Vec3::new(p.dot(right), -p.dot(up), p.dot(towards))
    };
    let (low, high) = asset
        .triangles()
        .iter()
        .flat_map(|t| t.corners)
        .map(view)
        .fold((Vec3::MAX, Vec3::MIN), |(low, high), p| {
            (low.min(p), high.max(p))
        });
    let side = SIZE * OVERSAMPLE;
    let span = (high.x - low.x).max(high.y - low.y).max(1e-3);
    let scale = (side - 2 * OVERSAMPLE) as f32 / span;
    let middle = (low + high) * 0.5;
    let place = |p: [f32; 3]| {
        let at = (view(p) - middle) * scale;
        Vec3::new(at.x + side as f32 * 0.5, at.y + side as f32 * 0.5, at.z)
    };
    let sun = Vec3::new(-0.3, 0.8, 0.55).normalize();
    let mut pixels = vec![(f32::MIN, Color32::TRANSPARENT); side * side];
    for triangle in asset.triangles() {
        let [a, b, c] = triangle.corners.map(Vec3::from);
        let mut normal = (b - a).cross(c - a).normalize_or(Vec3::Y);
        if normal.dot(towards) < 0.0 {
            normal = -normal;
        }
        let light = 0.55 + 0.6 * normal.dot(sun).max(0.0);
        let [r, g, b] = triangle
            .color
            .map(|v| (f32::from(v) * light).clamp(0.0, 255.0) as u8);
        fill(
            &mut pixels,
            side,
            triangle.corners.map(place),
            Color32::from_rgb(r, g, b),
        );
    }
    let mut image = ColorImage::filled([SIZE, SIZE], Color32::TRANSPARENT);
    for (index, pixel) in image.pixels.iter_mut().enumerate() {
        let (x, y) = (index % SIZE, index / SIZE);
        let mut sum = [0u32; 4];
        for dy in 0..OVERSAMPLE {
            for dx in 0..OVERSAMPLE {
                let at = (y * OVERSAMPLE + dy) * side + x * OVERSAMPLE + dx;
                if let Some((_, color)) = pixels.get(at) {
                    for (total, value) in sum.iter_mut().zip(color.to_array()) {
                        *total += u32::from(value);
                    }
                }
            }
        }
        // Premultiplied colours can be averaged as they are.
        let [r, g, b, a] = sum.map(|v| (v / (OVERSAMPLE * OVERSAMPLE) as u32) as u8);
        *pixel = Color32::from_rgba_premultiplied(r, g, b, a);
    }
    image
}

/// Draws a triangle of screen points, whose z is larger when nearer, where it is in front.
fn fill(pixels: &mut [(f32, Color32)], side: usize, [a, b, c]: [Vec3; 3], color: Color32) {
    let edge = |p: Vec3, q: Vec3, x: f32, y: f32| (q.x - p.x) * (y - p.y) - (q.y - p.y) * (x - p.x);
    let area = edge(a, b, c.x, c.y);
    if area.abs() < 1e-6 {
        return;
    }
    let low = a.min(b).min(c);
    let high = a.max(b).max(c);
    let range =
        |from: f32, to: f32| from.max(0.0) as usize..(to.ceil().max(0.0) as usize).min(side);
    for y in range(low.y, high.y) {
        for x in range(low.x, high.x) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let weights = [
                edge(b, c, px, py) / area,
                edge(c, a, px, py) / area,
                edge(a, b, px, py) / area,
            ];
            if weights.iter().any(|w| *w < 0.0) {
                continue;
            }
            let depth = weights[0] * a.z + weights[1] * b.z + weights[2] * c.z;
            if let Some(pixel) = pixels.get_mut(y * side + x)
                && depth > pixel.0
            {
                *pixel = (depth, color);
            }
        }
    }
}
