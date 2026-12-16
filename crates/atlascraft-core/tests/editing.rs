mod common;

use atlascraft_core::{Command, CommandError, Document, Mode, Stroke};
use common::{brush, paint, samples};
use glam::Vec3;

#[test]
fn cells_and_picking_work_across_chunk_borders_and_around_the_void() {
    let mut map = Document::default();
    // The origin is the corner of four chunks.
    let changes = paint(&mut map, brush(Mode::Raise, 6.0, &[[0.0, 0.0]]));
    assert_eq!(changes.chunks.len(), 4);
    let terrain = map.terrain();
    assert!(terrain.cell(-1, -1).is_some());
    assert!(terrain.cell(40, 0).is_none());
    assert!(terrain.height_at(40.0, 0.0).is_none());

    let target = Vec3::new(-0.3, terrain.height_at(-0.3, 0.2).unwrap(), 0.2);
    let eye = target + Vec3::new(30.0, 40.0, -20.0);
    let hit = terrain.pick(eye, target - eye, 500.0).unwrap();
    assert!(hit.distance(target) < 0.01);
    // Beside the island the ray lands on the sea plane.
    let sea = terrain.pick(Vec3::new(60.0, 10.0, 60.0), Vec3::NEG_Y, 500.0);
    assert_eq!(sea, Some(Vec3::new(60.0, 0.0, 60.0)));
    assert!(terrain.pick(eye, Vec3::Y, 500.0).is_none());
}

#[test]
fn a_stroke_does_not_depend_on_how_its_line_is_split() {
    let line = [[0.0, 0.0], [31.0, 7.0]];
    let dense: Vec<_> = (0..=50)
        .map(|i| [31.0 * f64::from(i) / 50.0, 7.0 * f64::from(i) / 50.0])
        .collect();
    for mode in [Mode::Raise, Mode::Flatten] {
        let base = || {
            let mut map = Document::default();
            paint(&mut map, brush(Mode::Raise, 9.0, &[[0.0, 0.0]]));
            map
        };
        let mut whole = base();
        paint(&mut whole, brush(mode, 5.0, &line));
        let mut pieces = base();
        for (i, part) in dense.chunks(7).enumerate() {
            let stroke = Stroke {
                continues: i > 0,
                ..brush(mode, 5.0, part)
            };
            paint(&mut pieces, stroke);
        }
        let (a, b) = (samples(&whole), samples(&pieces));
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(&b) {
            assert_eq!((a.0, a.1), (b.0, b.1));
            assert!((a.2 - b.2).abs() < 1e-3, "{a:?} {b:?}");
        }
    }
}

#[test]
fn brushes_shape_the_ground_and_erasing_empties_it() {
    let mut map = Document::default();
    for _ in 0..6 {
        paint(&mut map, brush(Mode::Raise, 8.0, &[[20.0, 20.0]]));
    }
    let height = |map: &Document, x, z| map.terrain().height_at(x, z).unwrap();
    let peak = height(&map, 20.0, 20.0);
    assert!(peak > height(&map, 26.0, 20.0));

    paint(&mut map, brush(Mode::Smooth, 8.0, &[[20.0, 20.0]]));
    assert!(height(&map, 20.0, 20.0) <= peak);

    // Flatten takes the height under the first point of the stroke.
    let start = height(&map, 24.0, 20.0);
    for _ in 0..20 {
        let stroke = Stroke {
            height: Some(start),
            ..brush(Mode::Flatten, 8.0, &[[20.0, 20.0]])
        };
        paint(&mut map, stroke);
    }
    assert!((height(&map, 20.0, 20.0) - start).abs() < 0.01);

    paint(&mut map, brush(Mode::Erase, 20.0, &[[20.0, 20.0]]));
    assert_eq!(map.terrain().chunks().count(), 0);
}

#[test]
fn groups_are_one_undo_step_and_can_be_rolled_back() {
    let mut map = Document::default();
    paint(&mut map, brush(Mode::Raise, 4.0, &[[0.0, 0.0]]));
    let first = samples(&map);

    map.execute(&Command::BeginGroup).unwrap();
    paint(&mut map, brush(Mode::Raise, 4.0, &[[0.0, 0.0]]));
    paint(&mut map, brush(Mode::Lower, 4.0, &[[300.0, 0.0]]));
    assert_eq!(map.execute(&Command::Undo), Err(CommandError::GroupOpen));
    map.execute(&Command::EndGroup).unwrap();
    let second = samples(&map);

    let undone = map.execute(&Command::Undo).unwrap();
    assert!(undone.chunks.contains(&(2, 0)) && undone.chunks.contains(&(0, 0)));
    assert_eq!(samples(&map), first);
    map.execute(&Command::Redo).unwrap();
    assert_eq!(samples(&map), second);

    // A rolled back group leaves the map and the redo list as they were.
    map.execute(&Command::Undo).unwrap();
    map.execute(&Command::BeginGroup).unwrap();
    paint(&mut map, brush(Mode::Erase, 40.0, &[[0.0, 0.0]]));
    map.execute(&Command::RollbackGroup).unwrap();
    assert_eq!(samples(&map), first);
    map.execute(&Command::Redo).unwrap();
    assert_eq!(samples(&map), second);
}

#[test]
fn history_forgets_the_oldest_steps_when_over_budget() {
    // Room for two chunk versions of 64 KiB, not three.
    let mut map = Document::default().with_history_budget(150 * 1024);
    for _ in 0..4 {
        paint(&mut map, brush(Mode::Raise, 3.0, &[[50.0, 50.0]]));
    }
    map.execute(&Command::Undo).unwrap();
    map.execute(&Command::Undo).unwrap();
    assert_eq!(
        map.execute(&Command::Undo),
        Err(CommandError::NothingToUndo)
    );
}

#[test]
fn commands_are_json_and_bad_ones_change_nothing() {
    let json = r#"{"type":"stroke","mode":"raise","radius":8,"hardness":0.5,
        "shape":"circle","strength":0.5,"points":[[0,0],[20,5]]}"#;
    let command: Command = serde_json::from_str(json).unwrap();
    let mut map = Document::default();
    assert!(!map.execute(&command).unwrap().chunks.is_empty());
    assert!(serde_json::from_str::<Command>(r#"{"type":"undo"}"#).is_ok());
    let typo = json.replace("\"radius\"", "\"size\":1,\"radius\"");
    assert!(serde_json::from_str::<Command>(&typo).is_err());

    let before = samples(&map);
    let good = brush(Mode::Raise, 4.0, &[[0.0, 0.0]]);
    let refused = [
        Stroke {
            radius: f64::NAN,
            ..good.clone()
        },
        Stroke {
            radius: 1e9,
            ..good.clone()
        },
        Stroke {
            strength: -1.0,
            ..good.clone()
        },
        Stroke {
            points: Vec::new(),
            ..good.clone()
        },
        Stroke {
            points: vec![[f64::INFINITY, 0.0]],
            ..good.clone()
        },
        Stroke {
            radius: 100.0,
            points: vec![[-9e4, 0.0], [9e4, 0.0]],
            ..good.clone()
        },
        Stroke {
            continues: true,
            ..good
        },
    ];
    for stroke in refused {
        assert!(map.execute(&Command::Stroke(stroke)).is_err());
    }
    assert_eq!(samples(&map), before);
}
