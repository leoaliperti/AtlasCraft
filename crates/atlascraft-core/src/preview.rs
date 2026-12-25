//! Pictures of a map made on the CPU, for agents and scripts.

use glam::Vec3;

use atlascraft_roads::mesh::Material;

use crate::terrain::normal_from;
use crate::{Document, Places, Start, Surface, Surfaces, Terrain, to_world};

/// sRGB colour of the empty map, which becomes sea.
pub const SEA_COLOR: [u8; 3] = [24, 52, 84];

/// An 8-bit RGB image, row by row from the top.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    /// Metres between two grid lines.
    pub grid_spacing: f64,
}

/// sRGB colour of river or lake water `depth` metres deep.
pub fn water_color(depth: f32) -> [u8; 3] {
    let t = (depth / 6.0).clamp(0.0, 1.0);
    [(96.0, 40.0), (164.0, 96.0), (204.0, 164.0)]
        .map(|(shallow, deep)| (shallow + (deep - shallow) * t) as u8)
}

/// sRGB colour of the ground at `height` metres with surface `normal`, lit from the north-west.
pub fn surface_color(height: f32, normal: Vec3) -> [u8; 3] {
    // (height, colour) stops; the colour is interpolated between them.
    const LAND: [(f32, [f32; 3]); 6] = [
        (0.0, [214.0, 196.0, 140.0]),
        (2.0, [126.0, 168.0, 82.0]),
        (20.0, [72.0, 128.0, 60.0]),
        (45.0, [134.0, 112.0, 76.0]),
        (90.0, [146.0, 142.0, 138.0]),
        (150.0, [236.0, 238.0, 242.0]),
    ];
    const WATER: [(f32, [f32; 3]); 3] = [
        (-30.0, [32.0, 68.0, 112.0]),
        (-6.0, [50.0, 108.0, 156.0]),
        (0.0, [116.0, 176.0, 188.0]),
    ];
    let stops: &[(f32, [f32; 3])] = if height < 0.0 { &WATER } else { &LAND };
    let mut color = [0.0; 3];
    let mut below: Option<(f32, [f32; 3])> = None;
    for &(at, stop) in stops {
        color = match below {
            Some((from, low)) if height < at => {
                let t = ((height - from) / (at - from)).clamp(0.0, 1.0);
                [0, 1, 2].map(|i| low[i] + (stop[i] - low[i]) * t)
            }
            _ => stop,
        };
        if height < at {
            break;
        }
        below = Some((at, stop));
    }
    // Steep ground above water shows rock.
    let rock = ((0.82 - normal.y) / 0.2).clamp(0.0, 1.0);
    if height >= 0.0 {
        color = [0, 1, 2].map(|i| color[i] + ([128.0, 120.0, 112.0][i] - color[i]) * rock);
    }
    lit(color, normal)
}

/// A colour with the light of the pictures, from the north-west, on a surface with `normal`.
fn lit(color: [f32; 3], normal: Vec3) -> [u8; 3] {
    let sun = Vec3::new(-1.0, 1.4, -1.0).normalize();
    let light = 0.45 + 0.75 * normal.dot(sun).max(0.0);
    color.map(|c| (c * light).clamp(0.0, 255.0) as u8)
}

/// [`surface_color`] of ground that may be painted.
pub fn ground_color(height: f32, normal: Vec3, painted: Option<Surface>) -> [u8; 3] {
    match painted {
        Some(surface) => lit(surface.color().map(f32::from), normal),
        None => surface_color(height, normal),
    }
}

