//! Streamlines shaky 2D mouse strokes into clean paths made of long straight
//! lines and wide circular arcs.
//!
//! The pipeline is: clean the raw points, simplify with Ramer-Douglas-Peucker
//! (an absolute tolerance in metres that grows with `strength`, independent of
//! stroke length), then round every corner with a tangent arc.
//!
//! Arcs are as wide as the neighbouring straights allow, without cutting the
//! corner by more than the tolerance, and never tighter than `min_radius`.
//! A corner that cannot fit `min_radius` has its vertex removed, unless that
//! would move the road by more than `max(tolerance, min_radius)` (U-turns,
//! loops, hairpins). Such a corner is kept as a sharp, unrounded joint, after
//! first retrying with a finer simplification.

/// A point in the (x, z) plane, in metres.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub x: f64,
    pub z: f64,
}

/// Tuning for [`streamline`].
pub struct StreamlineOptions {
    /// How aggressively to simplify and round; clamped to `0.0..=1.0`.
    pub strength: f64,
    /// Smallest allowed curve radius in metres. Values that are not finite or
    /// not positive disable rounding and keep straight segments only.
    pub min_radius: f64,
}

/// One piece of a streamlined path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    /// Straight piece from `from` to `to`.
    Line { from: Point, to: Point },
    /// Circular arc centred at `center`. `sweep` is signed in radians,
    /// counter-clockwise positive in the (x, z) plane.
    Arc {
        center: Point,
        radius: f64,
        start_angle: f64,
        sweep: f64,
    },
}

/// Simplification tolerance in metres at strength 0 and at strength 1.
const MIN_TOLERANCE: f64 = 0.3;
const MAX_TOLERANCE: f64 = 8.0;

/// Corners turning less than this (radians) are treated as straight.
const MIN_TURN: f64 = 1e-4;

/// Straight pieces shorter than this (metres) between two arcs are omitted,
/// and `sample` does not emit points closer than this to the path end.
const EPSILON: f64 = 1e-9;

/// Straight length (metres) always left next to each path end, so the path
/// starts and ends with a line holding the exact input point.
const END_MARGIN: f64 = 1e-6;

/// Refuse to emit more than this many samples (protects against absurd
/// `spacing` values that would otherwise allocate without bound).
const MAX_SAMPLES: f64 = 1_000_000.0;

/// Turns raw stroke points into a simplified path of lines and arcs.
///
/// Non-finite points are ignored, consecutive duplicates are removed, and
/// fewer than two distinct points give an empty path. The first and last
/// points of the result equal the first and last cleaned input points. The
/// result never contains NaN and never panics.
pub fn streamline(raw: &[Point], options: &StreamlineOptions) -> Vec<Segment> {
    let strength = if options.strength.is_nan() {
        0.0
    } else {
        options.strength.clamp(0.0, 1.0)
    };
    let min_radius = if options.min_radius.is_finite() {
        options.min_radius.max(0.0)
    } else {
        0.0
    };
    let tolerance = MIN_TOLERANCE + (MAX_TOLERANCE - MIN_TOLERANCE) * strength;

    let points = clean_points(raw);
    if points.len() < 2 {
        return Vec::new();
    }
    // A coarse simplification can leave too few, too uneven vertices to round a
    // tight bend (a U-turn, say). Then try finer ones and keep the attempt
    // with the fewest sharp joints.
    let attempt = |tolerance| round_corners(&rdp(&points, tolerance), min_radius, tolerance);
    let (mut path, mut sharp) = attempt(tolerance);
    let mut finer = tolerance;
    while sharp > 0 && finer > MIN_TOLERANCE {
        finer = (finer * 0.5).max(MIN_TOLERANCE);
        let (other, other_sharp) = attempt(finer);
        if other_sharp < sharp {
            (path, sharp) = (other, other_sharp);
        }
    }
    path
}

