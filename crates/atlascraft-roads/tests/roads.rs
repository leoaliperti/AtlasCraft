//! Behaviour of the road graph and the geometry built from it.

use atlascraft_roads::Terrain;
use atlascraft_roads::conform::{Earthworks, Footprint, Grid};
use atlascraft_roads::graph::{
    CornerStyle, Elevation, Network, NodeId, NodeProperties, RoadError, Roundabout, SegmentKind,
    Sidewalk, StrokeSpec, TrafficSide,
};
use atlascraft_roads::junction;
use atlascraft_roads::mesh::Material;
use atlascraft_roads::profile::{ProfileIssue, ProfileOptions, solve};
use atlascraft_roads::roundabout::{self, min_radius};
use atlascraft_roads::scene::{RoadGeometry, build};
use atlascraft_roads::stroke::Point;

type TestResult = Result<(), RoadError>;

fn pt(x: f64, z: f64) -> Point {
    Point { x, z }
}

fn road(forward: u8, backward: u8) -> StrokeSpec {
    StrokeSpec::new(SegmentKind::Road { forward, backward })
}

fn flat(_: f64, _: f64) -> Option<f64> {
    Some(0.0)
}

fn node_near(net: &Network, p: Point) -> Option<NodeId> {
    net.nodes()
        .find(|(_, n)| (n.position.x - p.x).hypot(n.position.z - p.z) < 1.0)
        .map(|(id, _)| id)
}

fn properties(net: &Network, id: NodeId) -> Result<NodeProperties, RoadError> {
    let n = net.node(id)?;
    Ok(NodeProperties {
        level: n.level,
        elevation: n.elevation,
        corner: n.corner,
        sidewalk_left: n.sidewalk_left,
        sidewalk_right: n.sidewalk_right,
    })
}

/// A star of roads leaving the origin at the given angles in degrees.
fn star(angles: &[f64], traffic: TrafficSide, lanes: (u8, u8)) -> Result<Network, RoadError> {
    let mut net = Network::new(traffic);
    for &a in angles {
        let (sin, cos) = a.to_radians().sin_cos();
        let mut spec = road(lanes.0, lanes.1);
        spec.sidewalk_left = Sidewalk::Default;
        spec.sidewalk_right = Sidewalk::Default;
        net.add_stroke(&[pt(0.0, 0.0), pt(80.0 * cos, 80.0 * sin)], &spec)?;
    }
    Ok(net)
}

fn crosses(a: Point, b: Point, c: Point, d: Point) -> bool {
    let side = |p: Point, q: Point, r: Point| (q.x - p.x) * (r.z - p.z) - (q.z - p.z) * (r.x - p.x);
    side(a, b, c) * side(a, b, d) < -1e-9 && side(c, d, a) * side(c, d, b) < -1e-9
}

fn assert_simple(polygon: &[Point]) {
    let n = polygon.len();
    for i in 0..n {
        for j in i + 1..n {
            assert!(
                !crosses(
                    polygon[i],
                    polygon[(i + 1) % n],
                    polygon[j],
                    polygon[(j + 1) % n]
                ),
                "outline crosses itself at edges {i} and {j}"
            );
        }
    }
}

fn signed_area(polygon: &[Point]) -> f64 {
    let n = polygon.len();
    (0..n)
        .map(|i| {
            let (a, b) = (polygon[i], polygon[(i + 1) % n]);
            a.x * b.z - a.z * b.x
        })
        .sum::<f64>()
        * 0.5
}

#[test]
fn crossing_at_the_same_level_makes_a_junction_and_a_bridge_does_not() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(-50.0, 0.0), pt(50.0, 0.0)], &road(1, 1))?;
    net.add_stroke(&[pt(0.0, -50.0), pt(0.0, 50.0)], &road(1, 1))?;
    let centre = node_near(&net, pt(0.0, 0.0)).ok_or(RoadError::UnknownNode)?;
    assert_eq!(net.arms(centre).len(), 4);
    assert_eq!(net.segments().count(), 4);

    let mut over = road(1, 1);
    over.level = 1;
    net.add_stroke(&[pt(20.0, -50.0), pt(20.0, 50.0)], &over)?;
    assert_eq!(net.segments().count(), 5);
    Ok(())
}

