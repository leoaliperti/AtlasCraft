mod common;

use std::path::PathBuf;
use std::sync::Arc;

use atlascraft_core::asset::Library;
use atlascraft_core::{Asset, Command, CommandError, Document, Mode, ProjectError};
use common::{brush, paint, samples};
use craft_zip::{Compression, Writer};
use glam::Vec3;

fn library_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/library")
}

/// A map with the built-in assets and a slope rising to the east across several chunks.
fn hill() -> Document {
    let mut map = Document::default();
    for x in 0..12 {
        let mut stroke = brush(Mode::Flatten, 30.0, &[]);
        stroke.points = vec![[f64::from(x) * 8.0, -40.0], [f64::from(x) * 8.0, 40.0]];
        (stroke.strength, stroke.hardness) = (1.0, 0.9);
        stroke.height = Some(x as f32 * 1.5);
        paint(&mut map, stroke);
    }
    map.set_library(Arc::new(Library::load(&library_dir())));
    map
}

fn place(map: &mut Document, asset: &str, position: [f64; 2], adapt_terrain: bool) -> u64 {
    let changes = map.execute(&Command::ObjectPlace {
        asset: asset.to_owned(),
        position,
        yaw: 90.0,
        adapt_terrain,
    });
    match changes {
        Ok(changes) => changes.objects.into_iter().next_back().unwrap_or(0),
        Err(error) => unreachable!("placing {asset} was refused: {error}"),
    }
}

fn base_samples(map: &Document) -> Vec<((i32, i32), usize, u32)> {
    map.base_terrain()
        .chunks()
        .flat_map(|(key, chunk)| {
            (0..128 * 128).filter_map(move |i| chunk.get(i).map(|h| (key, i, h.to_bits())))
        })
        .collect()
}

#[test]
fn every_built_in_asset_is_accepted() {
    let library = Library::load(&library_dir());
    assert_eq!(library.problems(), []);
    assert!(library.assets().count() > 0);
    for asset in library.assets() {
        if let Some(foundation) = &asset.info().foundation {
            assert!(library.get(foundation).is_some(), "{}", asset.id());
        }
    }
}

#[test]
fn a_house_shapes_the_ground_only_while_it_stands_there() {
    let mut map = hill();
    let painted = samples(&map);
    let base = base_samples(&map);
    // On the border of two chunks, on the slope.
    let at = [40.0, 0.0];
    let house = place(&mut map, "house_small", at, true);
    let placed = map.placed(house).unwrap_or_else(|| unreachable!());
    let foundation = placed.foundation.unwrap_or_else(|| unreachable!());
    assert!(foundation.depth > 0.1);
    // Level or lower under the whole house, and never raised.
    for x in [37.5, 40.0, 42.5] {
        for z in [-2.5, 0.0, 2.5] {
            let ground = map.terrain().height_at(x, z).unwrap_or(f32::MAX);
            assert!(ground <= placed.y + 1e-3, "{ground} over {}", placed.y);
            assert!(ground >= placed.y - foundation.depth - 1e-3);
            assert!(ground <= map.base_terrain().height_at(x, z).unwrap_or(f32::MIN) + 1e-3);
        }
    }
    assert_ne!(samples(&map), painted);
    assert_eq!(base_samples(&map), base);

    let changes = map.execute(&Command::ObjectMove {
        id: house,
        position: [52.0, 20.0],
        yaw: None,
    });
    let changes = changes.unwrap_or_else(|e| unreachable!("{e}"));
    assert!(changes.remesh.contains(&(0, 0)) && changes.objects.contains(&house));
    let here = |map: &Document| map.terrain().height_at(40.0, 0.0);
    assert_eq!(here(&map), map.base_terrain().height_at(40.0, 0.0));

    assert!(map.execute(&Command::ObjectDelete { id: house }).is_ok());
    assert_eq!(samples(&map), painted);
    assert_eq!(map.object_count(), 0);
    assert!(map.execute(&Command::Undo).is_ok());
    assert_eq!(
        map.placed(house).map(|p| p.object.position),
        Some([52.0, 20.0])
    );
    assert_ne!(samples(&map), painted);
    assert!(map.execute(&Command::Undo).is_ok());
    assert!(map.execute(&Command::Undo).is_ok());
    assert_eq!(samples(&map), painted);
    assert_eq!(map.object_count(), 0);
    assert!(map.execute(&Command::Redo).is_ok());
    assert_eq!(map.object_count(), 1);
}