/// Resamples `path` into points `spacing` metres apart along the path.
///
/// The first point is the path start, samples sit at multiples of `spacing`,
/// and the path end is always the last point. Returns an empty vector for an
/// empty path, for a non-positive or NaN `spacing`, or when more than one
/// million samples would be needed. Never panics.
pub fn sample(path: &[Segment], spacing: f64) -> Vec<Point> {
    let Some(first) = path.first() else {
        return Vec::new();
    };
    if spacing.is_nan() || spacing <= 0.0 {
        return Vec::new();
    }
    let start = point_at(first, 0.0);
    let total: f64 = path.iter().map(length).sum();
    if !total.is_finite() || total <= 0.0 {
        return vec![start];
    }
    if total / spacing > MAX_SAMPLES {
        return Vec::new();
    }

    let mut out = vec![start];
    let mut segments = path.iter();
    let mut segment = first;
    let mut before = 0.0; // path length preceding `segment`
    let mut k = 1.0;
    while k * spacing < total - EPSILON {
        let pos = k * spacing;
        while before + length(segment) < pos {
            let Some(next) = segments.as_slice().get(1) else {
                break;
            };
            before += length(segment);
            segment = next;
            segments.next();
        }
        out.push(point_at(segment, pos - before));
        k += 1.0;
    }
    if let Some(last) = path.last() {
        out.push(point_at(last, length(last)));
    }
    out
}

/// Drops non-finite points and consecutive duplicates.
fn clean_points(raw: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = raw
        .iter()
        .copied()
        .filter(|p| p.x.is_finite() && p.z.is_finite())
        .collect();
    out.dedup();
    out
}

/// Ramer-Douglas-Peucker simplification, iterative (no recursion depth limit).
/// Always keeps the first and last point.
fn rdp(points: &[Point], tolerance: f64) -> Vec<Point> {
    let last = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[last] = true;

    let mut stack = vec![(0, last)];
    while let Some((first, end)) = stack.pop() {
        let farthest = (first + 1..end)
            .map(|i| (i, distance_to_chord(points[i], points[first], points[end])))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((split, distance)) = farthest
            && distance > tolerance
        {
            keep[split] = true;
            stack.push((first, split));
            stack.push((split, end));
        }
    }

    points
        .iter()
        .zip(keep)
        .filter_map(|(&p, kept)| kept.then_some(p))
        .collect()
}

/// Distance from `p` to the segment `a`-`b`. Measuring to the segment rather
/// than the infinite line keeps strokes that double back on themselves.
fn distance_to_chord(p: Point, a: Point, b: Point) -> f64 {
    let Some(dir) = direction(a, b) else {
        return dist(p, a);
    };
    let along = ((p.x - a.x) * dir.x + (p.z - a.z) * dir.z).clamp(0.0, dist(a, b));
    let foot = Point {
        x: a.x + dir.x * along,
        z: a.z + dir.z * along,
    };
    dist(p, foot)
}

/// A tangent arc rounding one corner, with its two tangent points.
struct Corner {
    entry: Point,
    exit: Point,
    arc: Segment,
}

/// Removes the vertices whose corners cannot be rounded (where that keeps the
/// shape), then emits lines and arcs along what is left. Also returns how many
/// corners stayed sharp.
fn round_corners(poly: &[Point], min_radius: f64, tolerance: f64) -> (Vec<Segment>, usize) {
    if min_radius <= 0.0 {
        return (build_segments(poly, &[]), 0);
    }
    let max_drift = tolerance.max(min_radius);
    // Indices into `poly` of the vertices still in use.
    let mut kept: Vec<usize> = (0..poly.len()).collect();
    loop {
        let points: Vec<Point> = kept.iter().map(|&i| poly[i]).collect();
        let corners: Vec<Option<Corner>> = (1..points.len().saturating_sub(1))
            .map(|i| corner(&points, i, min_radius, tolerance))
            .collect();
        // How far the road moves if `points[i]` is removed, when allowed.
        let drift = |i: usize| {
            if i == 0 || i + 1 >= points.len() || points[i - 1] == points[i + 1] {
                return None;
            }
            let (a, b) = (points[i - 1], points[i + 1]);
            let drift = poly[kept[i - 1] + 1..kept[i + 1]]
                .iter()
                .map(|&p| distance_to_chord(p, a, b))
                .fold(0.0, f64::max);
            (drift <= max_drift).then_some((drift, i))
        };
        // For every failing corner, the least harmful vertex to remove: its
        // own, or a neighbour's to lengthen a short side.
        let mut removable: Vec<(f64, usize)> = corners
            .iter()
            .enumerate()
            .filter(|(_, corner)| corner.is_none())
            .filter_map(|(c, _)| {
                (c..=c + 2)
                    .filter_map(drift)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
            })
            .collect();
        if removable.is_empty() {
            let sharp = corners.iter().filter(|c| c.is_none()).count();
            return (build_segments(&points, &corners), sharp);
        }
        // Least harmful first; never two neighbours in the same pass, since
        // each removal changes the fit of the corners next to it.
        removable.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut remove = vec![false; kept.len()];
        for (_, i) in removable {
            if !remove[i - 1] && !remove[i + 1] {
                remove[i] = true;
            }
        }
        let mut flags = remove.into_iter();
        kept.retain(|_| flags.next() != Some(true));
    }
}