#[test]
fn strokes_snap_to_roads_and_nodes_can_be_edited() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, 0.0), pt(100.0, 0.0)], &road(1, 1))?;
    // Stops just short of the road: joins it in a T.
    net.add_stroke(&[pt(50.0, 60.0), pt(50.0, 2.0)], &road(1, 1))?;
    let tee = node_near(&net, pt(50.0, 0.0)).ok_or(RoadError::UnknownNode)?;
    assert_eq!(net.arms(tee).len(), 3);

    let segment = net.arms(tee)[2];
    let added = net.insert_node(segment, pt(50.0, 30.0))?;
    assert_eq!(net.arms(added).len(), 2);
    net.move_node(added, pt(60.0, 30.0))?;
    let count = net.segments().count();
    net.delete_node(added)?;
    assert_eq!(net.segments().count(), count - 1);

    // Dragging a road across another one creates the crossing.
    net.add_stroke(&[pt(0.0, 90.0), pt(100.0, 90.0)], &road(1, 1))?;
    let end = node_near(&net, pt(100.0, 90.0)).ok_or(RoadError::UnknownNode)?;
    net.move_node(end, pt(80.0, -40.0))?;
    assert!(net.nodes().any(|(id, _)| net.arms(id).len() == 4));
    Ok(())
}

#[test]
fn refused_edits_and_hostile_files_change_nothing() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, 0.0), pt(100.0, 0.0)], &road(1, 1))?;
    let before = net.to_json()?;
    let sharp = net.add_stroke(&[pt(0.0, 0.0), pt(100.0, 8.0)], &road(1, 1));
    assert_eq!(sharp, Err(RoadError::ArmsTooClose));
    assert!(
        net.add_stroke(&[pt(0.0, 0.0), pt(f64::NAN, 1.0)], &road(1, 1))
            .is_err()
    );
    assert!(
        net.add_stroke(&[pt(0.0, 9.0), pt(9.0e9, 9.0)], &road(1, 1))
            .is_err()
    );
    assert!(
        net.add_stroke(&[pt(0.0, 9.0), pt(50.0, 9.0)], &road(4, 0))
            .is_err()
    );
    assert_eq!(net.to_json()?, before);

    let loaded = Network::from_json(&before)?;
    assert_eq!(loaded.to_json()?, before);
    for (good, bad) in [
        ("\"forward\":1", "\"forward\":9"),
        ("\"b\":1", "\"b\":77"),
        ("\"x\":100.0", "\"x\":1e300"),
        ("\"next_node\":2", "\"next_node\":0"),
    ] {
        assert!(before.contains(good), "{good}");
        assert!(
            Network::from_json(&before.replacen(good, bad, 1)).is_err(),
            "{bad}"
        );
    }
    Ok(())
}

#[test]
fn square_corner_makes_a_right_angle() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, 0.0), pt(40.0, 5.0), pt(50.0, 60.0)], &road(1, 1))?;
    let bend = node_near(&net, pt(40.0, 5.0)).ok_or(RoadError::UnknownNode)?;
    let mut p = properties(&net, bend)?;
    p.corner = CornerStyle::Square;
    net.set_node(bend, p)?;
    let at = net.node(bend)?.position;
    let dot = (0.0 - at.x) * (50.0 - at.x) + (0.0 - at.z) * (60.0 - at.z);
    assert!(dot.abs() < 1e-6);
    Ok(())
}

#[test]
fn slope_limit_is_respected_and_the_profile_is_continuous() -> TestResult {
    let hill = |x: f64, z: f64| Some(30.0 * (-((x - 100.0).powi(2) + z * z) / 900.0).exp());
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, 0.0), pt(100.0, 0.0), pt(200.0, 0.0)], &road(1, 1))?;
    net.add_stroke(&[pt(100.0, -80.0), pt(100.0, 80.0)], &road(1, 1))?;
    let options = ProfileOptions {
        max_slope: Some(0.1),
    };
    let profile = solve(&net, &hill, options)?;
    assert!(profile.issues.is_empty(), "{:?}", profile.issues);
    let mut dug = 0.0_f64;
    let mut filled = 0.0_f64;
    for (id, segment) in net.segments() {
        let points = &profile.segments[&id];
        assert_eq!(points[0].height, profile.nodes[&segment.a]);
        assert_eq!(points[points.len() - 1].height, profile.nodes[&segment.b]);
        for w in points.windows(2) {
            let run = w[1].distance - w[0].distance;
            assert!((w[1].height - w[0].height).abs() <= 0.1 * run + 1e-3);
        }
        for p in points {
            let diff = p.height - p.ground.unwrap_or(p.height);
            dug = dug.min(diff);
            filled = filled.max(diff);
        }
    }
    // The limit is met with both cuttings and embankments.
    assert!(dug < -3.0 && filled > 3.0);
    Ok(())
}

#[test]
fn impossible_slope_is_reported_with_the_real_grade() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, 0.0), pt(100.0, 0.0)], &road(1, 1))?;
    for (x, height) in [(0.0, 0.0), (100.0, 20.0)] {
        let id = node_near(&net, pt(x, 0.0)).ok_or(RoadError::UnknownNode)?;
        let mut p = properties(&net, id)?;
        p.elevation = Elevation::Fixed(height);
        net.set_node(id, p)?;
    }
    let profile = solve(
        &net,
        &flat,
        ProfileOptions {
            max_slope: Some(0.08),
        },
    )?;
    assert!(matches!(
        profile.issues[..],
        [ProfileIssue::TooSteep { grade, .. }] if (grade - 0.2).abs() < 0.005
    ));
    Ok(())
}

