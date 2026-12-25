//! Places with a meaning for the game: where play starts, how far it reaches, and named zones.
//! They change nothing of the map itself.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::command::{CommandError, within};
use crate::terrain::MAX_COORDINATE;

/// Most zones on one map.
pub const MAX_ZONES: usize = 1024;
/// Most corners of a zone or of the bounds.
pub const MAX_CORNERS: usize = 512;
/// Longest name of a zone in characters.
pub const MAX_ZONE_NAME: usize = 64;
/// Smallest area of a zone or of the bounds in square metres.
const MIN_AREA: f64 = 1.0;

/// Where the player starts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// World position `[x, z]` in metres.
    pub position: [f64; 2],
    /// Degrees around +Y: 0 faces +Z, 90 faces +X.
    pub yaw: f64,
}

/// An area with a name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub id: u64,
    pub name: String,
    /// The corners `[x, z]`, without repeating the first.
    pub points: Vec<[f64; 2]>,
}

/// The start, the bounds and the zones of a map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Places {
    pub(crate) start: Option<Start>,
    pub(crate) bounds: Option<Vec<[f64; 2]>>,
    pub(crate) zones: BTreeMap<u64, Zone>,
}

impl Places {
    pub fn start(&self) -> Option<Start> {
        self.start
    }

    /// The outline play should stay inside, if there is one.
    pub fn bounds(&self) -> Option<&[[f64; 2]]> {
        self.bounds.as_deref()
    }

    /// The zones in the order of their ids.
    pub fn zones(&self) -> impl Iterator<Item = &Zone> {
        self.zones.values()
    }

    pub fn zone(&self, id: u64) -> Option<&Zone> {
        self.zones.get(&id)
    }

    /// The smallest zone at a position, which is the most specific one where they overlap.
    pub fn zone_at(&self, position: [f64; 2]) -> Option<&Zone> {
        self.zones()
            .filter(|zone| contains(&zone.points, position))
            .min_by(|a, b| area(&a.points).total_cmp(&area(&b.points)))
    }

    /// Checks what a file holds as strictly as the commands do.
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        if let Some(start) = self.start {
            check_position(start.position)?;
            within("yaw", start.yaw, 0.0, 360.0)?;
        }
        if let Some(points) = &self.bounds {
            check_outline(points)?;
        }
        if self.zones.len() > MAX_ZONES {
            return Err(CommandError::TooManyZones);
        }
        for (id, zone) in &self.zones {
            if *id != zone.id {
                return Err(CommandError::UnknownZone(*id));
            }
            check_name(&zone.name)?;
            check_outline(&zone.points)?;
        }
        Ok(())
    }
}

pub(crate) fn check_position(position: [f64; 2]) -> Result<(), CommandError> {
    position
        .into_iter()
        .try_for_each(|v| within("position", v, -MAX_COORDINATE, MAX_COORDINATE))
}

pub(crate) fn check_name(name: &str) -> Result<(), CommandError> {
    let length = name.chars().count();
    let clean = name.trim() == name && !name.chars().any(char::is_control);
    match clean && (1..=MAX_ZONE_NAME).contains(&length) {
        true => Ok(()),
        false => Err(CommandError::ZoneName),
    }
}

/// Signed area; the sign tells which way round the corners go.
fn signed_area(points: &[[f64; 2]]) -> f64 {
    let next = points.iter().cycle().skip(1);
    let twice: f64 = points
        .iter()
        .zip(next)
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum();
    twice / 2.0
}

/// Area of an outline in square metres.
pub fn area(points: &[[f64; 2]]) -> f64 {
    signed_area(points).abs()
}

/// Whether a position lies inside an outline.
pub fn contains(points: &[[f64; 2]], [x, z]: [f64; 2]) -> bool {
    let next = points.iter().cycle().skip(1);
    let crossings = points.iter().zip(next).filter(|(a, b)| {
        (a[1] > z) != (b[1] > z) && x < a[0] + (b[0] - a[0]) * (z - a[1]) / (b[1] - a[1])
    });
    crossings.count() % 2 == 1
}

/// Whether two edges have a point in common.
fn touch(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let side = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        let turn = (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
        if turn.abs() < 1e-9 {
            0
        } else {
            turn.signum() as i8
        }
    };
    let between = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (0..2).all(|i| r[i] >= p[i].min(q[i]) && r[i] <= p[i].max(q[i]))
    };
    let (c1, d1) = (side(a, b, c), side(a, b, d));
    let (a1, b1) = (side(c, d, a), side(c, d, b));
    (c1 != d1 && a1 != b1)
        || (c1 == 0 && between(a, b, c))
        || (d1 == 0 && between(a, b, d))
        || (a1 == 0 && between(c, d, a))
        || (b1 == 0 && between(c, d, b))
}

/// Refuses outlines that are too small, too detailed or that cross or touch themselves.
pub(crate) fn check_outline(points: &[[f64; 2]]) -> Result<(), CommandError> {
    if !(3..=MAX_CORNERS).contains(&points.len()) {
        return Err(CommandError::OutlineCorners);
    }
    points.iter().try_for_each(|p| check_position(*p))?;
    let edges: Vec<_> = points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
        .collect();
    let crossed = edges.iter().enumerate().any(|(i, &(a, b))| {
        edges.iter().enumerate().skip(i + 2).any(|(j, &(c, d))| {
            // The last edge ends where the first begins.
            !(i == 0 && j + 1 == edges.len()) && touch(a, b, c, d)
        })
    });
    if crossed || edges.iter().any(|(a, b)| a == b) || area(points) < MIN_AREA {
        return Err(CommandError::OutlineShape);
    }
    Ok(())
}