/// Plans the arc rounding the corner at `points[i]` (not an end point).
///
/// Returns `None` when the corner is straight, or when `min_radius` does not
/// fit into half of each neighbouring segment (all of it at a path end).
fn corner(points: &[Point], i: usize, min_radius: f64, tolerance: f64) -> Option<Corner> {
    let (prev, cur, next) = (points[i - 1], points[i], points[i + 1]);
    let d1 = direction(prev, cur)?;
    let d2 = direction(cur, next)?;
    let cross = d1.x * d2.z - d1.z * d2.x;
    let sweep = cross.atan2(d1.x * d2.x + d1.z * d2.z);
    if sweep.abs() < MIN_TURN {
        return None;
    }

    let room = |length: f64, at_end: bool| {
        if at_end {
            length - END_MARGIN
        } else {
            length * 0.5
        }
    };
    let available = room(dist(prev, cur), i == 1).min(room(dist(cur, next), i + 2 == points.len()));
    let half = sweep.abs() * 0.5;
    let widest = available / half.tan();
    if widest.is_nan() || widest < min_radius {
        return None;
    }
    // Radius at which the arc passes `tolerance` metres inside the vertex.
    // (`1/cos - 1`, written to stay accurate for small angles.)
    let gentle = tolerance * half.cos() / (2.0 * (half * 0.5).sin().powi(2));
    let radius = widest.min(gentle.max(min_radius));

    let tangent = radius * half.tan();
    let entry = Point {
        x: cur.x - d1.x * tangent,
        z: cur.z - d1.z * tangent,
    };
    let exit = Point {
        x: cur.x + d2.x * tangent,
        z: cur.z + d2.z * tangent,
    };
    let side = sweep.signum();
    let center = Point {
        x: entry.x - side * d1.z * radius,
        z: entry.z + side * d1.x * radius,
    };
    let finite = [entry, exit, center]
        .iter()
        .all(|p| p.x.is_finite() && p.z.is_finite());
    finite.then(|| Corner {
        entry,
        exit,
        arc: Segment::Arc {
            center,
            radius,
            start_angle: (entry.z - center.z).atan2(entry.x - center.x),
            sweep,
        },
    })
}

/// Assembles the path along `points`; `corners[i]` belongs to `points[i + 1]`.
/// Vertices without a corner arc are joined by plain lines.
fn build_segments(points: &[Point], corners: &[Option<Corner>]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut from = points[0];
    for (i, &vertex) in points.iter().enumerate().skip(1) {
        let corner = corners.get(i - 1).and_then(Option::as_ref);
        let to = corner.map_or(vertex, |c| c.entry);
        if dist(from, to) > EPSILON || (corner.is_none() && from != to) {
            out.push(Segment::Line { from, to });
        }
        from = to;
        if let Some(c) = corner {
            out.push(c.arc);
            from = c.exit;
        }
    }
    out
}

fn dist(a: Point, b: Point) -> f64 {
    (b.x - a.x).hypot(b.z - a.z)
}

/// Unit vector from `a` to `b`, or `None` when zero or not finite.
fn direction(a: Point, b: Point) -> Option<Point> {
    let len = dist(a, b);
    (len.is_finite() && len > 0.0).then_some(Point {
        x: (b.x - a.x) / len,
        z: (b.z - a.z) / len,
    })
}