#[test]
fn footpaths_cut_but_never_fill() -> TestResult {
    let bumpy = |x: f64, _: f64| Some(4.0 * (x / 9.0).sin());
    let mut net = Network::default();
    let spec = StrokeSpec::new(SegmentKind::Path { width: 1.5 });
    net.add_stroke(&[pt(0.0, 0.0), pt(150.0, 0.0)], &spec)?;
    let out = build(
        &net,
        &bumpy,
        ProfileOptions {
            max_slope: Some(0.15),
        },
    )?;
    for p in out.profile.segments.values().flatten() {
        assert!(p.height <= p.ground.unwrap_or(p.height) + 1e-6);
    }
    for i in 0..300 {
        let (x, z) = (f64::from(i) * 0.5, f64::from(i % 7) - 3.0);
        let ground = bumpy.height(x, z).unwrap_or(0.0);
        assert!(out.earthworks.apply(x, z, ground) <= ground + 1e-9);
    }
    Ok(())
}

#[test]
fn junction_outlines_never_cross_themselves_and_meet_the_roads() -> TestResult {
    let cases: [&[f64]; 6] = [
        &[0.0, 90.0, 180.0],
        &[0.0, 25.0, 180.0],
        &[0.0, 90.0, 180.0, 270.0],
        &[10.0, 40.0, 75.0, 200.0, 290.0],
        &[0.0, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0],
        &[0.0, 17.0, 34.0],
    ];
    for angles in cases {
        for lanes in [(1, 0), (1, 1), (3, 3)] {
            let net = star(angles, TrafficSide::Right, lanes)?;
            let centre = node_near(&net, pt(0.0, 0.0)).ok_or(RoadError::UnknownNode)?;
            let j = junction::layout(&net, centre)?.ok_or(RoadError::UnknownNode)?;
            assert_eq!(j.arms.len(), angles.len());
            let outline: Vec<Point> = j.polygon.iter().map(|v| v.point).collect();
            assert_simple(&outline);
            // Wide roads a few degrees apart are the only case allowed to degrade.
            let cramped = angles.windows(2).any(|w| w[1] - w[0] < 40.0);
            assert!(cramped || !j.simplified, "{angles:?} {lanes:?}");

            // The road surface starts exactly on the junction outline.
            let out = build(&net, &flat, ProfileOptions::default())?;
            let asphalt = &out.meshes.0[&Material::Asphalt].positions;
            if !j.simplified {
                for v in &outline {
                    assert!(
                        asphalt
                            .iter()
                            .any(|p| (p[0] - v.x).hypot(p[2] - v.z) < 1e-3)
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn roundabout_splits_every_arm_around_an_island_for_either_side() -> TestResult {
    for traffic in [TrafficSide::Right, TrafficSide::Left] {
        let mut net = star(&[0.0, 80.0, 190.0, 275.0], traffic, (1, 1))?;
        let centre = node_near(&net, pt(0.0, 0.0)).ok_or(RoadError::UnknownNode)?;
        let tight = Roundabout::with_radius(min_radius(1) - 0.5);
        assert!(matches!(
            net.set_roundabout(centre, Some(tight)),
            Err(RoadError::Roundabout(_))
        ));
        net.set_roundabout(centre, Some(Roundabout::with_radius(16.0)))?;
        let r = roundabout::layout(&net, centre)?;
        assert_eq!(r.islands.len(), 4);
        assert_eq!(r.branches.len(), 8);
        for island in &r.islands {
            assert_simple(&island.outline);
        }
        // Seen from above (z down the screen) right-hand traffic is anticlockwise,
        // which is a negative area in (x, z).
        let right = traffic == TrafficSide::Right;
        assert_eq!(signed_area(&r.ring) < 0.0, right);
        for b in &r.branches {
            let (start, end) = (b.centerline[0], b.centerline[b.centerline.len() - 1]);
            let on_ring = if b.entry { end } else { start };
            assert!((on_ring.x.hypot(on_ring.z) - 16.0).abs() < 1e-6);
            // Each branch keeps to its side of the arm's centre line.
            let far = if b.entry { start } else { end };
            let next = if b.entry {
                b.centerline[1]
            } else {
                b.centerline[b.centerline.len() - 2]
            };
            let travel = if b.entry {
                pt(next.x - far.x, next.z - far.z)
            } else {
                pt(far.x - next.x, far.z - next.z)
            };
            let side = -travel.z * far.x + travel.x * far.z;
            assert_eq!(side > 0.0, right);
        }
        let out = build(&net, &flat, ProfileOptions::default())?;
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(out.meshes.0.contains_key(&Material::Island));
    }
    Ok(())
}

#[test]
fn elevated_road_gets_a_deck_and_pillars_clear_of_the_road_below() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(0.0, -60.0), pt(0.0, 60.0)], &road(2, 2))?;
    let mut over = road(1, 1);
    over.level = 1;
    net.add_stroke(&[pt(-100.0, 0.0), pt(-10.0, 0.0), pt(100.0, 0.0)], &over)?;
    let out = build(&net, &flat, ProfileOptions::default())?;
    let concrete = &out.meshes.0[&Material::Concrete].positions;
    let feet: Vec<_> = concrete.iter().filter(|p| p[1].abs() < 0.2).collect();
    assert!(!feet.is_empty());
    assert!(feet.iter().all(|p| p[0].abs() > 6.5 || p[2].abs() > 2.0));
    // The bridge neither digs nor fills under itself; the lower road still does.
    assert_eq!(out.earthworks.apply(40.0, 0.0, 0.3), 0.3);
    assert!(out.earthworks.apply(0.0, 30.0, 2.0) < 0.1);
    assert_eq!(out.earthworks.apply(300.0, 300.0, 7.0), 7.0);
    Ok(())
}

/// Asphalt corners of the built mesh.
fn asphalt(out: &RoadGeometry) -> Vec<[f64; 3]> {
    let mesh = out.meshes.0.get(&Material::Asphalt);
    mesh.map_or_else(Vec::new, |m| m.positions.clone())
}

#[test]
fn segments_meeting_on_a_bend_share_their_edge_points() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(-40.0, 0.0), pt(0.0, 0.0)], &road(1, 1))?;
    net.add_stroke(&[pt(0.0, 0.0), pt(30.0, 30.0)], &road(1, 1))?;
    let node = node_near(&net, pt(0.0, 0.0)).ok_or(RoadError::UnknownNode)?;
    assert_eq!(net.arms(node).len(), 2);
    let out = build(&net, &flat, ProfileOptions::default())?;
    let half = SegmentKind::Road {
        forward: 1,
        backward: 1,
    }
    .width()
        * 0.5;
    let mut corners: Vec<[f64; 3]> = Vec::new();
    for p in asphalt(&out) {
        if (p[0].hypot(p[2]) - half).abs() < 1e-3
            && !corners
                .iter()
                .any(|q| (p[0] - q[0]).hypot(p[2] - q[2]) < 1e-6)
        {
            corners.push(p);
        }
    }
    // One point on each side: both segments end on the same cross-section.
    assert_eq!(corners.len(), 2, "{corners:?}");
    Ok(())
}