/// The map seen from straight above, between the world positions `min` and `max` (`[x, z]`,
/// metres). +X is to the right and +Z is down. Labelled grid lines give world coordinates.
pub fn top_down(
    terrain: &Terrain,
    min: [f64; 2],
    max: [f64; 2],
    width: u32,
    height: u32,
    water: Option<&Terrain>,
    surfaces: Option<&Surfaces>,
) -> Picture {
    let cell = f64::from(terrain.cell_size());
    let scale = [
        (max[0] - min[0]) / f64::from(width.max(1)),
        (max[1] - min[1]) / f64::from(height.max(1)),
    ];
    // Samples skipped between shading neighbours when a pixel covers several cells.
    let step = (scale[0] / cell).floor().max(1.0) as i32;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for py in 0..height {
        for px in 0..width {
            let x = min[0] + (f64::from(px) + 0.5) * scale[0];
            let z = min[1] + (f64::from(py) + 0.5) * scale[1];
            let (ix, iz) = ((x / cell).round() as i32, (z / cell).round() as i32);
            let color = terrain.sample(ix, iz).map_or(SEA_COLOR, |h| {
                let normal = normal_from(
                    |sx, sz| terrain.sample(sx * step, sz * step),
                    ix.div_euclid(step),
                    iz.div_euclid(step),
                    (cell * f64::from(step)) as f32,
                );
                match water.and_then(|w| w.sample(ix, iz)) {
                    Some(level) if level > h => water_color(level - h),
                    _ => ground_color(h, normal, surfaces.and_then(|s| s.sample(ix, iz))),
                }
            });
            rgb.extend(color);
        }
    }
    let mut picture = Picture {
        width,
        height,
        rgb,
        grid_spacing: spacing(scale[0].max(scale[1]) * 90.0),
    };
    grid(&mut picture, min, scale);
    picture
}

/// sRGB colour of a road surface.
pub fn road_color(material: Material) -> [u8; 3] {
    match material {
        Material::Asphalt => [74, 74, 80],
        Material::Footpath => [172, 140, 102],
        Material::Marking => [232, 232, 224],
        Material::Sidewalk => [188, 186, 180],
        Material::Island => [104, 146, 72],
        Material::Concrete => [150, 148, 142],
        Material::Skirt => [108, 116, 80],
    }
}

/// Draws the roads of `document` on a picture made by [`top_down`] for the same area. Higher
/// surfaces cover lower ones.
pub fn draw_roads(picture: &mut Picture, min: [f64; 2], max: [f64; 2], document: &Document) {
    let mut triangles = Vec::new();
    let parts = document
        .surfaces()
        .over_roads(&document.road_geometry().meshes);
    for ((material, paint), mesh) in &parts {
        let color = paint.map_or_else(|| road_color(*material), Surface::color);
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|i| mesh.positions.get(i as usize).copied());
            let (Some(a), Some(b), Some(c)) = (a, b, c) else {
                continue;
            };
            triangles.push((a[1] + b[1] + c[1], color, [a, b, c]));
        }
    }
    // Paint lies 2 cm over its road, so it stays on top of it.
    triangles.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, color, corners) in triangles {
        let polygon = corners.map(|p| [p[0] as f32, p[2] as f32]);
        fill_polygon(picture, min, max, &polygon, color, 255);
    }
}

/// sRGB colours of the outlines of zones and bounds, and of the start.
pub const ZONE_COLOR: [u8; 3] = [255, 214, 64];
pub const BOUNDS_COLOR: [u8; 3] = [255, 84, 64];
pub const START_COLOR: [u8; 3] = [72, 232, 120];

/// Metres from the tail to the tip of the arrow that shows the start.
const START_LENGTH: f64 = 6.0;

/// The arrow that shows a start, as corners `[x, z]`: it points where play starts looking.
pub fn start_arrow(start: Start) -> [[f64; 2]; 4] {
    let half = START_LENGTH as f32 / 2.0;
    [
        [0.0, half],
        [-half * 0.7, -half],
        [0.0, -half * 0.5],
        [half * 0.7, -half],
    ]
    .map(|local| to_world(start.position, start.yaw, local))
}