fn length(segment: &Segment) -> f64 {
    match *segment {
        Segment::Line { from, to } => dist(from, to),
        Segment::Arc { radius, sweep, .. } => radius * sweep.abs(),
    }
}

/// Point at arc length `d` along `segment` (clamped to the segment).
fn point_at(segment: &Segment, d: f64) -> Point {
    let len = length(segment);
    let f = if len > 0.0 {
        (d / len).clamp(0.0, 1.0)
    } else {
        0.0
    };
    match *segment {
        // This form is exact at both ends.
        Segment::Line { from, to } => Point {
            x: from.x * (1.0 - f) + to.x * f,
            z: from.z * (1.0 - f) + to.z * f,
        },
        Segment::Arc {
            center,
            radius,
            start_angle,
            sweep,
        } => {
            let angle = start_angle + sweep * f;
            Point {
                x: center.x + radius * angle.cos(),
                z: center.z + radius * angle.sin(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f64, z: f64) -> Point {
        Point { x, z }
    }

    fn gap(a: Point, b: Point) -> f64 {
        (b.x - a.x).hypot(b.z - a.z)
    }

    fn seg_from(seg: &Segment) -> Point {
        point_at(seg, 0.0)
    }

    fn seg_to(seg: &Segment) -> Point {
        point_at(seg, length(seg))
    }

    /// Largest distance from any raw point to the streamlined path.
    fn deviation(raw: &[Point], path: &[Segment]) -> f64 {
        let dense = sample(path, 0.5);
        raw.iter()
            .map(|&p| {
                dense
                    .windows(2)
                    .map(|w| distance_to_chord(p, w[0], w[1]))
                    .fold(f64::MAX, f64::min)
            })
            .fold(0.0, f64::max)
    }

    fn options(strength: f64, min_radius: f64) -> StreamlineOptions {
        StreamlineOptions {
            strength,
            min_radius,
        }
    }

    /// Two 200 m straights joined by a half circle of radius 20 m.
    fn u_turn() -> Vec<Point> {
        let mut raw: Vec<Point> = (0..100).map(|i| pt(f64::from(i) * 2.0, 0.0)).collect();
        raw.extend((0..32).map(|i| {
            let a = f64::from(i) * 0.1;
            pt(200.0 + 20.0 * a.sin(), 20.0 - 20.0 * a.cos())
        }));
        raw.extend((0..=100).rev().map(|i| pt(f64::from(i) * 2.0, 40.0)));
        raw
    }

    #[test]
    fn long_roads_keep_their_bends() {
        let raw: Vec<Point> = (0..=1000)
            .map(|i| {
                let x = f64::from(i) * 2.0;
                pt(x, 60.0 * (x / 200.0).sin())
            })
            .collect();
        for strength in [0.0, 0.5, 1.0] {
            let path = streamline(&raw, &options(strength, 15.0));
            assert_continuous_and_tangent(&path);
            assert!(deviation(&raw, &path) < 2.0 * MAX_TOLERANCE);
        }
    }

    #[test]
    fn u_turn_survives_and_respects_min_radius() {
        let raw = u_turn();
        for strength in [0.0, 0.5, 1.0] {
            let path = streamline(&raw, &options(strength, 15.0));
            assert_continuous_and_tangent(&path);
            assert!(deviation(&raw, &path) < 10.0);
            assert!(
                path.iter()
                    .all(|s| !matches!(s, Segment::Arc { radius, .. } if *radius < 15.0))
            );
        }
    }

    #[test]
    fn too_tight_shapes_are_kept_sharp_rather_than_erased() {
        let out_and_back = [pt(0.0, 0.0), pt(100.0, 0.0), pt(40.0, 0.0)];
        let path = streamline(&out_and_back, &options(0.5, 15.0));
        assert!(deviation(&out_and_back, &path) < 1e-6);

        let raw = u_turn();
        let path = streamline(&raw, &options(0.5, 100.0));
        assert!(deviation(&raw, &path) < 100.0);
    }

    #[test]
    fn corner_next_to_path_ends_may_use_the_whole_segment() {
        let raw = [pt(0.0, 0.0), pt(20.0, 0.0), pt(20.0, 20.0)];
        let path = streamline(&raw, &options(1.0, 15.0));
        assert_continuous_and_tangent(&path);
        assert!(matches!(path[1], Segment::Arc { radius, .. } if radius >= 15.0));
        assert_eq!(seg_from(&path[0]), raw[0]);
        assert_eq!(seg_to(&path[path.len() - 1]), raw[2]);
    }

    #[test]
    fn gentle_corners_get_wide_arcs() {
        let raw = [pt(0.0, 0.0), pt(500.0, 0.0), pt(1000.0, 50.0)];
        let path = streamline(&raw, &options(0.5, 15.0));
        assert!(matches!(path[1], Segment::Arc { radius, .. } if radius > 500.0));
        assert!(deviation(&raw, &path) <= MAX_TOLERANCE);
    }

    fn unitish(v: Point) -> Point {
        let len = v.x.hypot(v.z);
        if len.is_finite() && len > 0.0 {
            pt(v.x / len, v.z / len)
        } else {
            pt(1.0, 0.0)
        }
    }

    fn tangent_start(seg: &Segment) -> Point {
        match *seg {
            Segment::Line { from, to } => unitish(pt(to.x - from.x, to.z - from.z)),
            Segment::Arc {
                start_angle, sweep, ..
            } => {
                if sweep >= 0.0 {
                    pt(-start_angle.sin(), start_angle.cos())
                } else {
                    pt(start_angle.sin(), -start_angle.cos())
                }
            }
        }
    }

    fn tangent_end(seg: &Segment) -> Point {
        match *seg {
            Segment::Line { from, to } => unitish(pt(to.x - from.x, to.z - from.z)),
            Segment::Arc {
                start_angle, sweep, ..
            } => {
                let a = start_angle + sweep;
                if sweep >= 0.0 {
                    pt(-a.sin(), a.cos())
                } else {
                    pt(a.sin(), -a.cos())
                }
            }
        }
    }

    fn assert_no_nan(path: &[Segment]) {
        for seg in path {
            match *seg {
                Segment::Line { from, to } => {
                    assert!(from.x.is_finite() && from.z.is_finite());
                    assert!(to.x.is_finite() && to.z.is_finite());
                }
                Segment::Arc {
                    center,
                    radius,
                    start_angle,
                    sweep,
                } => {
                    assert!(center.x.is_finite() && center.z.is_finite());
                    assert!(radius.is_finite() && start_angle.is_finite() && sweep.is_finite());
                }
            }
        }
    }

    fn assert_continuous_and_tangent(path: &[Segment]) {
        for pair in path.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            assert!(
                gap(seg_to(a), seg_from(b)) < 1e-6,
                "segments are not continuous"
            );
            let dot = tangent_end(a).x * tangent_start(b).x + tangent_end(a).z * tangent_start(b).z;
            assert!(dot > 1.0 - 1e-6, "kink between segments (dot = {dot})");
        }
    }

    #[test]
    fn degenerate_inputs_give_empty_path() {
        let opts = StreamlineOptions {
            strength: 0.5,
            min_radius: 5.0,
        };
        assert!(streamline(&[], &opts).is_empty());
        assert!(streamline(&[pt(1.0, 2.0)], &opts).is_empty());
        assert!(streamline(&[pt(1.0, 2.0), pt(1.0, 2.0)], &opts).is_empty());
        assert!(
            streamline(
                &[pt(f64::NAN, 0.0), pt(1.0, 2.0), pt(f64::INFINITY, 3.0)],
                &opts
            )
            .is_empty()
        );
        assert!(streamline(&[pt(0.0, 0.0), pt(f64::NAN, 1.0), pt(0.0, 0.0)], &opts).is_empty());
    }

    #[test]
    fn nonfinite_and_duplicate_points_are_cleaned() {
        let raw = vec![
            pt(0.0, 0.0),
            pt(f64::NAN, 5.0),
            pt(4.0, 0.0),
            pt(4.0, 0.0),
            pt(8.0, 3.0),
            pt(f64::INFINITY, 1.0),
        ];
        let opts = StreamlineOptions {
            strength: 0.3,
            min_radius: 1.0,
        };
        let path = streamline(&raw, &opts);
        assert!(!path.is_empty());
        assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
        assert_eq!(seg_to(&path[path.len() - 1]), pt(8.0, 3.0));
        assert_no_nan(&path);
    }

    #[test]
    fn shaky_straight_stroke_becomes_one_line() {
        let mut raw = Vec::new();
        for i in 0..100usize {
            let jitter = 0.04 * ((i * 37) % 11) as f64 / 10.0 - 0.02;
            raw.push(pt(i as f64 * 0.5, jitter));
        }
        let opts = StreamlineOptions {
            strength: 1.0,
            min_radius: 2.0,
        };
        let path = streamline(&raw, &opts);
        assert_eq!(path.len(), 1);
        assert!(matches!(path[0], Segment::Line { .. }));
        assert_eq!(seg_from(&path[0]), raw[0]);
        assert_eq!(seg_to(&path[0]), raw[raw.len() - 1]);
    }

    #[test]
    fn higher_strength_simplifies_more() {
        let mut raw = Vec::new();
        for i in 0..=40usize {
            let a = (i as f64 / 40.0) * std::f64::consts::PI / 2.0;
            raw.push(pt(100.0 * a.cos(), 100.0 * a.sin()));
        }
        let lo = streamline(
            &raw,
            &StreamlineOptions {
                strength: 0.0,
                min_radius: 1.0,
            },
        );
        let hi = streamline(
            &raw,
            &StreamlineOptions {
                strength: 1.0,
                min_radius: 1.0,
            },
        );
        assert!(lo.len() > hi.len());
        assert_no_nan(&lo);
        assert_continuous_and_tangent(&lo);
    }

    #[test]
    fn corner_is_rounded_with_fitting_arc() {
        let raw = vec![pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 10.0)];
        let opts = StreamlineOptions {
            strength: 0.0,
            min_radius: 2.0,
        };
        let path = streamline(&raw, &opts);
        assert_eq!(path.len(), 3);
        assert!(matches!(path[0], Segment::Line { .. }));
        assert!(matches!(path[1], Segment::Arc { radius, .. } if radius >= 2.0));
        assert!(matches!(path[2], Segment::Line { .. }));
        assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
        assert_eq!(seg_to(&path[2]), pt(10.0, 10.0));
        assert_no_nan(&path);
        assert_continuous_and_tangent(&path);
    }

    #[test]
    fn corner_that_cannot_fit_is_dropped() {
        let raw = vec![pt(0.0, 0.0), pt(1.0, 0.0), pt(1.0, 1.0)];
        let opts = StreamlineOptions {
            strength: 0.0,
            min_radius: 1.0,
        };
        let path = streamline(&raw, &opts);
        // tangent length ~1 exceeds half of the 1 m neighbours, so the corner
        // vertex is removed and the path stays straight.
        assert_eq!(path.len(), 1);
        assert!(matches!(path[0], Segment::Line { .. }));
        assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
        assert_eq!(seg_to(&path[0]), pt(1.0, 1.0));
    }

    #[test]
    fn zero_min_radius_keeps_only_straight_segments() {
        let raw = vec![pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 10.0)];
        let opts = StreamlineOptions {
            strength: 0.0,
            min_radius: 0.0,
        };
        let path = streamline(&raw, &opts);
        assert!(path.iter().all(|s| matches!(s, Segment::Line { .. })));
        assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
        assert_eq!(seg_to(&path[path.len() - 1]), pt(10.0, 10.0));
    }

    #[test]
    fn out_of_range_options_are_clamped() {
        let raw = vec![pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 10.0)];
        for strength in [f64::NAN, -3.0, 7.0, f64::INFINITY] {
            for radius in [f64::NAN, -5.0, 0.0, f64::INFINITY] {
                let opts = StreamlineOptions {
                    strength,
                    min_radius: radius,
                };
                let path = streamline(&raw, &opts);
                assert!(!path.is_empty());
                assert_no_nan(&path);
                assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
                assert_eq!(seg_to(&path[path.len() - 1]), pt(10.0, 10.0));
            }
        }
    }

    #[test]
    fn huge_coordinates_never_produce_nan() {
        let raw = vec![pt(-1.0e308, 0.0), pt(1.0e308, 0.0), pt(1.0e308, 1.0e307)];
        let opts = StreamlineOptions {
            strength: 0.5,
            min_radius: 1.0,
        };
        let path = streamline(&raw, &opts);
        assert!(!path.is_empty());
        assert_no_nan(&path);
        assert_eq!(seg_from(&path[0]), pt(-1.0e308, 0.0));
        assert_eq!(seg_to(&path[path.len() - 1]), pt(1.0e308, 1.0e307));
    }

    #[test]
    fn hairpin_corner_is_handled() {
        let raw = vec![pt(0.0, 0.0), pt(10.0, 0.0), pt(-10.0, 0.001)];
        let opts = StreamlineOptions {
            strength: 0.0,
            min_radius: 1.0,
        };
        let path = streamline(&raw, &opts);
        assert!(!path.is_empty());
        assert_no_nan(&path);
        assert_eq!(seg_from(&path[0]), pt(0.0, 0.0));
        assert_eq!(seg_to(&path[path.len() - 1]), pt(-10.0, 0.001));
    }

    #[test]
    fn zigzag_is_continuous_and_tangent_continuous() {
        let raw: Vec<Point> = (0..12usize)
            .map(|i| pt(i as f64 * 4.0, (i as f64) % 2.0 * 3.0))
            .collect();
        let opts = StreamlineOptions {
            strength: 0.0,
            min_radius: 1.0,
        };
        let path = streamline(&raw, &opts);
        assert_no_nan(&path);
        assert_continuous_and_tangent(&path);
        assert_eq!(seg_from(&path[0]), raw[0]);
        assert_eq!(seg_to(&path[path.len() - 1]), raw[raw.len() - 1]);
    }

    #[test]
    fn sample_resamples_a_line() {
        let path = vec![Segment::Line {
            from: pt(0.0, 0.0),
            to: pt(10.0, 0.0),
        }];
        let pts = sample(&path, 3.0);
        assert_eq!(pts.len(), 5);
        assert_eq!(pts[0], pt(0.0, 0.0));
        assert_eq!(pts[pts.len() - 1], pt(10.0, 0.0));
        for pair in pts.windows(2) {
            let d = gap(pair[0], pair[1]);
            assert!(d > 0.0);
            assert!(d <= 3.0 + 1e-9);
        }
        assert!((gap(pts[0], pts[1]) - 3.0).abs() < 1e-9);
    }

    #[test]
    fn sample_edge_cases() {
        let line = vec![Segment::Line {
            from: pt(0.0, 0.0),
            to: pt(2.0, 0.0),
        }];
        assert!(sample(&[], 1.0).is_empty());
        assert!(sample(&line, 0.0).is_empty());
        assert!(sample(&line, -1.0).is_empty());
        assert!(sample(&line, f64::NAN).is_empty());
        let pts = sample(&line, 5.0);
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0], pt(0.0, 0.0));
        assert_eq!(pts[1], pt(2.0, 0.0));
        let pts2 = sample(&line, 1.0);
        assert_eq!(pts2.len(), 3);
        assert_eq!(pts2[2], pt(2.0, 0.0));
    }

    #[test]
    fn sample_follows_arcs() {
        let path = vec![Segment::Arc {
            center: pt(0.0, 0.0),
            radius: 2.0,
            start_angle: 0.0,
            sweep: std::f64::consts::PI,
        }];
        let pts = sample(&path, 1.0);
        assert_eq!(pts.len(), 8);
        for p in &pts {
            let r = (p.x * p.x + p.z * p.z).sqrt();
            assert!((r - 2.0).abs() < 1e-9);
        }
        assert_eq!(pts[0], pt(2.0, 0.0));
    }

    #[test]
    fn sampled_streamline_keeps_endpoints() {
        let raw = vec![pt(0.0, 0.0), pt(10.0, 0.0), pt(10.0, 10.0)];
        let opts = StreamlineOptions {
            strength: 0.5,
            min_radius: 2.0,
        };
        let path = streamline(&raw, &opts);
        let pts = sample(&path, 1.5);
        assert!(!pts.is_empty());
        assert_eq!(pts[0], pt(0.0, 0.0));
        assert_eq!(pts[pts.len() - 1], pt(10.0, 10.0));
    }
}