#[test]
fn ground_between_samples_never_covers_the_road_edge() -> TestResult {
    let slope = |x: f64, z: f64| 0.4 * z + 0.5 * (x / 3.0).sin();
    let terrain = |x: f64, z: f64| Some(slope(x, z));
    let mut net = Network::default();
    net.add_stroke(&[pt(20.0, 30.0), pt(60.0, 47.0)], &road(1, 1))?;
    let out = build(&net, &terrain, ProfileOptions::default())?;
    let grid = Grid {
        origin: pt(0.0, 0.0),
        spacing: 2.0,
        side: 48,
    };
    let at = |ix: usize, iz: usize| (ix as f64 * grid.spacing, iz as f64 * grid.spacing);
    let ground: Vec<f64> = (0..grid.side * grid.side)
        .map(|i| {
            let (x, z) = at(i % grid.side, i / grid.side);
            slope(x, z)
        })
        .collect();
    let graded = out.earthworks.grade(grid, &ground, &[]);
    let height = |ix: usize, iz: usize| graded[iz * grid.side + ix].height;
    let edge = asphalt(&out);
    assert!(!edge.is_empty());
    for p in edge {
        let (fx, fz) = (p[0] / grid.spacing, p[2] / grid.spacing);
        let (ix, iz) = (fx as usize, fz as usize);
        let (tx, tz) = (fx.fract(), fz.fract());
        let near = height(ix, iz) * (1.0 - tx) + height(ix + 1, iz) * tx;
        let far = height(ix, iz + 1) * (1.0 - tx) + height(ix + 1, iz + 1) * tx;
        let ground = near * (1.0 - tz) + far * tz;
        assert!(ground <= p[1] + 1e-9, "ground {ground} covers {p:?}");
    }
    Ok(())
}

