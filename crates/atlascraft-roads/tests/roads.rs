//! Behaviour of the road graph and the geometry built from it.

use atlascraft_roads::Terrain;
use atlascraft_roads::graph::{
    CornerStyle, Elevation, Network, NodeId, NodeProperties, RoadError, Roundabout, SegmentKind,
    Sidewalk, StrokeSpec, TrafficSide,
};
use atlascraft_roads::junction;
use atlascraft_roads::mesh::Material;
use atlascraft_roads::profile::{ProfileIssue, ProfileOptions, solve};
use atlascraft_roads::roundabout::{self, min_radius};
use atlascraft_roads::scene::build;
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
