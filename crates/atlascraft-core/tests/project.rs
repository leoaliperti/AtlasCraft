mod common;

use atlascraft_core::{CellSize, Document, Mode, ProjectError, Settings};
use common::{brush, paint, samples};
use craft_zip::{Compression, Writer};

fn island() -> Document {
    let mut map = Document::new(Settings {
        cell_size: CellSize::Half,
    });
    paint(
        &mut map,
        brush(Mode::Raise, 5.0, &[[0.0, 0.0], [90.0, -30.0]]),
    );
    paint(&mut map, brush(Mode::Lower, 5.0, &[[200.0, 200.0]]));
    map
}

#[test]
fn a_saved_map_reopens_within_a_centimetre() {
    let map = island();
    let path = std::env::temp_dir().join(format!("atlascraft-{}.atlas", std::process::id()));
    map.save(&path).unwrap();
    let loaded = Document::load(&path);
    std::fs::remove_file(&path).unwrap();
    let loaded = loaded.unwrap();
    assert_eq!(loaded.settings(), map.settings());
    let (a, b) = (samples(&map), samples(&loaded));
    assert_eq!(a.len(), b.len());
    for (a, b) in a.iter().zip(&b) {
        assert_eq!((a.0, a.1), (b.0, b.1));
        assert!((a.2 - b.2).abs() <= 0.0051);
    }
}

#[test]
fn older_projects_still_open() {
    let mut writer = Writer::new();
    let chunk = vec![0; 128 * 128 * 4];
    for (name, data) in [
        (
            "project.json",
            &br#"{"format":"atlascraft-project","version":2,"settings":{"cell_size":1}}"#[..],
        ),
        ("chunks/0_0.bin", &chunk),
        ("objects.json", br#"{"next_id":1,"objects":[]}"#),
    ] {
        writer.add(name, data, Compression::Deflated).unwrap();
    }
    let loaded = Document::from_bytes(&writer.finish().unwrap()).unwrap();
    assert_eq!(loaded.terrain().height_at(10.0, 10.0), Some(0.0));

    let mut writer = Writer::new();
    for (name, data) in [
        (
            "project.json",
            &br#"{"format":"atlascraft-project","version":4,"settings":{"cell_size":1}}"#[..],
        ),
        ("chunks/0_0.bin", &chunk),
        ("objects.json", br#"{"next_id":8,"objects":[]}"#),
        (
            "water.json",
            br#"{"rivers":[{"id":3,"points":[[5,5],[100,5]],"width":4,"depth":1}],"lakes":[]}"#,
        ),
        ("brushes.json", br#"{"presets":[]}"#),
        ("scatter.json", br#"{"kinds":[]}"#),
        ("scatter.bin", b""),
    ] {
        writer.add(name, data, Compression::Deflated).unwrap();
    }
    let loaded = Document::from_bytes(&writer.finish().unwrap()).unwrap();
    assert_eq!(loaded.rivers().count(), 1);
    assert!(loaded.surfaces().is_empty() && loaded.places().start().is_none());
}

#[test]
fn hostile_files_are_refused_without_panicking() {
    let manifest: &[u8] =
        br#"{"format":"atlascraft-project","version":1,"settings":{"cell_size":1}}"#;
    let chunk = vec![0; 128 * 128 * 4];
    let load = |entries: &[(&str, &[u8])]| {
        let mut writer = Writer::new();
        for (name, data) in entries {
            writer.add(name, data, Compression::Deflated).unwrap();
        }
        Document::from_bytes(&writer.finish().unwrap())
    };
    assert!(load(&[("project.json", manifest), ("chunks/0_-1.bin", &chunk)]).is_ok());

    let huge = vec![0; 1 << 20];
    let too_high = 2_000_000_i32.to_le_bytes().repeat(128 * 128);
    for (name, data) in [
        ("chunks/0_0.bin", &chunk[1..]),
        ("chunks/0_0.bin", &huge[..]),
        ("chunks/0_0.bin", &too_high[..]),
        ("chunks/00_0.bin", &chunk[..]),
        ("chunks/2000000000_0.bin", &chunk[..]),
        ("extra.txt", &chunk[..]),
    ] {
        assert!(load(&[("project.json", manifest), (name, data)]).is_err());
    }
    let newer: &[u8] = br#"{"format":"atlascraft-project","version":6}"#;
    assert!(matches!(
        load(&[("project.json", newer)]),
        Err(ProjectError::Version(6))
    ));
    assert!(load(&[("chunks/0_0.bin", &chunk)]).is_err());

    // Damaged copies of a real project: any result is fine as long as it returns.
    let good = island().to_bytes().unwrap();
    for at in (0..good.len()).step_by(7) {
        let mut damaged = good.clone();
        damaged[at] ^= 0xA5;
        let _ = Document::from_bytes(&damaged);
        let _ = Document::from_bytes(&good[..at]);
    }
}
