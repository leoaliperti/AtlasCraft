//! Turns a stroke into evenly spaced dabs and applies them to the terrain.

use std::collections::BTreeSet;

use crate::command::{CommandError, Mode, Shape, Stroke};
use crate::terrain::{CHUNK_SAMPLES, ChunkKey, MAX_CHUNKS, Terrain, locate};

/// Distance between dabs as a part of the radius (or of a cell, for tiny brushes).
const SPACING: f64 = 0.25;
/// Metres one dab of full strength raises or lowers.
const RAISE_STEP: f32 = 1.0;
/// Most samples one command may visit, which bounds the time it takes.
const MAX_VISITS: f64 = 200_000_000.0;

/// Where a stroke ended, so that the next command can continue it.
#[derive(Clone, Debug)]
pub(crate) struct Tail {
    stroke: Stroke,
    last: [f64; 2],
    /// Distance travelled since the last dab.
    since_dab: f64,
    target: f32,
}

/// Applies `stroke` to `terrain`, noting every chunk written in `touched`. On an error the
/// terrain is partly painted, so callers work on a copy.
pub(crate) fn paint(
    terrain: &mut Terrain,
    stroke: &Stroke,
    previous: Option<&Tail>,
    touched: &mut BTreeSet<ChunkKey>,
    surface: &Terrain,
) -> Result<Tail, CommandError> {
    stroke.validate()?;
    let previous = match stroke.continues {
        true => Some(
            previous
                .filter(|tail| tail.stroke.same_brush(stroke))
                .ok_or(CommandError::NothingToContinue)?,
        ),
        false => None,
    };
    let cell = f64::from(terrain.cell_size());
    let spacing = (stroke.radius * SPACING).max(cell * SPACING);
    let start = previous
        .map(|tail| tail.last)
        .or(stroke.points.first().copied());
    let Some(mut last) = start else {
        return Err(CommandError::PointCount);
    };

    let length: f64 = std::iter::once(&last)
        .chain(&stroke.points)
        .zip(&stroke.points)
        .map(|(a, b)| distance(*a, *b))
        .sum();
    let side = 2.0 * stroke.radius / cell + 1.0;
    if (length / spacing + 1.0) * side * side > MAX_VISITS {
        return Err(CommandError::StrokeTooLarge);
    }

    let target = match previous {
        Some(tail) => tail.target,
        // What the user sees under the first point, which an object may have levelled.
        None => stroke.height.unwrap_or_else(|| {
            surface
                .height_at(last[0] as f32, last[1] as f32)
                .unwrap_or(0.0)
        }),
    };
    let mut since_dab = match previous {
        Some(tail) => tail.since_dab,
        None => {
            dab(terrain, stroke, last, target, touched)?;
            0.0
        }
    };
    for &point in &stroke.points {
        let segment = distance(last, point);
        let mut along = spacing - since_dab;
        // The tolerance keeps a dab at the very end of a segment from being lost to rounding.
        while along <= segment + 1e-9 {
            let t = if segment > 0.0 { along / segment } else { 0.0 };
            let at = [
                last[0] + (point[0] - last[0]) * t,
                last[1] + (point[1] - last[1]) * t,
            ];
            dab(terrain, stroke, at, target, touched)?;
            along += spacing;
        }
        since_dab = segment - (along - spacing);
        last = point;
    }
    Ok(Tail {
        stroke: Stroke {
            points: Vec::new(),
            ..stroke.clone()
        },
        last,
        since_dab,
        target,
    })
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// How strongly the brush acts at `reach`, the distance from the centre as a part of the radius.
fn weight(reach: f64, hardness: f64) -> f32 {
    if reach >= 1.0 {
        0.0
    } else if reach <= hardness {
        1.0
    } else {
        let t = (reach - hardness) / (1.0 - hardness);
        (1.0 - t * t * (3.0 - 2.0 * t)) as f32
    }
}

/// Average of the painted samples around and including `(ix, iz)`.
fn average(terrain: &Terrain, ix: i32, iz: i32) -> Option<f32> {
    let mut sum = 0.0;
    let mut count = 0u8;
    for z in iz - 1..=iz + 1 {
        for x in ix - 1..=ix + 1 {
            if let Some(height) = terrain.sample(x, z) {
                sum += height;
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum / f32::from(count))
}

fn dab(
    terrain: &mut Terrain,
    stroke: &Stroke,
    centre: [f64; 2],
    target: f32,
    touched: &mut BTreeSet<ChunkKey>,
) -> Result<(), CommandError> {
    let cell = f64::from(terrain.cell_size());
    let strength = stroke.strength as f32;
    let range = |c: f64| {
        let low = ((c - stroke.radius) / cell).ceil() as i32;
        let high = ((c + stroke.radius) / cell).floor() as i32;
        low..=high
    };
    // All new values are computed before any is written, so smoothing has no direction.
    let mut writes = Vec::new();
    for iz in range(centre[1]) {
        for ix in range(centre[0]) {
            let dx = f64::from(ix) * cell - centre[0];
            let dz = f64::from(iz) * cell - centre[1];
            let reach = match stroke.shape {
                Shape::Circle => dx.hypot(dz),
                Shape::Square => dx.abs().max(dz.abs()),
            } / stroke.radius;
            let old = terrain.sample(ix, iz);
            if stroke.mode == Mode::Erase {
                if reach <= 1.0 && old.is_some() {
                    writes.push((ix, iz, None));
                }
                continue;
            }
            let amount = weight(reach, stroke.hardness) * strength;
            if amount <= 0.0 {
                continue;
            }
            let height = old.unwrap_or(0.0);
            let new = match stroke.mode {
                Mode::Raise => Some(height + amount * RAISE_STEP),
                Mode::Lower => Some(height - amount * RAISE_STEP),
                Mode::Flatten => Some(height + (target - height) * amount),
                Mode::Smooth => {
                    old.and_then(|h| Some(h + (average(terrain, ix, iz)? - h) * amount))
                }
                Mode::Erase => None,
            };
            if let Some(new) = new {
                writes.push((ix, iz, Some(new)));
            }
        }
    }
    // Neighbouring samples of a row share a chunk, so look each chunk up once per run.
    let chunk_of = |ix: i32| ix.div_euclid(CHUNK_SAMPLES);
    for run in writes.chunk_by(|a, b| a.1 == b.1 && chunk_of(a.0) == chunk_of(b.0)) {
        let Some(&(ix, iz, _)) = run.first() else {
            continue;
        };
        let (key, _) = locate(ix, iz);
        touched.insert(key);
        let chunk = terrain.chunk_mut(key);
        for &(x, z, height) in run {
            chunk.set(locate(x, z).1, height);
        }
        if terrain.chunk_count() > MAX_CHUNKS {
            return Err(CommandError::MapFull);
        }
    }
    Ok(())
}
