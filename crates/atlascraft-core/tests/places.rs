//! Painted surfaces, the start, the bounds and the zones, and the centre lines of roads.

mod common;

use atlascraft_core::road_model::mesh::Material;
use atlascraft_core::{Command, CommandError, Document, Mode, RoadDraw, Surface};
use common::{brush, paint, samples};

const BOX: [[f64; 2]; 4] = [[-20.0, -20.0], [20.0, -20.0], [20.0, 20.0], [-20.0, 20.0]];

fn run(map: &mut Document, command: Command) -> atlascraft_core::Changes {
    match map.execute(&command) {
        Ok(changes) => changes,
        Err(error) => unreachable!("command refused: {error}"),
    }
}

fn land() -> Document {
    let mut map = Document::default();
    let mut stroke = brush(Mode::Flatten, 200.0, &[[0.0, 0.0]]);
    stroke.hardness = 1.0;
    stroke.strength = 1.0;
    stroke.height = Some(6.0);
    paint(&mut map, stroke);
    map
}

fn cover(surface: Surface, points: &[[f64; 2]], radius: f64) -> Command {
    Command::SurfacePaint {
        surface,
        points: points.to_vec(),
        radius,
    }
}

fn draw(points: &[[f64; 2]]) -> Command {
    Command::RoadDraw(RoadDraw {
        points: points.to_vec(),
        forward: 2,
        backward: 2,
        path_width: None,
        level: 0,
        smoothing: None,
        min_radius: 15.0,
        snap: 4.0,
        sidewalk_left: Default::default(),
        sidewalk_right: Default::default(),
    })
}

fn zone(name: &str, points: &[[f64; 2]]) -> Command {
    Command::ZoneAdd {
        name: name.to_owned(),
        points: points.to_vec(),
    }
}

#[test]
fn surfaces_cover_what_the_brush_touched_and_leave_the_ground_alone() {
    let mut map = land();
    let before = samples(&map);
    let changes = run(
        &mut map,
        cover(Surface::Mud, &[[-30.0, 0.0], [30.0, 0.0]], 5.0),
    );
    assert!(changes.surfaces && !changes.is_empty());
    let at = |map: &Document, x: f64, z: f64| map.surfaces().at([x, z]);
    assert_eq!(at(&map, 10.0, 4.0), Some(Surface::Mud));
    assert_eq!(at(&map, 34.0, 0.0), Some(Surface::Mud));
    assert_eq!(at(&map, 34.0, 4.0), None);
    assert_eq!(at(&map, 10.0, 6.0), None);

    run(&mut map, cover(Surface::Slippery, &[[10.0, 0.0]], 2.0));
    run(
        &mut map,
        Command::SurfaceErase {
            points: vec![[-10.0, 0.0]],
            radius: 2.0,
        },
    );
    assert_eq!(at(&map, 10.0, 0.0), Some(Surface::Slippery));
    assert_eq!(at(&map, -10.0, 0.0), None);
    assert_eq!(samples(&map), before);

    run(&mut map, Command::Undo);
    run(&mut map, Command::Undo);
    assert_eq!(at(&map, 10.0, 0.0), Some(Surface::Mud));
    run(&mut map, Command::Undo);
    assert!(map.surfaces().is_empty());
    run(&mut map, Command::Redo);
    assert_eq!(at(&map, 10.0, 4.0), Some(Surface::Mud));
    assert!(matches!(
        map.execute(&cover(Surface::Mud, &[[0.0, 0.0], [1e5, 0.0]], 256.0)),
        Err(CommandError::StrokeTooLarge)
    ));
}

#[test]
fn paint_on_a_road_cuts_its_mesh_without_losing_any_of_it() {
    let mut map = land();
    run(&mut map, draw(&[[-60.0, -13.0], [60.0, 21.0]]));
    let changes = run(&mut map, cover(Surface::BrokenAsphalt, &[[0.0, 4.0]], 6.0));
    assert!(!changes.road_chunks.is_empty() && !changes.roads);

    let area = |positions: &[[f64; 3]]| -> f64 {
        let cross = |t: &[[f64; 3]; 3]| {
            (t[1][0] - t[0][0]) * (t[2][2] - t[0][2]) - (t[1][2] - t[0][2]) * (t[2][0] - t[0][0])
        };
        let triangles = positions.as_chunks::<3>().0;
        triangles.iter().map(|t| cross(t).abs() / 2.0).sum()
    };
    let meshes = &map.road_geometry().meshes;
    let parts = map.surfaces().over_roads(meshes);
    let whole = area(&meshes.0[&Material::Asphalt].positions);
    let bare = area(&parts[&(Material::Asphalt, None)].positions);
    let broken = area(&parts[&(Material::Asphalt, Some(Surface::BrokenAsphalt))].positions);
    assert!((whole - bare - broken).abs() < 1e-3);
    // The road is 13 m wide and the paint lies across it.
    assert!((90.0..125.0).contains(&broken), "{broken}");
}

