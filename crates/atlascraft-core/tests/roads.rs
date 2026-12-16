//! Roads as part of a map: the ground they change, undo, saving and what they keep away.

mod common;

use std::path::Path;
use std::sync::Arc;

use atlascraft_core::road_model::graph::TrafficSide;
use atlascraft_core::roads::{Height, WalkName};
use atlascraft_core::scatter::{Align, Choice};
use atlascraft_core::{Changes, Command, Document, Library, Mode, Preset, RoadDraw};
use common::{brush, paint, samples};

fn run(map: &mut Document, command: Command) -> Changes {
    match map.execute(&command) {
        Ok(changes) => changes,
        Err(error) => unreachable!("command refused: {error}"),
    }
}

fn level(map: &mut Document, centre: [f64; 2], half: f64, height: f32) {
    let mut stroke = brush(Mode::Flatten, half, &[centre]);
    stroke.shape = atlascraft_core::Shape::Square;
    stroke.hardness = 1.0;
    stroke.strength = 1.0;
    stroke.height = Some(height);
    paint(map, stroke);
}

fn land() -> Document {
    let mut map = Document::default();
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library");
    map.set_library(Arc::new(Library::load(&library)));
    level(&mut map, [0.0, 0.0], 150.0, 6.0);
    map
}

fn draw(points: &[[f64; 2]]) -> Command {
    Command::RoadDraw(RoadDraw {
        points: points.to_vec(),
        forward: 1,
        backward: 1,
        path_width: None,
        level: 0,
        smoothing: None,
        min_radius: 15.0,
        snap: 4.0,
        sidewalk_left: Default::default(),
        sidewalk_right: atlascraft_core::roads::Walk::Named(WalkName::Default),
    })
}

fn settings(max_slope_percent: f64) -> Command {
    Command::RoadSettings {
        default_sidewalk: None,
        max_slope_percent: Some(max_slope_percent),
        traffic: Some(TrafficSide::Left),
    }
}

fn height(map: &Document, x: f32, z: f32) -> f32 {
    match map.terrain().height_at(x, z) {
        Some(height) => height,
        None => unreachable!("no ground at {x}, {z}"),
    }
}

/// A hill 20 m over the plateau, around the origin.
fn hill(map: &mut Document) {
    let mut stroke = brush(Mode::Flatten, 50.0, &[[0.0, 0.0]]);
    stroke.hardness = 0.2;
    stroke.strength = 1.0;
    stroke.height = Some(26.0);
    paint(map, stroke);
}

#[test]
fn a_slope_limit_cuts_a_hill_and_deleting_the_road_restores_it() {
    let mut map = land();
    hill(&mut map);
    let untouched = samples(&map);
    let changes = run(&mut map, draw(&[[-120.0, 0.0], [120.0, 0.0]]));
    assert!(changes.roads && !changes.road_chunks.is_empty());
    let following = height(&map, 0.0, 0.0);
    assert!(following > 20.0, "the road goes over the hill: {following}");

    run(&mut map, settings(5.0));
    let cut = height(&map, 0.0, 0.0);
    assert!(cut < following - 5.0, "{cut} {following}");
    assert!(map.road_warnings().is_empty());
    // Far from the road nothing moved.
    assert_eq!(height(&map, 0.0, 100.0), 6.0);

    let segment = changes.new_segments[0];
    run(&mut map, Command::RoadDeleteSegment { segment });
    assert_eq!(samples(&map), untouched);
    run(&mut map, Command::Undo);
    assert_eq!(height(&map, 0.0, 0.0), cut);
    run(&mut map, Command::Undo);
    run(&mut map, Command::Undo);
    assert_eq!(samples(&map), untouched);
    run(&mut map, Command::Redo);
    assert_eq!(height(&map, 0.0, 0.0), following);
}

#[test]
fn an_impossible_slope_is_reported_and_a_refused_edit_changes_nothing() {
    let mut map = land();
    let changes = run(&mut map, draw(&[[-40.0, 0.0], [40.0, 0.0]]));
    run(&mut map, settings(5.0));
    for (node, metres) in changes.new_nodes.iter().zip([6.0, 40.0]) {
        run(
            &mut map,
            Command::RoadSetNode {
                node: *node,
                level: None,
                elevation: Some(Height::Metres(metres)),
                corner: None,
                sidewalk_left: None,
                sidewalk_right: None,
            },
        );
    }
    assert!(map.road_warnings().iter().any(|w| w.segment.is_some()));
    let before = samples(&map);
    let network = map.road_network().clone();
    let refused = map.execute(&Command::RoadRoundabout {
        node: changes.new_nodes[0],
        radius: 1.0,
        opening: None,
        splitter_length: None,
        lanes: None,
    });
    assert!(refused.is_err());
    assert_eq!(samples(&map), before);
    assert_eq!(map.road_network(), &network);
}

#[test]
fn a_road_crosses_a_river_on_a_bridge_that_leaves_the_water_alone() {
    let mut map = land();
    run(
        &mut map,
        Command::RiverAdd {
            points: vec![[0.0, -100.0], [0.0, 100.0]],
            width: 12.0,
            depth: 3.0,
        },
    );
    let bed = height(&map, 0.0, 0.0);
    run(&mut map, draw(&[[-80.0, 0.0], [80.0, 0.0]]));
    assert_eq!(height(&map, 0.0, 0.0), bed);
    let surface = map.water().height_at(0.0, 0.0).unwrap_or(f32::MAX);
    let decks: Vec<_> = map
        .solids()
        .into_iter()
        .filter(|s| s.polygon.iter().all(|p| p[0].abs() < 6.0))
        .collect();
    assert!(!decks.is_empty());
    // Pillars stand in the river; the deck itself is above the water.
    let mut deck = decks.iter().filter(|s| s.top - s.bottom < 1.0).peekable();
    assert!(deck.peek().is_some());
    assert!(deck.all(|deck| deck.bottom > surface));
}