#[test]
fn a_path_ends_at_the_road_edge_without_a_junction_even_on_earthworks() -> TestResult {
    let mut net = Network::default();
    let along: Vec<Point> = (-4..=4).map(|i| pt(f64::from(i) * 15.0, 0.0)).collect();
    net.add_stroke(&along, &road(1, 1))?;
    let roads: Vec<_> = net.segments().map(|(id, s)| (id, *s)).collect();
    let path = StrokeSpec::new(SegmentKind::Path { width: 1.5 });
    // Drawn only as far as the pavement: the road edge is at z = 3.25.
    net.add_stroke(&[pt(0.0, 50.0), pt(0.0, 4.0)], &path)?;
    let after: Vec<_> = net
        .segments()
        .filter(|(_, s)| !s.kind.is_path())
        .map(|(id, s)| (id, *s))
        .collect();
    assert_eq!(after, roads);

    // Flat ground, then the road on an embankment and in a cutting, set on the road's own nodes: the path keeps one of its own on top of the middle one.
    let ends: Vec<NodeId> = net
        .nodes()
        .filter(|(id, n)| {
            n.position.z == 0.0
                && net
                    .arms(*id)
                    .iter()
                    .all(|&s| net.segment(s).is_ok_and(|s| !s.kind.is_path()))
        })
        .map(|(id, _)| id)
        .collect();
    for height in [0.0, 3.0, -3.0] {
        for &end in &ends {
            let mut p = properties(&net, end)?;
            p.elevation = Elevation::Fixed(height);
            net.set_node(end, p)?;
        }
        let built = build(&net, &flat, ProfileOptions::default())?;
        assert!(built.junctions.is_empty());
        let surface = built
            .meshes
            .0
            .get(&Material::Footpath)
            .ok_or(RoadError::Invalid("no path"))?;
        let nearest = surface
            .positions
            .iter()
            .map(|p| p[2])
            .fold(f64::INFINITY, f64::min);
        assert!((nearest - 3.25).abs() < 0.05, "path ends at z = {nearest}");
        // The road sags a little between its fixed nodes: compare with its edge as built.
        let asphalt = built.meshes.0.get(&Material::Asphalt);
        for p in surface.positions.iter().filter(|p| p[2] < 3.3) {
            // Height of the road edge at the same x, between its two nearest points there.
            let mut near: Vec<&[f64; 3]> = asphalt
                .into_iter()
                .flat_map(|m| &m.positions)
                .filter(|a| (a[2] - 3.25).abs() < 0.01)
                .collect();
            near.sort_by(|a, b| (a[0] - p[0]).abs().total_cmp(&(b[0] - p[0]).abs()));
            let first = *near.first().ok_or(RoadError::Invalid("no road"))?;
            let second = *near
                .iter()
                .find(|a| (a[0] - p[0]) * (first[0] - p[0]) < 0.0)
                .unwrap_or(&first);
            let t = (p[0] - first[0]) / (second[0] - first[0]);
            let t = if t.is_finite() { t } else { 0.0 };
            let edge = first[1] + (second[1] - first[1]) * t;
            assert!((p[1] - edge).abs() < 0.03, "step of {} m", p[1] - edge);
        }
        // It lies on the earthworks instead of being carried over them.
        assert!(!built.meshes.0.contains_key(&Material::Concrete));
    }

    // Moving the road takes the path end along.
    let under = ends
        .iter()
        .copied()
        .find(|&id| net.node(id).is_ok_and(|n| n.position.x == 0.0))
        .ok_or(RoadError::UnknownNode)?;
    net.move_node(under, pt(0.0, -10.0))?;
    let followed = net
        .nodes()
        .filter(|(_, n)| (n.position.z + 10.0).abs() < 0.1 && n.position.x.abs() < 0.1)
        .count();
    assert_eq!(followed, 2);
    Ok(())
}

#[test]
fn an_older_file_joining_a_path_to_a_road_loads_with_the_two_apart() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(-50.0, 0.0), pt(50.0, 0.0)], &road(1, 1))?;
    net.add_stroke(&[pt(0.0, 50.0), pt(0.0, 0.0)], &road(1, 1))?;
    // The same T as older versions saved it for a footpath: its stem shares the road's node.
    let lanes = r#"{"Road":{"forward":1,"backward":1}}"#;
    let json = net.to_json()?;
    let stem = json.rfind(lanes).ok_or(RoadError::Invalid("fixture"))?;
    let mut old = json.clone();
    old.replace_range(stem..stem + lanes.len(), r#"{"Path":{"width":1.5}}"#);
    let loaded = Network::from_json(&old)?;
    assert_eq!(loaded.nodes().count(), net.nodes().count() + 1);
    assert!(
        build(&loaded, &flat, ProfileOptions::default())?
            .junctions
            .is_empty()
    );
    Ok(())
}