/// Draws the bounds, the zones with their ids and the start on a picture made by [`top_down`] for
/// the same area.
pub fn draw_places(picture: &mut Picture, min: [f64; 2], max: [f64; 2], places: &Places) {
    let scale = [
        f64::from(picture.width) / (max[0] - min[0]),
        f64::from(picture.height) / (max[1] - min[1]),
    ];
    let pixel = |p: [f64; 2]| [0, 1].map(|a| (p[a] - min[a]) * scale[a]);
    for zone in places.zones() {
        let corners: Vec<_> = zone.points.iter().map(|p| pixel(*p)).collect();
        outline(picture, &corners, ZONE_COLOR);
    }
    if let Some(bounds) = places.bounds() {
        let corners: Vec<_> = bounds.iter().map(|p| pixel(*p)).collect();
        outline(picture, &corners, BOUNDS_COLOR);
    }
    for zone in places.zones() {
        let count = zone.points.len() as f64;
        let sum = zone
            .points
            .iter()
            .fold([0.0; 2], |s, p| [s[0] + p[0], s[1] + p[1]]);
        let [x, y] = pixel(sum.map(|v| v / count));
        label(picture, x as i64, y as i64, &zone.id.to_string());
    }
    if let Some(start) = places.start() {
        let arrow = start_arrow(start).map(|p| p.map(|c| c as f32));
        draw_footprint(picture, min, max, &arrow, START_COLOR);
    }
}

/// Draws a polygon of world `[x, z]` positions on a picture made by [`top_down`] for the same
/// area: filled, with a darker outline.
pub fn draw_footprint(
    picture: &mut Picture,
    min: [f64; 2],
    max: [f64; 2],
    polygon: &[[f32; 2]],
    color: [u8; 3],
) {
    let scale = [
        f64::from(picture.width) / (max[0] - min[0]),
        f64::from(picture.height) / (max[1] - min[1]),
    ];
    let points: Vec<[f64; 2]> = polygon
        .iter()
        .map(|p| [0, 1].map(|a| (f64::from(p[a]) - min[a]) * scale[a]))
        .collect();
    fill_polygon(picture, min, max, polygon, color, 220);
    outline(picture, &points, color.map(|c| c / 3));
}

/// Draws the edges between corners given in pixels.
fn outline(picture: &mut Picture, points: &[[f64; 2]], color: [u8; 3]) {
    for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
        let length = (b[0] - a[0]).abs().max((b[1] - a[1]).abs());
        // Far longer than the picture only if the polygon is mostly outside it.
        let steps = length.ceil().clamp(1.0, 8192.0) as u32;
        for i in 0..=steps {
            let t = f64::from(i) / f64::from(steps);
            let x = a[0] + (b[0] - a[0]) * t;
            let y = a[1] + (b[1] - a[1]) * t;
            blend(picture, x.floor() as i64, y.floor() as i64, color, 255);
        }
    }
}

fn fill_polygon(
    picture: &mut Picture,
    min: [f64; 2],
    max: [f64; 2],
    polygon: &[[f32; 2]],
    color: [u8; 3],
    alpha: u16,
) {
    let scale = [
        f64::from(picture.width) / (max[0] - min[0]),
        f64::from(picture.height) / (max[1] - min[1]),
    ];
    let points: Vec<[f64; 2]> = polygon
        .iter()
        .map(|p| [0, 1].map(|a| (f64::from(p[a]) - min[a]) * scale[a]))
        .collect();
    let edges = || points.iter().zip(points.iter().cycle().skip(1));
    let rows = points.iter().fold([f64::MAX, f64::MIN], |r, p| {
        [r[0].min(p[1]), r[1].max(p[1])]
    });
    let first = rows[0].floor().max(0.0) as i64;
    let last = rows[1].ceil().min(f64::from(picture.height)) as i64;
    for y in first..last {
        let row = y as f64 + 0.5;
        let mut crossings: Vec<f64> = edges()
            .filter(|(a, b)| (a[1] > row) != (b[1] > row))
            .map(|(a, b)| a[0] + (b[0] - a[0]) * (row - a[1]) / (b[1] - a[1]))
            .collect();
        crossings.sort_by(f64::total_cmp);
        for pair in crossings.as_chunks::<2>().0 {
            let [from, to] = pair.map(|x| x.round().clamp(0.0, f64::from(picture.width)) as i64);
            for x in from..to {
                blend(picture, x, y, color, alpha);
            }
        }
    }
}

/// The first of 1, 2, 5, 10, 20, ... that is at least `wanted`.
fn spacing(wanted: f64) -> f64 {
    let decade = 10f64.powf(wanted.max(1.0).log10().floor());
    [1.0, 2.0, 5.0]
        .into_iter()
        .map(|m| m * decade)
        .find(|s| *s >= wanted)
        .unwrap_or(10.0 * decade)
}

