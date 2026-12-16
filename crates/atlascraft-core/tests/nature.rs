//! Rivers, lakes and the programmable brush.

mod common;

use std::path::Path;
use std::sync::Arc;

use atlascraft_core::scatter::{Align, Choice};
use atlascraft_core::water::LakeProblem;
use atlascraft_core::{Command, CommandError, Document, Library, Mode, PaintReport, Preset};
use common::{brush, paint, samples};

fn run(map: &mut Document, command: Command) -> atlascraft_core::Changes {
    match map.execute(&command) {
        Ok(changes) => changes,
        Err(error) => unreachable!("command refused: {error}"),
    }
}

/// Level ground at `height` over a square of half side `half`.
fn plateau(map: &mut Document, centre: [f64; 2], half: f64, height: f32) {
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
    plateau(&mut map, [0.0, 0.0], 100.0, 6.0);
    map
}

fn height(map: &Document, x: f32, z: f32) -> f32 {
    match map.terrain().height_at(x, z) {
        Some(height) => height,
        None => unreachable!("no ground at {x}, {z}"),
    }
}

fn water(map: &Document, x: f32, z: f32) -> Option<f32> {
    map.water()
        .height_at(x, z)
        .filter(|&level| level > height(map, x, z))
}

fn river(points: &[[f64; 2]]) -> Command {
    Command::RiverAdd {
        points: points.to_vec(),
        width: 8.0,
        depth: 2.0,
    }
}

fn brush_paint(preset: &str, points: &[[f64; 2]], seed: u64) -> Command {
    Command::BrushPaint {
        preset: preset.to_owned(),
        points: points.to_vec(),
        radius: 20.0,
        seed,
    }
}

fn places(map: &Document) -> Vec<(String, [f64; 2], f32)> {
    map.instances()
        .map(|i| (i.kind.asset.id().to_owned(), i.position, i.scale))
        .collect()
}

#[test]
fn a_river_carves_a_bed_whose_water_never_rises_and_leaves_the_ground_when_deleted() {
    let mut map = land();
    // The land dips and rises again along the way.
    plateau(&mut map, [-40.0, 0.0], 12.0, 3.0);
    plateau(&mut map, [30.0, 0.0], 12.0, 9.0);
    let before = samples(&map);
    run(&mut map, river(&[[-80.0, 0.0], [0.0, 5.0], [80.0, 0.0]]));
    let id = map.rivers().next().unwrap().id;

    let profile = map.river_profile(id).unwrap();
    assert!(profile.windows(2).all(|w| w[1].surface <= w[0].surface));
    for station in profile {
        let [x, z] = station.at.map(|v| v as f32);
        assert!(height(&map, x, z) < station.surface - 1.0);
        assert!(water(&map, x, z).is_some());
    }
    assert!(!map.water_quads().is_empty());
    assert_eq!(height(&map, 0.0, 60.0), 6.0);

    let carved = samples(&map);
    run(&mut map, Command::RiverDelete { id });
    assert_eq!(samples(&map), before);
    assert!(map.water_quads().is_empty());
    run(&mut map, Command::Undo);
    assert_eq!(samples(&map), carved);
}

#[test]
fn a_river_drawn_up_a_mountain_is_refused_without_changes() {
    let mut map = land();
    plateau(&mut map, [60.0, 0.0], 20.0, 80.0);
    let before = samples(&map);
    let refused = map.execute(&river(&[[-60.0, 0.0], [70.0, 0.0]]));
    assert!(matches!(refused, Err(CommandError::RiverCut(cut)) if cut > 60.0));
    assert_eq!(samples(&map), before);
    assert_eq!(map.rivers().count(), 0);
}

#[test]
fn a_lake_fills_a_closed_basin_and_refuses_or_reports_a_leak() {
    let mut map = land();
    plateau(&mut map, [0.0, 0.0], 15.0, 2.0);
    let add = |level| Command::LakeAdd {
        point: [0.0, 0.0],
        level,
    };
    let leak = map.execute(&add(7.0));
    assert!(matches!(
        leak,
        Err(CommandError::Lake(LakeProblem::Leaks { .. }))
    ));
    let dry = map.execute(&add(1.0));
    assert!(matches!(
        dry,
        Err(CommandError::Lake(LakeProblem::NotBelowLevel { .. }))
    ));
    assert_eq!(map.lakes().count(), 0);

    run(&mut map, add(5.0));
    let id = map.lakes().next().unwrap().id;
    assert_eq!(water(&map, 10.0, -10.0), Some(5.0));
    assert_eq!(water(&map, 40.0, 0.0), None);

    // A trench to the edge of the land opens the basin to the sea.
    let breach = brush(Mode::Erase, 4.0, &[[0.0, 0.0], [130.0, 0.0]]);
    paint(&mut map, breach);
    assert!(map.lake_problem(id).is_some());
    assert!(map.water_quads().is_empty());
    run(&mut map, Command::Undo);
    assert!(map.lake_problem(id).is_none());
    assert_eq!(water(&map, 10.0, -10.0), Some(5.0));
}