#[test]
fn an_end_inside_the_pavement_joins_with_one_junction() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(-60.0, 0.0), pt(60.0, 0.0)], &road(2, 2))?;
    // Ends on the wide road's pavement, further from its centre line than the snap distance.
    net.add_stroke(&[pt(0.0, 50.0), pt(0.0, 6.0)], &road(1, 1))?;
    let tee = node_near(&net, pt(0.0, 0.0)).ok_or(RoadError::UnknownNode)?;
    assert_eq!(net.arms(tee).len(), 3);
    assert_eq!((net.nodes().count(), net.segments().count()), (4, 3));
    let built = build(
        &net,
        &|x, z| Some(0.05 * (x + 2.0 * z)),
        ProfileOptions::default(),
    )?;
    assert_eq!(built.junctions.len(), 1);
    let height = built.profile.nodes[&tee];
    for &id in net.arms(tee) {
        let points = &built.profile.segments[&id];
        let at_a = net.segment(id)?.a == tee;
        let end = if at_a { points.first() } else { points.last() };
        assert_eq!(end.map(|p| p.height), Some(height));
    }

    // Ends near the junction, one beside the node and one beside the road: both reuse it.
    net.add_stroke(&[pt(40.0, -50.0), pt(5.0, -5.0)], &road(1, 1))?;
    net.add_stroke(&[pt(-30.0, -50.0), pt(-5.0, -2.0)], &road(1, 1))?;
    assert_eq!(net.arms(tee).len(), 5);
    assert_eq!(
        net.nodes()
            .filter(|(id, _)| net.arms(*id).len() > 1)
            .count(),
        1
    );
    Ok(())
}

#[test]
fn a_path_over_an_embankment_does_not_dig_it_away() -> TestResult {
    let mut net = Network::default();
    net.add_stroke(&[pt(-60.0, 0.0), pt(60.0, 0.0)], &road(1, 1))?;
    for (id, _) in net.clone().nodes() {
        let mut p = properties(&net, id)?;
        p.elevation = Elevation::Fixed(3.0);
        net.set_node(id, p)?;
    }
    let path = StrokeSpec::new(SegmentKind::Path { width: 1.5 });
    net.add_stroke(&[pt(0.0, 40.0), pt(0.0, 3.0)], &path)?;
    let built = build(&net, &flat, ProfileOptions::default())?;
    let surface = built
        .meshes
        .0
        .get(&Material::Footpath)
        .ok_or(RoadError::Invalid("no path"))?;
    // Wherever the path is drawn, the ground is right under it.
    for p in &surface.positions {
        let ground = built.earthworks.apply(p[0], p[2], 0.0);
        assert!((p[1] - ground).abs() < 0.2, "{p:?} over ground at {ground}");
    }
    Ok(())
}

/// Whether `p` lies on the triangle seen from above.
fn covers(t: &[[f64; 3]], p: Point) -> bool {
    let side =
        |a: [f64; 3], b: [f64; 3]| (b[0] - a[0]) * (p.z - a[2]) - (b[2] - a[2]) * (p.x - a[0]);
    let sides = [side(t[0], t[1]), side(t[1], t[2]), side(t[2], t[0])];
    sides.iter().all(|&s| s >= -1e-6) || sides.iter().all(|&s| s <= 1e-6)
}

fn triangles(out: &RoadGeometry, material: Material) -> Vec<[[f64; 3]; 3]> {
    let mesh = out.meshes.0.get(&material);
    mesh.map_or_else(Vec::new, |m| {
        let (triangles, _) = m.indices.as_chunks::<3>();
        let corner = |i: &u32| m.positions[*i as usize];
        triangles.iter().map(|t| t.each_ref().map(corner)).collect()
    })
}

