//! Small 2D geometry helpers in the (x, z) plane.

use crate::stroke::Point;

pub(crate) fn pt(x: f64, z: f64) -> Point {
    Point { x, z }
}

pub(crate) fn add(a: Point, b: Point) -> Point {
    pt(a.x + b.x, a.z + b.z)
}

pub(crate) fn sub(a: Point, b: Point) -> Point {
    pt(a.x - b.x, a.z - b.z)
}

pub(crate) fn scale(a: Point, s: f64) -> Point {
    pt(a.x * s, a.z * s)
}

pub(crate) fn neg(a: Point) -> Point {
    pt(-a.x, -a.z)
}

/// `a + d * s`.
pub(crate) fn along(a: Point, d: Point, s: f64) -> Point {
    pt(a.x + d.x * s, a.z + d.z * s)
}

pub(crate) fn lerp(a: Point, b: Point, t: f64) -> Point {
    pt(a.x + (b.x - a.x) * t, a.z + (b.z - a.z) * t)
}

pub(crate) fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.z * b.z
}

pub(crate) fn cross(a: Point, b: Point) -> f64 {
    a.x * b.z - a.z * b.x
}

pub(crate) fn len(a: Point) -> f64 {
    a.x.hypot(a.z)
}

pub(crate) fn dist(a: Point, b: Point) -> f64 {
    len(sub(a, b))
}

/// Unit vector, or +x for a zero vector.
pub(crate) fn unit(a: Point) -> Point {
    let l = len(a);
    if l > 1e-12 {
        scale(a, 1.0 / l)
    } else {
        pt(1.0, 0.0)
    }
}

/// Quarter turn towards increasing `atan2(z, x)`. Seen from above (Y up) this
/// is the right-hand side of a traveller heading along `d`.
pub(crate) fn perp(d: Point) -> Point {
    pt(-d.z, d.x)
}

pub(crate) fn angle(d: Point) -> f64 {
    d.z.atan2(d.x)
}

pub(crate) fn polar(center: Point, radius: f64, a: f64) -> Point {
    pt(center.x + radius * a.cos(), center.z + radius * a.sin())
}

/// Parameters `(t, s)` with `p + t*d == q + s*e`, or `None` for parallel lines.
pub(crate) fn line_hit(p: Point, d: Point, q: Point, e: Point) -> Option<(f64, f64)> {
    let den = cross(d, e);
    if den.abs() < 1e-9 {
        return None;
    }
    let w = sub(q, p);
    Some((cross(w, e) / den, cross(w, d) / den))
}

/// Parameters along both segments where they cross (ends included).
pub(crate) fn segment_hit(a: Point, b: Point, c: Point, d: Point) -> Option<(f64, f64)> {
    let (t, s) = line_hit(a, sub(b, a), c, sub(d, c))?;
    let inside = |v: f64| (-1e-9..=1.0 + 1e-9).contains(&v);
    (inside(t) && inside(s)).then_some((t, s))
}