/// Draws the grid lines and their coordinates: X along the top, Z along the left.
fn grid(picture: &mut Picture, min: [f64; 2], scale: [f64; 2]) {
    let spacing = picture.grid_spacing;
    let size = [picture.width, picture.height];
    for axis in 0..2 {
        // Adding zero turns a negative zero, which would be labelled "-0", into zero.
        let mut line = (min[axis] / spacing).ceil() * spacing + 0.0;
        loop {
            let at = ((line - min[axis]) / scale[axis]) as i64;
            if !(0..i64::from(size[axis])).contains(&at) {
                break;
            }
            for other in 0..i64::from(size[1 - axis]) {
                let (x, y) = if axis == 0 { (at, other) } else { (other, at) };
                blend(picture, x, y, [255, 255, 255], 70);
            }
            let (x, y) = if axis == 0 { (at + 3, 3) } else { (3, at + 3) };
            // Keep the corner for neither axis, where two labels would overlap.
            if at > 24 {
                label(picture, x, y, &format!("{line:.0}"));
            }
            line += spacing;
        }
    }
}

fn blend(picture: &mut Picture, x: i64, y: i64, color: [u8; 3], alpha: u16) {
    if x < 0 || y < 0 || x >= i64::from(picture.width) || y >= i64::from(picture.height) {
        return;
    }
    let start = (y as usize * picture.width as usize + x as usize) * 3;
    if let Some(pixel) = picture.rgb.get_mut(start..start + 3) {
        for (channel, new) in pixel.iter_mut().zip(color) {
            *channel = ((u16::from(*channel) * (255 - alpha) + u16::from(new) * alpha) / 255) as u8;
        }
    }
}

/// Digits and minus sign, 3 by 5 pixels, one bit per pixel from the top left.
fn label(picture: &mut Picture, x: i64, y: i64, text: &str) {
    const DIGITS: [u16; 10] = [
        0b111_101_101_101_111,
        0b010_110_010_010_111,
        0b111_001_111_100_111,
        0b111_001_111_001_111,
        0b101_101_111_001_001,
        0b111_100_111_001_111,
        0b111_100_111_101_111,
        0b111_001_001_001_001,
        0b111_101_111_101_111,
        0b111_101_111_001_111,
    ];
    let glyphs: Vec<u16> = text
        .chars()
        .filter_map(|c| match c {
            '-' => Some(0b000_000_111_000_000),
            _ => c.to_digit(10).and_then(|d| DIGITS.get(d as usize).copied()),
        })
        .collect();
    // A dark backing, then the glyphs at twice their size.
    for dy in -1..11 {
        for dx in -1..(8 * glyphs.len() as i64) {
            blend(picture, x + dx, y + dy, [0, 0, 0], 150);
        }
    }
    for (n, glyph) in glyphs.iter().enumerate() {
        for dy in 0..10 {
            for dx in 0..6 {
                if glyph & (1 << (14 - (dy / 2 * 3 + dx / 2))) != 0 {
                    blend(picture, x + n as i64 * 8 + dx, y + dy, [255, 255, 255], 255);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, query};

    #[test]
    fn land_and_empty_sea_appear_where_they_are() {
        let terrain = demo::hills(64, 3);
        let picture = top_down(&terrain, [0.0, 0.0], [128.0, 64.0], 128, 64, None, None);
        assert_eq!(picture.rgb.len(), 128 * 64 * 3);
        let pixel = |x: usize, y: usize| picture.rgb.get((y * 128 + x) * 3..(y * 128 + x) * 3 + 3);
        // Away from grid lines and labels: the east half was never painted.
        assert_eq!(pixel(115, 41), Some(&SEA_COLOR[..]));
        assert_ne!(pixel(31, 41), Some(&SEA_COLOR[..]));
        let summary = query::summary(&terrain);
        assert!(summary.is_some_and(|s| s.min == [0.0, 0.0] && s.max == [64.0, 64.0]));
    }
}