#[test]
fn hilly_junctions_are_level_whole_and_above_the_ground() -> TestResult {
    let hills = |x: f64, z: f64| 6.0 * (x / 17.0).sin() + 5.0 * (z / 13.0).cos() + 0.15 * x;
    let terrain = |x: f64, z: f64| Some(hills(x, z));
    let mut net = Network::default();
    net.add_stroke(&[pt(20.0, 70.0), pt(140.0, 70.0)], &road(1, 1))?;
    // Two junctions a few metres apart, and a third on its own.
    net.add_stroke(&[pt(70.0, 20.0), pt(70.0, 70.0)], &road(1, 1))?;
    net.add_stroke(&[pt(84.0, 70.0), pt(90.0, 125.0)], &road(1, 1))?;
    net.add_stroke(&[pt(120.0, 20.0), pt(120.0, 120.0)], &road(2, 2))?;
    let path = StrokeSpec::new(SegmentKind::Path { width: 1.5 });
    net.add_stroke(&[pt(40.0, 125.0), pt(55.0, 95.0), pt(50.0, 72.0)], &path)?;
    net.add_stroke(&[pt(95.0, 30.0), pt(105.0, 100.0)], &path)?;

    for max_slope in [None, Some(0.12)] {
        let out = build(&net, &terrain, ProfileOptions { max_slope })?;
        assert!(out.junctions.len() >= 3);
        let asphalt = triangles(&out, Material::Asphalt);
        for junction in &out.junctions {
            let outline: Vec<Point> = junction.polygon.iter().map(|v| v.point).collect();
            let height = out.profile.nodes[&junction.node];
            for (i, &p) in outline.iter().enumerate() {
                let next = outline[(i + 1) % outline.len()];
                // Level, and paved from the middle to every side.
                for step in 0..=8 {
                    let edge = f64::from(step) / 8.0;
                    let rim = pt(p.x + (next.x - p.x) * edge, p.z + (next.z - p.z) * edge);
                    for share in [0.1, 0.4, 0.7, 0.98] {
                        let c = junction.center;
                        let q = pt(c.x + (rim.x - c.x) * share, c.z + (rim.z - c.z) * share);
                        let on: Vec<_> = asphalt.iter().filter(|t| covers(*t, q)).collect();
                        assert!(!on.is_empty(), "hole at {q:?}");
                        assert!(
                            on.iter()
                                .flat_map(|t| t.iter())
                                .all(|v| (v[1] - height).abs() < 0.05),
                            "junction not level at {q:?}"
                        );
                    }
                }
            }
        }

        let surfaces: Vec<_> = asphalt
            .iter()
            .copied()
            .chain(triangles(&out, Material::Footpath))
            .collect();
        for spacing in [1.0, 2.0] {
            let side = (170.0 / spacing) as usize;
            let grid = Grid {
                origin: pt(0.0, 0.0),
                spacing,
                side,
            };
            let ground: Vec<f64> = (0..side * side)
                .map(|i| hills((i % side) as f64 * spacing, (i / side) as f64 * spacing))
                .collect();
            let graded = out.earthworks.grade(grid, &ground, &[]);
            let h = |x: usize, z: usize| graded[z * side + x].height;
            for t in &surfaces {
                for (i, j) in (0..=8).flat_map(|i| (0..=8 - i).map(move |j| (i, j))) {
                    let (v, w) = (f64::from(i) / 8.0, f64::from(j) / 8.0);
                    let at = |k: usize| t[0][k] * (1.0 - v - w) + t[1][k] * v + t[2][k] * w;
                    let (fx, fz) = (at(0) / spacing, at(2) / spacing);
                    let (x, z) = (fx as usize, fz as usize);
                    let (tx, tz) = (fx.fract(), fz.fract());
                    let near = h(x, z) * (1.0 - tx) + h(x + 1, z) * tx;
                    let far = h(x, z + 1) * (1.0 - tx) + h(x + 1, z + 1) * tx;
                    let under = near * (1.0 - tz) + far * tz;
                    assert!(
                        under <= at(1) + 1e-6,
                        "ground {under} over the road at {} {} {} ({max_slope:?}, {spacing})",
                        at(0),
                        at(1),
                        at(2)
                    );
                }
            }
        }
    }
    Ok(())
}

/// A trough of water along x = 0.
struct Trough;

impl Terrain for Trough {
    fn height(&self, x: f64, _: f64) -> Option<f64> {
        Some(if x.abs() < 30.0 { -3.0 } else { 1.0 })
    }

    fn water(&self, x: f64, _: f64) -> Option<f64> {
        (x.abs() < 30.0).then_some(0.0)
    }
}

#[test]
fn bridge_junctions_are_closed_around_their_outline() -> TestResult {
    let depth_of = |spec: &StrokeSpec| -> Result<f64, RoadError> {
        let mut net = Network::default();
        net.add_stroke(&[pt(-50.0, 0.0), pt(50.0, 0.0)], spec)?;
        net.add_stroke(&[pt(0.0, -20.0), pt(0.0, 20.0)], spec)?;
        let out = build(&net, &Trough, ProfileOptions::default())?;
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3);
        let faces = triangles(&out, Material::Concrete);
        // How far the side face hanging from the edge `p q` goes down.
        let side = |p: [f64; 3], q: [f64; 3]| {
            let drop = |c: &[f64; 3]| {
                let top = [p, q]
                    .into_iter()
                    .find(|v| (v[0] - c[0]).hypot(v[2] - c[2]) < 1e-3)?;
                (top[1] - c[1] > 0.05).then_some(top[1] - c[1])
            };
            faces
                .iter()
                .filter(|f| [p, q].iter().all(|&v| f.iter().any(|&c| near(c, v))))
                .find_map(|f| f.iter().find_map(drop))
        };
        let edges: Vec<_> = out
            .decks
            .iter()
            .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
            .collect();
        let mut depth: f64 = 0.0;
        let mut at_junction = 0;
        for &(p, q) in &edges {
            let uses = edges
                .iter()
                .filter(|&&(a, b)| (near(a, p) && near(b, q)) || (near(a, q) && near(b, p)))
                .count();
            if uses == 1 {
                let found = side(p, q);
                assert!(found.is_some(), "open deck edge from {p:?} to {q:?}");
                depth = depth.max(found.unwrap_or_default());
                at_junction += usize::from(p[0].hypot(p[2]) < 6.0);
            }
        }
        assert!(at_junction > 0, "the junction is carried by a deck");
        Ok(depth)
    };
    let footbridge = depth_of(&StrokeSpec::new(SegmentKind::Path { width: 1.5 }))?;
    assert!(footbridge < depth_of(&road(1, 1))?);
    Ok(())
}

