//! An asymmetric map exported for every engine, read back and compared with the map. Nothing
//! here runs an engine: the engines' conventions are the ones the crate documents.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::convert::Infallible;
    use std::path::Path;
    use std::sync::Arc;

    use atlascraft_core::{Command, Document, Library, Mode, Shape, Stroke, to_world};
    use atlascraft_export::{ExportError, Format, Options, export};
    use serde_json::Value;

    fn flatten(document: &mut Document, centre: [f64; 2], radius: f64, height: f32) {
        let stroke = Stroke {
            mode: Mode::Flatten,
            radius,
            hardness: 0.8,
            shape: Shape::Circle,
            strength: 1.0,
            points: vec![centre],
            height: Some(height),
            continues: false,
        };
        document.execute(&Command::Stroke(stroke)).unwrap();
    }

    /// Low land, a hill to the north-east, and a house that faces east.
    fn island() -> Document {
        let mut document = Document::default();
        let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library");
        document.set_library(Arc::new(Library::load(&library)));
        flatten(&mut document, [0.0, 0.0], 40.0, 3.0);
        flatten(&mut document, [30.0, -20.0], 10.0, 25.0);
        document
            .execute(&Command::ObjectPlace {
                asset: "house_small".to_owned(),
                position: [-12.0, 7.0],
                yaw: 90.0,
                adapt_terrain: true,
            })
            .unwrap();
        document
    }

    fn files(document: &Document, format: Format, tile_size: u32) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        let report = export(document, format, Options { tile_size }, |name, bytes| {
            files.insert(name.to_owned(), bytes.to_vec());
            Ok::<_, Infallible>(())
        })
        .unwrap();
        assert_eq!(report.files.len(), files.len());
        files
    }

    fn number(value: &Value) -> f64 {
        value.as_f64().unwrap()
    }

    fn xyz(value: &Value) -> [f64; 3] {
        ["x", "y", "z"].map(|axis| number(&value[axis]))
    }

    fn close(a: [f64; 3], b: [f64; 3], tolerance: f64) {
        assert!(
            (0..3).all(|i| (a[i] - b[i]).abs() <= tolerance),
            "{a:?} is not {b:?}"
        );
    }

    #[test]
    fn roads_and_bridges_are_exported_as_models() {
        let mut map = island();
        let road = serde_json::from_value(serde_json::json!(
            {"type": "road_draw", "level": 1, "points": [[-30.0, 20.0], [30.0, 20.0]]}
        ))
        .unwrap();
        map.execute(&road).unwrap();
        for format in [Format::Unity, Format::Unreal] {
            let files = files(&map, format, 129);
            let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
            let roads: Vec<_> = manifest["instances"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i["asset"].as_str())
                .filter(|asset| asset.starts_with("road-network"))
                .collect();
            assert!(!roads.is_empty());
            for asset in roads {
                let model = &files[&format!("models/{asset}.glb")];
                let text = String::from_utf8_lossy(model);
                assert!(text.contains("asphalt"));
            }
        }
        let whole = files(&map, Format::Glb, 129);
        let text = String::from_utf8_lossy(&whole["map.glb"]);
        assert!(text.contains("bridge-concrete") && text.contains("road-network"));
    }

    #[test]
    fn rivers_and_painted_instances_are_exported() {
        let mut map = island();
        map.execute(&Command::RiverAdd {
            points: vec![[-30.0, -10.0], [30.0, 10.0]],
            width: 5.0,
            depth: 1.0,
        })
        .unwrap();
        map.execute(&Command::BrushPaint {
            preset: "forest_palm".to_owned(),
            points: vec![[5.0, 20.0]],
            radius: 12.0,
            seed: 0,
        })
        .unwrap();
        let painted = map.instances().count();
        assert!(painted > 0);
        for format in [Format::Unity, Format::Unreal] {
            let files = files(&map, format, 129);
            assert!(files.contains_key("models/inland-water.glb"));
            let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
            let instances = manifest["instances"].as_array().unwrap();
            let of = |prefix: &str| {
                instances
                    .iter()
                    .filter(|i| i["asset"].as_str().unwrap().starts_with(prefix))
                    .count()
            };
            assert_eq!(of("tree_palm") + of("bush"), painted);
            assert_eq!(of("inland"), 1);
        }
        let whole = files(&map, Format::Glb, 129);
        let text = String::from_utf8_lossy(&whole["map.glb"]);
        assert!(text.contains("rivers_and_lakes") && text.contains("tree_palm_p"));
    }

    #[test]
    fn roads_surfaces_and_places_reach_the_game_where_the_map_has_them() {
        let mut map = island();
        for command in [
            serde_json::json!({"type": "road_draw", "forward": 2, "backward": 1,
                "points": [[-30.0, 20.0], [30.0, 20.0]]}),
            serde_json::json!({"type": "surface_paint", "surface": "mud", "radius": 4,
                "points": [[-20.0, 20.0]]}),
            serde_json::json!({"type": "surface_paint", "surface": "slippery", "radius": 2,
                "points": [[8.0, -14.0]]}),
            serde_json::json!({"type": "start_set", "position": [-20.0, 30.0], "yaw": 90.0}),
            serde_json::json!({"type": "bounds_set",
                "points": [[-35.0, -35.0], [35.0, -35.0], [0.0, 35.0]]}),
            serde_json::json!({"type": "zone_add", "name": "North field",
                "points": [[-5.0, -30.0], [5.0, -30.0], [5.0, -20.0]]}),
        ] {
            map.execute(&serde_json::from_value(command).unwrap())
                .unwrap();
        }
        // The unit, and which of the exported axes is the map's z, with its sign.
        for (format, unit, south, sign) in [
            (Format::Unity, 1.0, "z", -1.0),
            (Format::Unreal, 100.0, "y", 1.0),
        ] {
            let files = files(&map, format, 129);
            let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
            let at = |p: &Value| [number(&p["x"]) / unit, sign * number(&p[south]) / unit];

            let road = &manifest["roads"][0];
            assert_eq!(number(&road["width"]), 9.75 * unit);
            assert_eq!(
                (&road["lanes_forward"], &road["closed"]),
                (&2.into(), &false.into())
            );
            let points = road["points"].as_array().unwrap();
            assert_eq!(at(&points[0]), [-30.0, 20.0]);
            assert_eq!(at(&points[points.len() - 1]), [30.0, 20.0]);

            let grid = &manifest["surfaces"];
            let bytes = &files["terrain/surfaces.r8"];
            let columns = number(&grid["columns"]) as usize;
            assert_eq!(bytes.len(), columns * number(&grid["rows"]) as usize);
            let first = at(&grid["first"]);
            let name = |x: f64, z: f64| {
                let [column, row] = [x - first[0], z - first[1]].map(|v| v as usize);
                let index = usize::from(bytes[row * columns + column]);
                grid["names"][index].as_str().unwrap()
            };
            assert_eq!(name(-20.0, 20.0), "mud");
            assert_eq!(name(8.0, -14.0), "slippery");
            assert_eq!(name(-10.0, 0.0), "");

            assert_eq!(at(&manifest["start"]["position"]), [-20.0, 30.0]);
            // East is +X in both; Unity looks along +Z at yaw 0 and Unreal along +X.
            let east = if format == Format::Unity { 90.0 } else { 0.0 };
            assert_eq!(number(&manifest["start"]["yaw"]), east);
            assert_eq!(at(&manifest["bounds"]["points"][2]), [0.0, 35.0]);
            assert_eq!(manifest["zones"][0]["name"], "North field");
            assert_eq!(at(&manifest["zones"][0]["points"][2]), [5.0, -20.0]);

            let painted = files
                .iter()
                .filter(|(name, _)| name.contains("road-network"))
                .any(|(_, glb)| String::from_utf8_lossy(glb).contains("surface-mud"));
            assert!(painted);
        }
        let unreal = files(&map, Format::Unreal, 129);
        assert!(unreal.contains_key("terrain/weight_mud.png"));
        assert!(unreal.contains_key("terrain/weight_slippery.png"));
    }

    /// Sample points that tell north from south and east from west: the hill, its mirror images,
    /// the house and open ground.
    const PROBES: [[i32; 2]; 6] = [[30, -20], [-30, -20], [30, 20], [-20, 30], [0, 0], [17, -9]];

    fn named<'a>(manifest: &'a Value, asset: &str) -> &'a Value {
        let instances = manifest["instances"].as_array().unwrap();
        instances.iter().find(|i| i["asset"] == asset).unwrap()
    }

    /// Checks that each corner of the house lands where the map has it, when the engine turns the
    /// model with \`import\`, then applies \`yaw\` and \`location\`, and the map's world is \`convert\`ed.
    fn placed_like_the_map(
        document: &Document,
        instance: &Value,
        location: &str,
        import: impl Fn([f64; 3]) -> [f64; 3],
        turn: impl Fn([f64; 3], f64) -> [f64; 3],
        convert: impl Fn([f64; 3]) -> [f64; 3],
    ) {
        let house = document.placements().next().unwrap();
        let (yaw, at) = (number(&instance["yaw"]), xyz(&instance[location]));
        // A point in front, one to the side and one above tell every mirroring and turn apart.
        for [x, y, z] in [[0.0, 0.0, 3.0], [2.0, 0.0, 0.0], [0.0, 4.0, 0.0]] {
            let turned = turn(import([x, y, z]), yaw.to_radians());
            let found = [0, 1, 2].map(|i| turned[i] + at[i]);
            let [wx, wz] = to_world(
                house.object.position,
                house.object.yaw,
                [x as f32, z as f32],
            );
            close(found, convert([wx, f64::from(house.y) + y, wz]), 1e-3);
        }
    }

    #[test]
    fn unity_tiles_and_objects_match_the_map() {
        let document = island();
        let files = files(&document, Format::Unity, 33);
        let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        let resolution = manifest["height_resolution"].as_u64().unwrap() as usize;
        assert_eq!(resolution, 33);
        let size = xyz(&manifest["tile_size"]);
        let tiles = manifest["tiles"].as_array().unwrap();
        assert!(tiles.len() > 4);

        // Heights by Unity position, in metres; tiles must agree where they touch.
        let mut heights: BTreeMap<[i64; 2], f64> = BTreeMap::new();
        let mut shared = 0;
        for tile in tiles {
            let origin = xyz(&tile["position"]);
            let raw = &files[tile["height"].as_str().unwrap()];
            assert_eq!(raw.len(), resolution * resolution * 2);
            for (index, value) in raw.as_chunks::<2>().0.iter().enumerate() {
                let at = [
                    origin[0] as i64 + (index % resolution) as i64,
                    origin[2] as i64 + (index / resolution) as i64,
                ];
                let value = u16::from_le_bytes(*value);
                let height = origin[1] + f64::from(value) / f64::from(u16::MAX) * size[1];
                if let Some(other) = heights.insert(at, height) {
                    assert_eq!(other, height, "seam at {at:?}");
                    shared += 1;
                }
            }
            let splat = &files[tile["splat"].as_str().unwrap()];
            let texels = resolution - 1;
            assert_eq!(splat.len(), texels * texels * 3);
            assert!(
                splat.as_chunks::<3>().0.iter().all(|w| w
                    .iter()
                    .map(|&v| u32::from(v))
                    .sum::<u32>()
                    == 255)
            );
        }
        assert!(shared > 0);
        for [x, z] in PROBES {
            let painted = document.terrain().sample(x, z);
            let expected = painted.map(f64::from);
            let found = heights[&[i64::from(x), i64::from(-z)]];
            match expected {
                Some(height) => assert!((found - height).abs() < 0.01, "{x} {z}: {found}"),
                None => assert!(found < 0.0),
            }
        }

        placed_like_the_map(
            &document,
            named(&manifest, "house_small"),
            "position",
            // glTFast negates X; Unity turns +Z towards +X.
            |[x, y, z]| [-x, y, z],
            |[x, y, z], a| [x * a.cos() + z * a.sin(), y, -x * a.sin() + z * a.cos()],
            |[x, y, z]| [x, y, -z],
        );
    }

    #[test]
    fn unreal_landscape_and_objects_match_the_map() {
        let document = island();
        let files = files(&document, Format::Unreal, 513);
        let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        let landscape = &manifest["landscape"];
        let mut reader = png::Decoder::new(std::io::Cursor::new(&files["terrain/height.png"]))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
        let width = landscape["size_x"].as_u64().unwrap() as usize;
        let height = landscape["size_y"].as_u64().unwrap() as usize;
        assert_eq!((info.width as usize, info.height as usize), (width, height));
        let raw = &files["terrain/height.r16"];
        assert!(
            pixels
                .as_chunks::<2>()
                .0
                .iter()
                .zip(raw.as_chunks::<2>().0)
                .all(|(big, little)| *big == [little[1], little[0]])
        );
        let (location, scale) = (xyz(&landscape["location"]), xyz(&landscape["scale"]));
        for [x, z] in PROBES {
            // Unreal X is east and Y south, in centimetres.
            let column = ((f64::from(x) * 100.0 - location[0]) / scale[0]).round();
            let row = ((f64::from(z) * 100.0 - location[1]) / scale[1]).round();
            if column < 0.0 || row < 0.0 || column >= width as f64 || row >= height as f64 {
                continue;
            }
            let index = row as usize * width + column as usize;
            let value = f64::from(u16::from_le_bytes([raw[2 * index], raw[2 * index + 1]]));
            let found = (location[2] + (value - 32768.0) * scale[2] / 128.0) / 100.0;
            match document.terrain().sample(x, z) {
                Some(height) => assert!((found - f64::from(height)).abs() < 0.01, "{x} {z}"),
                None => assert!(found < 0.0),
            }
        }

        // Footprint collision is a box as high as the asset; water is not solid.
        let house = document.library().get("house_small").unwrap().info();
        let model = |id: &str| {
            let assets = manifest["assets"].as_array().unwrap();
            assets.iter().find(|a| a["id"] == id).unwrap()["collision"].clone()
        };
        let solid = model("house_small");
        assert_eq!(solid["type"], "box");
        let [width, depth, top] = xyz(&solid["max"]);
        close(
            [0.0, 0.0, top],
            [0.0, 0.0, 100.0 * f64::from(house.height)],
            0.1,
        );
        assert!(house.footprint.iter().all(|p| {
            100.0 * f64::from(p[0]) <= width + 0.1 && 100.0 * f64::from(p[1]) <= depth + 0.1
        }));
        assert_eq!(model("sea-water")["type"], "none");

        placed_like_the_map(
            &document,
            named(&manifest, "house_small"),
            "location",
            // Unreal's glTF import swaps Y and Z; its yaw turns +X towards +Y.
            |[x, y, z]| [100.0 * x, 100.0 * z, 100.0 * y],
            |[x, y, z], a| [x * a.cos() - y * a.sin(), x * a.sin() + y * a.cos(), z],
            |[x, y, z]| [100.0 * x, 100.0 * z, 100.0 * y],
        );
    }

    #[test]
    fn the_glb_holds_the_ground_and_the_objects_where_they_are() {
        let document = island();
        let files = files(&document, Format::Glb, 513);
        let limits = craft_mesh::Limits::default();
        let scene =
            craft_mesh::gltf::read(&files["map.glb"], &limits, &mut craft_mesh::no_external)
                .unwrap();
        scene.validate().unwrap();
        let ground = document.terrain().sample(30, -20).unwrap();
        assert!(
            scene
                .meshes
                .iter()
                .flat_map(|m| &m.positions)
                .any(|p| *p == [30.0, f64::from(ground), -20.0])
        );
        let house = scene
            .nodes
            .iter()
            // The wrapper of the first object; the model's own nodes are under it.
            .find(|n| n.name == "house_small_1")
            .unwrap();
        // The front of the model, +Z, must point east.
        let m = house.transform;
        close([m[8], m[9], m[10]], [1.0, 0.0, 0.0], 1e-6);
        close([m[12], m[14], 0.0], [-12.0, 7.0, 0.0], 1e-6);
    }

    #[test]
    fn what_cannot_be_exported_is_refused() {
        let nothing = |_: &str, _: &[u8]| Ok::<_, Infallible>(());
        let empty = export(
            &Document::default(),
            Format::Glb,
            Options::default(),
            nothing,
        );
        assert!(matches!(empty, Err(ExportError::Empty)));
        let odd = export(
            &island(),
            Format::Unity,
            Options { tile_size: 100 },
            nothing,
        );
        assert!(matches!(odd, Err(ExportError::TileSize)));
    }
}