#[test]
fn flattening_cuts_and_fills_unless_turned_off() {
    let mut map = hill();
    let painted = samples(&map);
    let bench = place(&mut map, "bench", [44.0, 0.0], false);
    assert_eq!(samples(&map), painted);
    let resting = map.placed(bench).map(|p| p.y);
    assert_eq!(resting, map.terrain().height_at(44.0, 0.0));
    let house = place(&mut map, "house_small", [20.0, 0.0], false);
    assert_eq!(samples(&map), painted);
    // Without cutting, the house stands on the highest ground under it.
    let y = map.placed(house).map_or(f32::MIN, |p| p.y);
    assert!(y >= map.terrain().height_at(22.0, 0.0).unwrap_or(f32::MAX));

    let adapted = place(&mut map, "bench", [60.0, 0.0], true);
    let y = map.placed(adapted).map_or(f32::MIN, |p| p.y);
    for z in [-0.8, 0.0, 0.8] {
        let ground = map.terrain().height_at(60.0, z).unwrap_or(f32::MIN);
        assert!((ground - y).abs() < 1e-3);
    }
}

#[test]
fn preview_shows_what_placing_does_and_painting_moves_objects() {
    let mut map = hill();
    let command = Command::ObjectPlace {
        asset: "house_small".to_owned(),
        position: [40.0, 0.0],
        yaw: -90.0,
        adapt_terrain: true,
    };
    let before = samples(&map);
    let preview = map
        .preview(&command)
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(samples(&map), before);
    assert_eq!(map.object_count(), 0);
    let changes = map
        .execute(&command)
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(changes.remesh, preview.changes.remesh);
    for x in 30..50 {
        let x = x as f32;
        assert_eq!(
            preview.terrain.height_at(x, 0.0),
            map.terrain().height_at(x, 0.0)
        );
    }
    let ghost = preview.object.unwrap_or_else(|| unreachable!());
    let house = map
        .placed(ghost.object.id)
        .unwrap_or_else(|| unreachable!());
    assert_eq!((ghost.y, house.object.yaw), (house.y, 270.0));

    let mut raise = brush(Mode::Raise, 12.0, &[[40.0, 0.0]]);
    (raise.strength, raise.hardness) = (1.0, 1.0);
    let changes = paint(&mut map, raise);
    assert!(changes.objects.contains(&house.object.id));
    let higher = map.placed(house.object.id).map_or(f32::MIN, |p| p.y);
    assert!(higher > house.y);
    assert!(map.execute(&Command::Undo).is_ok());
    assert_eq!(map.placed(house.object.id).map(|p| p.y), Some(house.y));
}

#[test]
fn a_ray_picks_the_object_it_sees_and_not_one_behind_the_ground() {
    let mut map = hill();
    let house = place(&mut map, "house_small", [40.0, 0.0], true);
    let y = map.placed(house).map_or(0.0, |p| p.y);
    let down = |x: f32| map.pick_object(Vec3::new(x, y + 100.0, 0.0), Vec3::NEG_Y);
    assert_eq!(down(40.0), Some(house));
    assert_eq!(down(60.0), None);
    // Looking level at the house from the east, until a wall of earth stands in the way.
    let from = Vec3::new(88.0, y + 20.0, 0.0);
    let towards = Vec3::new(40.0, y + 1.0, 0.0) - from;
    assert_eq!(map.pick_object(from, towards), Some(house));
    let mut wall = brush(Mode::Flatten, 6.0, &[[60.0, -10.0], [60.0, 10.0]]);
    (wall.strength, wall.hardness, wall.height) = (1.0, 1.0, Some(y + 30.0));
    paint(&mut map, wall);
    let above = Vec3::new(88.0, y + 45.0, 0.0);
    assert_eq!(
        map.pick_object(above, Vec3::new(40.0, y + 1.0, 0.0) - above),
        None
    );
}

#[test]
fn a_project_carries_its_objects_and_their_assets() {
    let mut map = hill();
    place(&mut map, "house_small", [40.0, 0.0], true);
    place(&mut map, "bench", [10.0, 5.0], true);
    let bytes = map.to_bytes().unwrap_or_else(|e| unreachable!("{e}"));
    // Loaded without any library.
    let mut loaded = Document::from_bytes(&bytes).unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(samples(&loaded).len(), samples(&map).len());
    for (a, b) in samples(&loaded).iter().zip(samples(&map)) {
        assert!((a.2 - b.2).abs() < 0.02);
    }
    assert_eq!(loaded.object_count(), 2);
    for (a, b) in loaded.placements().zip(map.placements()) {
        assert_eq!(a.object, b.object);
        assert!((a.y - b.y).abs() < 0.02);
    }
    let again = place(&mut loaded, "house_small", [70.0, 0.0], true);
    assert_eq!(again, 3);
    let refused = loaded.execute(&Command::ObjectPlace {
        asset: "car".to_owned(),
        position: [0.0, 0.0],
        yaw: 0.0,
        adapt_terrain: true,
    });
    assert_eq!(refused, Err(CommandError::UnknownAsset("car".to_owned())));
}