#[test]
fn an_embankment_comes_down_to_the_shore_of_a_lake_instead_of_walling_it() {
    let mut map = land();
    // A ridge 10 m over the plateau, with the road along it and a lake dug beside it.
    let mut ridge = brush(Mode::Flatten, 4.0, &[[-60.0, 0.0], [60.0, 0.0]]);
    ridge.shape = atlascraft_core::Shape::Square;
    (ridge.hardness, ridge.strength, ridge.height) = (1.0, 1.0, Some(16.0));
    paint(&mut map, ridge);
    run(&mut map, draw(&[[-50.0, 0.0], [50.0, 0.0]]));
    let bank = height(&map, 0.0, 13.0);
    level(&mut map, [0.0, 29.0], 15.0, 2.0);
    run(
        &mut map,
        Command::LakeAdd {
            point: [0.0, 29.0],
            level: 5.0,
        },
    );
    let water = map.water().height_at(0.0, 29.0).unwrap_or(f32::MIN);

    // Metre by metre from the road to the water the ground only goes down, without a wall.
    let across: Vec<f32> = (4..=14).map(|z| height(&map, 0.0, z as f32)).collect();
    assert!(across.windows(2).all(|w| w[1] <= w[0]), "{across:?}");
    let shore = height(&map, 0.0, 13.0);
    assert!(shore < water + 3.0 && shore < bank, "{shore} {bank}");
    // Away from the lake the embankment keeps its own slope.
    assert!(height(&map, -40.0, 13.0) > shore + 3.0);
}

#[test]
fn objects_and_painted_things_make_way_for_roads() {
    let mut map = land();
    let preset = Preset {
        name: "lamps".to_owned(),
        assets: vec![Choice {
            asset: "tree_pine".to_owned(),
            weight: 1.0,
        }],
        density: 4.0,
        min_spacing: 3.0,
        yaw: 0.0,
        yaw_variation: 360.0,
        scale: [1.0, 1.0],
        align: Align::Road,
        max_slope: 90.0,
        avoid_water: true,
        avoid_objects: true,
    };
    run(&mut map, Command::BrushPresetCreate(preset.clone()));
    let paint_over = Command::BrushPaint {
        preset: "lamps".to_owned(),
        points: vec![[-40.0, 0.0], [40.0, 0.0]],
        radius: 20.0,
        seed: 1,
    };
    run(&mut map, paint_over.clone());
    let before = map.instances().count();
    run(&mut map, draw(&[[-60.0, 0.0], [60.0, 0.0]]));
    let shown = map.instances().count();
    assert!(shown < before);
    assert!(map.instances().all(|i| !map.on_road(i.position, 0.0)));
    run(&mut map, Command::Undo);
    assert_eq!(map.instances().count(), before);
    run(&mut map, Command::Redo);

    // Painted beside the road now, everything looks at it: +Z is 0 degrees.
    let painted = run(&mut map, paint_over).painted.unwrap_or_default();
    assert!(painted.on_roads > 0);
    let mut map = land();
    run(&mut map, Command::BrushPresetCreate(preset.clone()));
    run(&mut map, draw(&[[-60.0, 0.0], [60.0, 0.0]]));
    run(
        &mut map,
        Command::BrushPaint {
            preset: "lamps".to_owned(),
            points: vec![[-30.0, -15.0], [30.0, -15.0]],
            radius: 5.0,
            seed: 2,
        },
    );
    assert!(map.instances().count() > 0);
    assert!(map.instances().all(|i| i.yaw.to_radians().cos() > 0.99));
}

#[test]
fn a_saved_map_opens_with_the_same_roads_and_ground_and_a_preview_matches_the_edit() {
    let mut map = land();
    hill(&mut map);
    run(&mut map, settings(6.0));
    let command = draw(&[[-100.0, 10.0], [100.0, 10.0]]);
    let preview = match map.preview(&command) {
        Ok(preview) => preview,
        Err(error) => unreachable!("preview refused: {error}"),
    };
    assert!(map.road_network().segments().next().is_none());
    run(&mut map, command);
    assert_eq!(
        preview.terrain.height_at(0.0, 10.0),
        map.terrain().height_at(0.0, 10.0)
    );
    assert!(preview.road_meshes.is_some_and(|m| m.triangles() > 0));

    let loaded = map
        .to_bytes()
        .ok()
        .and_then(|b| Document::from_bytes(&b).ok());
    let Some(loaded) = loaded else {
        unreachable!("the map does not reload")
    };
    assert_eq!(loaded.road_network(), map.road_network());
    // Painted heights are kept in centimetres, so what derives from them may differ a little.
    let (ours, theirs) = (samples(&map), samples(&loaded));
    assert_eq!(ours.len(), theirs.len());
    assert!(
        ours.iter()
            .zip(&theirs)
            .all(|(a, b)| (a.2 - b.2).abs() < 0.05)
    );
}