#[test]
fn a_road_above_a_path_slopes_down_to_it_without_steps() {
    // A road 5 m up and a footpath at ground level beside it, 6 m between their edges.
    let strip = |z: f64, y: f64, cut_only: bool| {
        let corner = |x: f64, z: f64| [x, y, z];
        let (a, b) = (corner(0.0, z), corner(40.0, z));
        let (c, d) = (corner(40.0, z + 2.0), corner(0.0, z + 2.0));
        [[a, b, c], [a, c, d]].map(|triangle| Footprint { triangle, cut_only })
    };
    let works = Earthworks {
        footprints: [strip(10.0, 5.0, false), strip(18.0, 0.0, true)].concat(),
        ..Earthworks::default()
    };
    let grid = Grid {
        origin: pt(0.0, 0.0),
        spacing: 1.0,
        side: 40,
    };
    let graded = works.grade(grid, &vec![0.0; grid.side * grid.side], &[]);
    let across: Vec<f64> = (10..20)
        .map(|iz| graded[iz * grid.side + 20].height)
        .collect();
    assert!(across[0] > 4.8 && across[9] < 0.0, "{across:?}");
    for pair in across.windows(2) {
        assert!((pair[1] - pair[0]).abs() < 2.0, "step in {across:?}");
    }
}

#[test]
fn every_edge_above_the_ground_has_a_skirt_reaching_it() -> TestResult {
    // A road and footpaths across a steep, rolling side slope: paths never fill, so their lower
    // edges stand free, and each digs beside the others.
    let slope = |x: f64, z: f64| 0.6 * z + 2.0 * (x / 8.0).sin();
    let terrain = |x: f64, z: f64| Some(slope(x, z));
    let mut net = Network::default();
    let path = StrokeSpec::new(SegmentKind::Path { width: 3.0 });
    net.add_stroke(
        &[pt(20.0, 30.0), pt(60.0, 34.0), pt(90.0, 50.0)],
        &road(1, 1),
    )?;
    net.add_stroke(&[pt(20.0, 39.0), pt(60.0, 44.0), pt(80.0, 62.0)], &path)?;
    net.add_stroke(&[pt(20.0, 70.0), pt(90.0, 75.0)], &path)?;
    let out = build(&net, &terrain, ProfileOptions::default())?;
    let grid = Grid {
        origin: pt(0.0, 0.0),
        spacing: 1.0,
        side: 120,
    };
    let ground: Vec<f64> = (0..grid.side * grid.side)
        .map(|i| slope((i % grid.side) as f64, (i / grid.side) as f64))
        .collect();
    let graded = out.earthworks.grade(grid, &ground, &[]);
    let height = |ix: usize, iz: usize| graded[iz * grid.side + ix].height;
    let under = |x: f64, z: f64| {
        let (ix, iz, tx, tz) = (x as usize, z as usize, x.fract(), z.fract());
        let near = height(ix, iz) * (1.0 - tx) + height(ix + 1, iz) * tx;
        let far = height(ix, iz + 1) * (1.0 - tx) + height(ix + 1, iz + 1) * tx;
        near * (1.0 - tz) + far * tz
    };
    let positions = |m| out.meshes.0.get(&m).map(|mesh| mesh.positions.as_slice());
    let skirt = positions(Material::Skirt).ok_or(RoadError::Invalid("no skirt"))?;
    let mut free = 0;
    for material in [Material::Asphalt, Material::Footpath] {
        for p in positions(material).ok_or(RoadError::Invalid("no surface"))? {
            let ground = under(p[0], p[2]);
            if p[1] - ground > 0.3 {
                free += 1;
                assert!(
                    skirt
                        .iter()
                        .any(|s| (s[0] - p[0]).hypot(s[2] - p[2]) < 0.01 && s[1] < ground),
                    "open under {p:?}, ground {ground}"
                );
            }
        }
    }
    assert!(free > 0);
    Ok(())
}