/// Closest point of the polyline to `p`: distance, arc length there, the point.
pub(crate) fn project(poly: &[Point], p: Point) -> (f64, f64, Point) {
    let mut best = (f64::INFINITY, 0.0, p);
    let mut run = 0.0;
    for w in poly.windows(2) {
        let d = sub(w[1], w[0]);
        let l = len(d);
        let t = if l > 0.0 {
            (dot(sub(p, w[0]), d) / (l * l)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let foot = lerp(w[0], w[1], t);
        let gap = dist(foot, p);
        if gap < best.0 {
            best = (gap, run + t * l, foot);
        }
        run += l;
    }
    best
}

pub(crate) fn length_of(poly: &[Point]) -> f64 {
    poly.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// Point and unit travel direction at arc length `s` (clamped).
pub(crate) fn frame_at(poly: &[Point], s: f64) -> (Point, Point) {
    let mut run = 0.0;
    let count = poly.len().saturating_sub(1);
    for (i, w) in poly.windows(2).enumerate() {
        let l = dist(w[0], w[1]);
        if s <= run + l || i + 1 == count {
            let t = if l > 0.0 {
                ((s - run) / l).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return (lerp(w[0], w[1], t), unit(sub(w[1], w[0])));
        }
        run += l;
    }
    (poly.first().copied().unwrap_or(pt(0.0, 0.0)), pt(1.0, 0.0))
}

/// A centre line whose travel direction turns continuously along it.
pub(crate) struct Path {
    line: Vec<Point>,
    dirs: Vec<Point>,
}

impl Path {
    /// `start` and `end` are the exact travel directions at the two ends.
    pub(crate) fn new(line: Vec<Point>, start: Point, end: Point) -> Self {
        let mut dirs = vertex_directions(&line);
        if let Some(first) = dirs.first_mut() {
            *first = start;
        }
        if let Some(last) = dirs.last_mut() {
            *last = end;
        }
        Self { line, dirs }
    }

    pub(crate) fn length(&self) -> f64 {
        length_of(&self.line)
    }

    /// Point and unit travel direction at arc length `s` (clamped).
    pub(crate) fn frame_at(&self, s: f64) -> (Point, Point) {
        let mut run = 0.0;
        let count = self.line.len().saturating_sub(1);
        for (i, (w, d)) in self.line.windows(2).zip(self.dirs.windows(2)).enumerate() {
            let l = dist(w[0], w[1]);
            if s <= run + l || i + 1 == count {
                let t = if l > 0.0 {
                    ((s - run) / l).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return (lerp(w[0], w[1], t), unit(lerp(d[0], d[1], t)));
            }
            run += l;
        }
        frame_at(&self.line, s)
    }
}

/// Unit direction at every vertex of a polyline.
pub(crate) fn vertex_directions(poly: &[Point]) -> Vec<Point> {
    (0..poly.len())
        .map(|i| {
            let prev = poly[i.saturating_sub(1)];
            let next = poly[(i + 1).min(poly.len() - 1)];
            unit(sub(next, prev))
        })
        .collect()
}

/// Polyline shifted sideways by `offset(i)` along `perp` of the travel direction.
pub(crate) fn offset(poly: &[Point], offset: impl Fn(usize) -> f64) -> Vec<Point> {
    vertex_directions(poly)
        .into_iter()
        .enumerate()
        .map(|(i, d)| along(poly[i], perp(d), offset(i)))
        .collect()
}

pub(crate) fn cubic(c: [Point; 4], t: f64) -> Point {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    pt(
        (0..4).map(|i| c[i].x * w[i]).sum(),
        (0..4).map(|i| c[i].z * w[i]).sum(),
    )
}

pub(crate) fn quadratic(a: Point, c: Point, b: Point, t: f64) -> Point {
    lerp(lerp(a, c, t), lerp(c, b, t), t)
}

/// Smallest (min, max) box around the points; inverted when there are none.
pub(crate) fn bounding_box(points: &[Point]) -> (Point, Point) {
    points.iter().fold(
        (
            pt(f64::INFINITY, f64::INFINITY),
            pt(f64::NEG_INFINITY, f64::NEG_INFINITY),
        ),
        |(lo, hi), p| {
            (
                pt(lo.x.min(p.x), lo.z.min(p.z)),
                pt(hi.x.max(p.x), hi.z.max(p.z)),
            )
        },
    )
}

/// Signed area of a closed polygon.
pub(crate) fn area(poly: &[Point]) -> f64 {
    (0..poly.len())
        .map(|i| cross(poly[i], poly[(i + 1) % poly.len()]))
        .sum::<f64>()
        * 0.5
}

/// True when no two non-adjacent edges of the closed polygon touch.
pub(crate) fn is_simple(poly: &[Point]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if segment_hit(poly[i], poly[(i + 1) % n], poly[j], poly[(j + 1) % n]).is_some() {
                return false;
            }
        }
    }
    true
}

/// Removes consecutive (and wrap-around) near-duplicate vertices.
pub(crate) fn dedup_closed<T: Copy>(poly: &mut Vec<T>, at: impl Fn(&T) -> Point) {
    poly.dedup_by(|a, b| dist(at(a), at(b)) < 1e-4);
    while poly.len() > 1 && dist(at(&poly[0]), at(&poly[poly.len() - 1])) < 1e-4 {
        poly.pop();
    }
}

/// Convex hull (monotone chain), as indices into `points`.
pub(crate) fn convex_hull(points: &[Point]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&a, &b| {
        points[a]
            .x
            .total_cmp(&points[b].x)
            .then(points[a].z.total_cmp(&points[b].z))
    });
    let mut hull: Vec<usize> = Vec::new();
    for pass in 0..2 {
        let start = hull.len();
        for &i in &order {
            while hull.len() >= start + 2 {
                let (a, b) = (points[hull[hull.len() - 2]], points[hull[hull.len() - 1]]);
                if cross(sub(b, a), sub(points[i], a)) > 1e-9 {
                    break;
                }
                hull.pop();
            }
            hull.push(i);
        }
        hull.pop();
        if pass == 0 {
            order.reverse();
        }
    }
    hull
}

/// Ear-clipping triangulation of a simple polygon.
pub(crate) fn triangulate(poly: &[Point]) -> Vec<[usize; 3]> {
    let sign = area(poly).signum();
    let mut left: Vec<usize> = (0..poly.len()).collect();
    let mut out = Vec::new();
    while left.len() > 3 {
        let n = left.len();
        let ear = (0..n).find(|&i| {
            let ids = [left[(i + n - 1) % n], left[i], left[(i + 1) % n]];
            let [a, b, c] = ids.map(|k| poly[k]);
            if cross(sub(b, a), sub(c, a)) * sign <= 1e-12 {
                return false;
            }
            left.iter().all(|&k| {
                let p = poly[k];
                ids.contains(&k)
                    || [(a, b), (b, c), (c, a)]
                        .iter()
                        .any(|&(u, v)| cross(sub(v, u), sub(p, u)) * sign < 0.0)
            })
        });
        // Only collinear leftovers have no ear; drop one vertex and go on.
        let i = ear.unwrap_or(0);
        if ear.is_some() {
            out.push([left[(i + n - 1) % n], left[i], left[(i + 1) % n]]);
        }
        left.remove(i);
    }
    if left.len() == 3 {
        out.push([left[0], left[1], left[2]]);
    }
    out
}

/// Cuts out the loops an offset polyline makes on the inside of tight bends.
pub(crate) fn remove_loops(poly: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = poly.to_vec();
    let mut i = 0;
    while i + 3 < out.len() {
        let hit = (i + 2..out.len() - 1)
            .rev()
            .find_map(|j| segment_hit(out[i], out[i + 1], out[j], out[j + 1]).map(|(t, _)| (j, t)));
        if let Some((j, t)) = hit {
            let p = lerp(out[i], out[i + 1], t);
            out.splice(i + 1..=j, [p]);
        }
        i += 1;
    }
    out
}