#[test]
fn painting_is_deterministic_keeps_its_distance_and_undoes_in_one_step() {
    let mut first = land();
    let mut second = land();
    // The same line, sampled more densely.
    let report = run(
        &mut first,
        brush_paint("forest_mixed", &[[-30.0, 0.0], [30.0, 0.0]], 7),
    );
    run(
        &mut second,
        brush_paint("forest_mixed", &[[-30.0, 0.0], [0.0, 0.0], [30.0, 0.0]], 7),
    );
    let trees = places(&first);
    assert!(trees.len() > 100);
    assert_eq!(trees, places(&second));
    assert_eq!(report.painted.unwrap().instances, trees.len());
    let spacing = first.preset("forest_mixed").unwrap().min_spacing;
    for (i, a) in trees.iter().enumerate() {
        assert!(a.1[1].abs() <= 20.0);
        assert!(
            trees[i + 1..]
                .iter()
                .all(|b| (a.1[0] - b.1[0]).hypot(a.1[1] - b.1[1]) >= spacing)
        );
    }
    let solid = first.solids().len();
    assert!(solid > 0);

    // Painting again only fills gaps that keep the distance.
    let again = run(
        &mut first,
        brush_paint("forest_mixed", &[[-30.0, 0.0], [30.0, 0.0]], 8),
    );
    assert!(again.painted.unwrap().too_close > 0);
    run(&mut first, Command::Undo);
    assert_eq!(places(&first), trees);
    run(&mut first, Command::Undo);
    assert_eq!(first.instance_count(), 0);
    run(&mut first, Command::Redo);
    assert_eq!(places(&first), trees);

    run(
        &mut first,
        Command::ScatterErase {
            points: vec![[0.0, 0.0]],
            radius: 10.0,
            preset: None,
        },
    );
    assert!(first.instance_count() < trees.len());
    assert!(places(&first).iter().all(|t| t.1[0].hypot(t.1[1]) > 10.0));
}

#[test]
fn water_and_objects_are_kept_clear_and_cover_what_was_painted_before_them() {
    let mut map = land();
    let house = |position| Command::ObjectPlace {
        asset: "house_small".to_owned(),
        position,
        yaw: 0.0,
        adapt_terrain: true,
    };
    run(&mut map, house([0.0, 8.0]));
    run(&mut map, river(&[[-60.0, -8.0], [60.0, -8.0]]));
    let done = run(
        &mut map,
        brush_paint("forest_pine", &[[-30.0, 0.0], [30.0, 0.0]], 1),
    );
    let report: PaintReport = done.painted.unwrap();
    assert!(report.in_water > 0 && report.on_objects > 0);
    assert!(
        places(&map)
            .iter()
            .all(|t| water(&map, t.1[0] as f32, t.1[1] as f32).is_none())
    );

    let shown = places(&map).len();
    run(&mut map, house([20.0, 8.0]));
    assert!(places(&map).len() < shown);
    assert_eq!(map.instance_count(), shown);
    run(&mut map, Command::Undo);
    assert_eq!(places(&map).len(), shown);
}

fn village() -> Preset {
    let choice = |asset: &str| Choice {
        asset: asset.to_owned(),
        weight: 1.0,
    };
    Preset {
        name: "village".to_owned(),
        assets: vec![choice("house_small"), choice("tree_broadleaf")],
        density: 1.0,
        min_spacing: 4.0,
        yaw: 0.0,
        yaw_variation: 360.0,
        scale: [1.0, 1.0],
        align: Align::Upright,
        max_slope: 30.0,
        avoid_water: true,
        avoid_objects: true,
    }
}

#[test]
fn a_saved_preset_paints_buildings_as_objects_and_everything_survives_saving() {
    let mut map = land();
    plateau(&mut map, [60.0, 60.0], 10.0, 2.0);
    run(&mut map, Command::BrushPresetCreate(village()));
    run(&mut map, river(&[[-80.0, -50.0], [80.0, -50.0]]));
    run(
        &mut map,
        Command::LakeAdd {
            point: [60.0, 60.0],
            level: 4.0,
        },
    );
    let done = run(
        &mut map,
        brush_paint("village", &[[-30.0, 0.0], [30.0, 0.0]], 3),
    );
    let report = done.painted.unwrap();
    assert!(report.objects > 0 && report.instances > 0);
    assert_eq!(map.object_count(), report.objects);
    assert!(map.objects().all(|o| o.foundation.is_some()));

    let loaded = Document::from_bytes(&map.to_bytes().unwrap()).unwrap();
    assert_eq!(places(&loaded), places(&map));
    assert_eq!(loaded.object_count(), map.object_count());
    assert_eq!(loaded.presets().next(), Some(&village()));
    assert_eq!(loaded.rivers().next(), map.rivers().next());
    assert_eq!(loaded.lakes().next(), map.lakes().next());
    assert_eq!(loaded.water_quads(), map.water_quads());

    let mut loaded = loaded;
    run(
        &mut loaded,
        Command::ScatterErase {
            points: vec![[-30.0, 0.0], [30.0, 0.0]],
            radius: 25.0,
            preset: Some("village".to_owned()),
        },
    );
    assert_eq!((loaded.object_count(), loaded.instance_count()), (0, 0));
    assert_eq!(
        map.execute(&Command::BrushPresetDelete {
            name: "forest_pine".to_owned()
        }),
        Err(CommandError::BuiltinPreset("forest_pine".to_owned()))
    );
}