#[test]
fn a_model_with_mesh_collision_leaves_its_openings_free() {
    let mut library = Library::load(&library_dir());
    let bench = library.get("bench").unwrap_or_else(|| unreachable!());
    let json = String::from_utf8_lossy(bench.json())
        .replacen("\"bench\"", "\"open_bench\"", 1)
        .replacen("\"footprint\",", "\"mesh\",", 1);
    assert!(json.contains("\"collision\": \"mesh\""));
    let open = Asset::new(json.into_bytes(), bench.model().to_vec());
    let open = open.unwrap_or_else(|error| unreachable!("{error}"));
    let triangles = open.triangles().len();
    assert!(library.insert(Arc::new(open)).is_ok());
    let mut map = hill();
    map.set_library(Arc::new(library));
    place(&mut map, "bench", [10.0, 0.0], false);
    let before = map.solids();
    let [block] = &before[..] else {
        unreachable!("a footprint is one solid")
    };
    place(&mut map, "open_bench", [10.0, 0.0], false);
    let parts = &map.solids()[1..];
    assert_eq!(parts.len(), triangles);
    // Both stand on the same ground, and no triangle fills the whole block.
    let low = parts.iter().map(|s| s.bottom).fold(f32::MAX, f32::min);
    assert!((low - block.bottom).abs() < 0.05);
    assert!(parts.iter().all(|s| s.top <= block.top + 0.05));
    assert!(parts.iter().any(|s| s.bottom > block.bottom + 0.2));
}

#[test]
fn hostile_objects_and_assets_are_refused() {
    let library = Library::load(&library_dir());
    let bench = library.get("bench").unwrap_or_else(|| unreachable!());
    let manifest = |version: u32| {
        format!(
            r#"{{"format":"atlascraft-project","version":{version},"settings":{{"cell_size":1}}}}"#
        )
        .into_bytes()
    };
    let load = |entries: &[(&str, &[u8])]| {
        let mut writer = Writer::new();
        for (name, data) in entries {
            assert!(writer.add(name, data, Compression::Deflated).is_ok());
        }
        Document::from_bytes(&writer.finish().unwrap_or_default())
    };
    let objects = |asset: &str, id: u64, yaw: f64| {
        format!(
            r#"{{"next_id":2,"objects":[{{"id":{id},"asset":"{asset}","foundation":null,
                "position":[0,0],"yaw":{yaw},"adapt_terrain":true}}]}}"#
        )
        .into_bytes()
    };
    let project = |listed: &[u8], model: &[u8]| {
        load(&[
            ("project.json", &manifest(2)),
            ("objects.json", listed),
            ("assets/bench/asset.json", bench.json()),
            ("assets/bench/model.glb", model),
        ])
    };
    let good = objects("bench", 1, 0.0);
    assert!(project(&good, bench.model()).is_ok());
    assert!(project(&objects("car", 1, 0.0), bench.model()).is_err());
    assert!(project(&objects("bench", 7, 0.0), bench.model()).is_err());
    assert!(project(&objects("bench", 1, 360.0), bench.model()).is_err());
    assert!(project(&good, &bench.model()[..40]).is_err());
    // An asset nobody uses would be lost on saving.
    let unused = br#"{"next_id":1,"objects":[]}"#;
    assert!(project(unused, bench.model()).is_err());
    assert!(load(&[("project.json", &manifest(1))]).is_ok());
    assert!(matches!(
        load(&[("project.json", &manifest(5))]),
        Err(ProjectError::Version(5))
    ));

    let described = String::from_utf8_lossy(bench.json()).into_owned();
    for (from, to) in [
        ("\"bench\"", "\"../bench\""),
        ("\"height\": ", "\"height\": 4"),
        ("\"street\"", "\"spaceships\""),
    ] {
        let changed = described.replacen(from, to, 1);
        assert_ne!(changed, described);
        assert!(Asset::new(changed.into_bytes(), bench.model().to_vec()).is_err());
    }
    for at in (0..bench.model().len()).step_by(97) {
        let mut damaged = bench.model().to_vec();
        if let Some(byte) = damaged.get_mut(at) {
            *byte ^= 0x5A;
        }
        // Any answer will do as long as there is one.
        let _ = Asset::new(bench.json().to_vec(), damaged);
    }
}