#[test]
fn places_are_checked_and_each_edit_is_one_undo_step() {
    let mut map = land();
    run(
        &mut map,
        Command::StartSet {
            position: [3.0, 4.0],
            yaw: -90.0,
        },
    );
    run(
        &mut map,
        Command::BoundsSet {
            points: BOX.to_vec(),
        },
    );
    let outer = run(&mut map, zone("Harbour", &BOX)).new_zone;
    let inner = [[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]];
    run(&mut map, zone("Pier 1", &inner));
    let start = map.places().start();
    assert_eq!(
        start.map(|s| (s.position, s.yaw)),
        Some(([3.0, 4.0], 270.0))
    );
    let name = |map: &Document, at| map.places().zone_at(at).map(|z| z.name.clone());
    assert_eq!(name(&map, [2.0, 2.0]).as_deref(), Some("Pier 1"));
    assert_eq!(name(&map, [-2.0, 2.0]).as_deref(), Some("Harbour"));
    assert_eq!(name(&map, [-22.0, 2.0]), None);

    let id = outer.unwrap_or_default();
    run(
        &mut map,
        Command::ZoneSet {
            id,
            name: Some("Old harbour".to_owned()),
            points: None,
        },
    );
    assert_eq!(name(&map, [-2.0, 2.0]).as_deref(), Some("Old harbour"));
    run(&mut map, Command::Undo);
    assert_eq!(name(&map, [-2.0, 2.0]).as_deref(), Some("Harbour"));

    let bow_tie = [[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]];
    for (command, error) in [
        (zone("x", &bow_tie), CommandError::OutlineShape),
        (zone("x", &BOX[..2]), CommandError::OutlineCorners),
        (zone(" x", &BOX), CommandError::ZoneName),
        (
            Command::ZoneDelete { id: 99 },
            CommandError::UnknownZone(99),
        ),
    ] {
        assert_eq!(map.execute(&command), Err(error));
    }
    run(&mut map, Command::BoundsRemove);
    assert_eq!(
        map.execute(&Command::BoundsRemove),
        Err(CommandError::NoBounds)
    );
}

#[test]
fn surfaces_and_places_are_saved() {
    let mut map = land();
    run(&mut map, cover(Surface::Grass, &[[-3.0, 130.0]], 4.0));
    run(
        &mut map,
        Command::StartSet {
            position: [3.0, 4.0],
            yaw: 45.0,
        },
    );
    run(
        &mut map,
        Command::BoundsSet {
            points: BOX.to_vec(),
        },
    );
    run(&mut map, zone("Caffè \"Nord\"", &BOX));
    let mut loaded = map
        .to_bytes()
        .and_then(|bytes| Document::from_bytes(&bytes))
        .unwrap();
    assert_eq!(loaded.places(), map.places());
    assert_eq!(loaded.surfaces().areas(), map.surfaces().areas());
    assert_eq!(loaded.surfaces().at([-3.0, 130.0]), Some(Surface::Grass));
    // New ids do not clash with the loaded ones.
    let new = run(&mut loaded, zone("Other", &BOX)).new_zone;
    assert!(map.places().zones().all(|z| Some(z.id) != new));
}

#[test]
fn a_circuit_stays_one_closed_line_when_a_road_joins_it() {
    let mut map = land();
    let ring: Vec<[f64; 2]> = (0..=24)
        .map(|i| f64::from(i % 24).to_radians() * 15.0)
        .map(|a| [90.0 * a.cos(), 60.0 * a.sin()])
        .collect();
    run(&mut map, draw(&ring));
    run(&mut map, draw(&[[0.0, 0.0], [0.0, 60.0]]));
    let lines = map.road_lines();
    assert_eq!(lines.len(), 2);
    let circuit = lines.iter().find(|line| line.closed).unwrap();
    // Perimeter of the ellipse.
    assert!(
        (circuit.length() - 475.9).abs() < 3.0,
        "{}",
        circuit.length()
    );
    assert_eq!(circuit.kind.width(), 13.0);
    let (first, last) = (circuit.points[0], circuit.points[circuit.points.len() - 1]);
    let gap = (first[0] - last[0]).hypot(first[2] - last[2]);
    assert!((0.1..5.0).contains(&gap));
    assert!(circuit.points.iter().all(|p| (p[1] - 6.0).abs() < 0.5));
    let branch = lines.iter().find(|line| !line.closed).unwrap();
    assert!((branch.length() - 60.0).abs() < 1.0);
}
