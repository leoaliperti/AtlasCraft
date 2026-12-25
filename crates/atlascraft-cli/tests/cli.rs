//! The tool as a user or agent runs it: arguments in, streams and exit code out.

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};

    /// Exit code, stdout and stderr of one invocation.
    fn run(args: &[&str], input: &str) -> (u8, String, String) {
        let args = std::iter::once("atlascraft-cli")
            .chain(args.iter().copied())
            .map(OsString::from);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = atlascraft_cli::run(args, input.as_bytes(), &mut out, &mut err);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (code, text(out), text(err))
    }

    /// An empty folder holding `read`, `write` and `outside`.
    fn folders(name: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("atlascraft-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for folder in ["read", "write", "outside"] {
            std::fs::create_dir_all(base.join(folder)).unwrap();
        }
        base
    }

    /// The results of tool calls sent to one MCP server confined to `base`.
    fn mcp(base: &Path, calls: &[(&str, Value)]) -> Vec<Value> {
        let input: String = calls
            .iter()
            .enumerate()
            .map(|(id, (name, arguments))| {
                let request = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": name, "arguments": arguments}});
                format!("{request}\n")
            })
            .collect();
        let read = base.join("read");
        let write = base.join("write");
        let args = [
            "mcp",
            "--headless",
            "--automation-read-root",
            read.to_str().unwrap(),
            "--automation-write-root",
            write.to_str().unwrap(),
        ];
        let (code, out, err) = run(&args, &input);
        assert_eq!(code, 0, "{err}");
        out.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["result"].clone())
            .collect()
    }

    #[test]
    fn assets_are_imported_placed_and_kept_with_the_project() {
        let base = folders("objects");
        let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library");
        // A new asset made from a built-in one, and a broken copy of it.
        for (folder, height) in [("my_bench", "0.97"), ("tall_bench", "9")] {
            let to = base.join("read").join(folder);
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(library.join("bench/model.glb"), to.join("model.glb")).unwrap();
            let json = std::fs::read(library.join("bench/asset.json")).unwrap();
            let mut json: Value = serde_json::from_slice(&json).unwrap();
            json["id"] = json!(folder);
            json["height"] = json!(height.parse::<f64>().unwrap());
            std::fs::write(to.join("asset.json"), json.to_string()).unwrap();
        }
        let read = |name: &str| json!({"path": base.join("read").join(name).to_str().unwrap()});
        let ground = json!({"mode": "flatten", "height": 5, "radius": 40, "points": [[0, 0]]});
        let results = mcp(
            &base,
            &[
                ("brush_stroke", ground),
                ("asset_guide", json!({})),
                ("asset_import", read("tall_bench")),
                ("asset_import", read("my_bench")),
                ("asset_list", json!({})),
                (
                    "object_place",
                    json!({"asset": "my_bench", "position": [3, 4]}),
                ),
                (
                    "batch",
                    json!({"commands": [
                        {"type": "object_place", "asset": "house_small", "position": [-10, 0]},
                        {"type": "object_rotate", "id": 1, "yaw": 450},
                    ]}),
                ),
                // The second command fails, so the first is taken back.
                (
                    "batch",
                    json!({"commands": [
                        {"type": "object_delete", "id": 1},
                        {"type": "object_delete", "id": 99},
                    ]}),
                ),
                ("object_move", json!({"id": 1, "position": [6, 4]})),
                ("map_save", json!({"path": "town.atlas"})),
                ("map_new", json!({})),
                ("map_open", json!({"path": "town.atlas"})),
                ("object_list", json!({})),
                ("render_top", json!({"size": 64})),
                ("render_view", json!({"width": 96, "height": 64})),
            ],
        );
        assert!(
            data(&results[1])["guide"]
                .as_str()
                .unwrap()
                .contains("footprint")
        );
        assert!(failed(&results[2]) && results[2].to_string().contains("height"));
        data(&results[3]);
        let ids: Vec<Value> = data(&results[4])["assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].clone())
            .collect();
        assert!(ids.contains(&json!("my_bench")) && ids.contains(&json!("house_small")));
        assert_eq!(data(&results[5])["object"]["y"], json!(5.0));
        assert_eq!(data(&results[6])["placed"], json!([2]));
        assert!(failed(&results[7]));
        data(&results[8]);
        data(&results[9]);
        let objects = data(&results[12])["objects"].clone();
        assert_eq!(objects.as_array().unwrap().len(), 2);
        assert_eq!(objects[0]["asset"], json!("my_bench"));
        assert_eq!(objects[0]["position"], json!([6.0, 4.0]));
        assert_eq!(objects[0]["yaw"], json!(90.0));
        for picture in &results[13..] {
            assert_eq!(picture["content"][0]["mimeType"], "image/png", "{picture}");
        }
    }

    fn failed(result: &Value) -> bool {
        result["isError"] == true
    }

    fn data(result: &Value) -> Value {
        assert!(!failed(result), "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn mcp_needs_both_roots() {
        let base = folders("roots");
        let read = base.join("read");
        for args in [
            vec!["mcp"],
            vec!["mcp", "--automation-read-root", read.to_str().unwrap()],
        ] {
            let (code, out, err) = run(&args, "");
            assert_eq!(code, 1);
            assert!(out.is_empty() && err.contains("root"), "{err}");
        }
        assert_eq!(run(&["mcp", "--nope"], "").0, 2);
        assert_eq!(run(&["run", "--version"], "").0, 0);
    }

    #[test]
    fn strokes_batches_and_undo_reach_the_saved_file() {
        let base = folders("edit");
        let plateau = json!({"mode": "flatten", "height": 10, "radius": 16, "points": [[0, 0]]});
        let stroke = |radius: f64| {
            json!({"type": "stroke", "mode": "raise", "radius": radius, "hardness": 1,
                "shape": "circle", "strength": 1, "points": [[0, 0]]})
        };
        let here = json!({"min_x": 0, "min_z": 0, "max_x": 1, "max_z": 1, "columns": 2, "rows": 2});
        let results = mcp(
            &base,
            &[
                ("brush_stroke", plateau),
                ("batch", json!({"commands": [stroke(4.0), stroke(4.0)]})),
                ("map_heights", here.clone()),
                ("undo", json!({})),
                ("map_heights", here.clone()),
                // The second command is out of range, so the first is taken back.
                (
                    "batch",
                    json!({"commands": [stroke(4.0), stroke(10_000.0)]}),
                ),
                ("map_heights", here.clone()),
                ("map_new", json!({})),
                ("map_save", json!({"path": "island.atlas"})),
                ("map_new", json!({})),
                ("map_open", json!({"path": "island.atlas"})),
                ("map_heights", here),
                ("render_top", json!({"size": 64})),
                ("render_view", json!({"width": 96, "height": 64})),
            ],
        );
        let height = |i: usize| data(&results[i])["heights"][0][0].clone();
        assert_eq!(height(2), json!(12.0));
        assert_eq!(height(4), json!(10.0));
        assert!(failed(&results[5]));
        assert_eq!(height(6), json!(10.0));
        assert!(
            failed(&results[7]),
            "unsaved work must not be dropped silently"
        );
        assert_eq!(height(11), json!(10.0));
        for picture in &results[12..] {
            assert_eq!(picture["content"][0]["mimeType"], "image/png", "{picture}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn nothing_outside_the_roots_is_touched() {
        let base = folders("escape");
        let secret = base.join("outside/secret.atlas");
        std::fs::write(&secret, "marker").unwrap();
        std::os::unix::fs::symlink(&secret, base.join("write/link.atlas")).unwrap();
        std::fs::hard_link(&secret, base.join("write/hard.atlas")).unwrap();
        let outside = secret.to_str().unwrap();
        let read_only = base.join("read/new.atlas");
        let mut calls = Vec::new();
        for path in [
            outside,
            "../outside/secret.atlas",
            "link.atlas",
            "hard.atlas",
        ] {
            calls.push(("map_open", json!({"path": path})));
            calls.push(("map_save", json!({"path": path, "overwrite": true})));
        }
        calls.push(("map_save", json!({"path": read_only.to_str().unwrap()})));
        for result in mcp(&base, &calls) {
            assert!(failed(&result), "{result}");
            assert!(!result.to_string().contains("marker"));
        }
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "marker");
        assert!(!read_only.exists());
    }

    #[test]
    fn a_script_replaces_a_project_only_when_asked() {
        let base = folders("script");
        let script = base.join("script.json");
        let project = base.join("map.atlas");
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let (script_text, project_text) = (text(&script), text(&project));
        let stroke = r#"{"type":"stroke","mode":"raise","radius":8,"hardness":0.5,"shape":"circle","strength":1,"points":[[0,0]]}"#;
        std::fs::write(&script, format!("[{stroke}]")).unwrap();
        let new = ["run", &script_text, "--new", "--output", &project_text];
        assert_eq!(run(&new, "").0, 0);
        let saved = std::fs::read(&project).unwrap();
        assert_eq!(run(&new, "").0, 1);
        let change = ["run", &script_text, "--project", &project_text];
        assert_eq!(run(&change, "").0, 2);
        // A refused command leaves the project as it was.
        std::fs::write(&script, format!(r#"[{stroke},{{"type":"redo"}}]"#)).unwrap();
        let in_place = [&change[..], &["--in-place"]].concat();
        assert_eq!(run(&in_place, "").0, 1);
        assert_eq!(std::fs::read(&project).unwrap(), saved);
        std::fs::write(&script, format!(r#"{{"commands":[{stroke}]}}"#)).unwrap();
        assert_eq!(run(&in_place, "").0, 0);
        assert_ne!(std::fs::read(&project).unwrap(), saved);
    }

    #[test]
    fn a_script_uses_assets_from_another_folder() {
        let base = folders("assets");
        let more = base.join("more");
        let bench = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library/bench");
        let add = |id: &str, collision: &str| {
            let to = more.join(id);
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(bench.join("model.glb"), to.join("model.glb")).unwrap();
            let json = std::fs::read(bench.join("asset.json")).unwrap();
            let mut json: Value = serde_json::from_slice(&json).unwrap();
            json["id"] = json!(id);
            json["collision"] = json!(collision);
            std::fs::write(to.join("asset.json"), json.to_string()).unwrap();
        };
        add("open_bench", "mesh");
        let text = |name: &str| base.join(name).to_str().unwrap().to_owned();
        let (script, project, output) = (text("script.json"), text("map.atlas"), text("out"));
        let commands = json!([
            {"type": "stroke", "mode": "raise", "radius": 8, "hardness": 0.5, "shape": "circle",
                "strength": 1, "points": [[0, 0]]},
            {"type": "object_place", "asset": "open_bench", "position": [0, 0]},
        ]);
        std::fs::write(&script, commands.to_string()).unwrap();
        let new = ["run", &script, "--new", "--output", &project];
        assert_eq!(run(&new, "").0, 1, "the asset is not a built-in one");
        let more_text = text("more");
        let with_assets = [&new[..], &["--assets", &more_text]].concat();
        let (code, _, err) = run(&with_assets, "");
        assert_eq!(code, 0, "{err}");

        let export = [
            "export",
            "unreal",
            "--project",
            &project,
            "--output",
            &output,
        ];
        assert_eq!(run(&export, "").0, 0);
        let manifest = std::fs::read(base.join("out/manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        let assets = manifest["assets"].as_array().unwrap();
        let open = assets.iter().find(|a| a["id"] == "open_bench").unwrap();
        assert_eq!(open["collision"], json!({"type": "mesh"}));

        // A folder with a broken asset is refused by name, and nothing is saved.
        add("broken_bench", "soft");
        std::fs::remove_file(&project).unwrap();
        let (code, _, err) = run(&with_assets, "");
        assert_eq!(code, 1);
        assert!(err.contains("broken_bench"), "{err}");
        assert!(!Path::new(&project).exists());
    }

    #[cfg(unix)]
    #[test]
    fn exports_stay_inside_the_write_root() {
        let base = folders("export");
        let outside = base.join("outside");
        // A folder inside the root whose "models" leads out of it.
        std::fs::create_dir_all(base.join("write/trap")).unwrap();
        std::os::unix::fs::symlink(&outside, base.join("write/trap/models")).unwrap();
        let ground = json!({"mode": "flatten", "height": 5, "radius": 20, "points": [[0, 0]]});
        let export = |path: &str, overwrite: bool| {
            let arguments = json!({"format": "unity", "path": path, "overwrite": overwrite});
            ("map_export", arguments)
        };
        let results = mcp(
            &base,
            &[
                ("brush_stroke", ground),
                export("unity", false),
                export("unity", false),
                export("unity", true),
                export(outside.to_str().unwrap(), true),
                export("../outside", true),
                export("trap", true),
                ("map_save", json!({"path": "map.atlas"})),
            ],
        );
        let refused: Vec<bool> = results.iter().map(failed).collect();
        assert_eq!(
            refused,
            [false, false, true, false, true, true, true, false],
            "{results:?}"
        );
        assert!(base.join("write/unity/manifest.json").is_file());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);

        let project = base.join("write/map.atlas");
        let output = base.join("write/glb");
        let args = [
            "export",
            "glb",
            "--project",
            project.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ];
        let (code, _, err) = run(&args, "");
        assert_eq!(code, 0, "{err}");
        assert!(output.join("map.glb").is_file());
        assert_eq!(run(&args, "").0, 1, "a full folder needs --overwrite");
    }

    #[test]
    fn an_agent_builds_a_road_network_through_the_tools() {
        let base = folders("roads");
        let arms = [[80, 0], [-80, 0], [0, 80], [0, -80]];
        let mut calls = vec![(
            "brush_stroke",
            json!({"mode": "flatten", "radius": 120, "hardness": 1, "shape": "square", "height": 5, "points": [[0, 0]]}),
        )];
        for arm in arms {
            calls.push((
                "road_draw",
                json!({"points": [[0, 0], arm], "sidewalk_left": "default", "sidewalk_right": 2.5}),
            ));
        }
        calls.extend([
            ("roundabout", json!({"position": [2, 2], "radius": 16})),
            (
                "road_settings",
                json!({"max_slope_percent": 8, "traffic": "left"}),
            ),
            (
                "road_edit",
                json!({"action": "insert_node", "segment": 0, "point": [50, 0]}),
            ),
            (
                "road_edit",
                json!({"action": "set_node", "node": 1, "elevation": 5}),
            ),
            (
                "road_edit",
                json!({"action": "set_node", "node": 5, "elevation": 30}),
            ),
            (
                "road_edit",
                json!({"action": "move_node", "node": 99, "position": [0, 0]}),
            ),
            ("road_list", json!({})),
            ("render_top", json!({"size": 128})),
            ("render_view", json!({"width": 96, "height": 64})),
            ("map_save", json!({"path": "roads.atlas"})),
            ("map_open", json!({"path": "roads.atlas"})),
            ("road_settings", json!({})),
        ]);
        let results = mcp(&base, &calls);
        for ((name, arguments), result) in calls.iter().zip(&results) {
            let unknown_node = arguments["node"] == 99;
            assert_eq!(failed(result), unknown_node, "{name}: {result}");
        }
        let at = |name: &str| {
            let index = calls.iter().rposition(|c| c.0 == name).unwrap();
            data(&results[index])
        };
        let list = at("road_list");
        let nodes = list["nodes"].as_array().unwrap();
        assert!(nodes.iter().any(|n| n["roundabout"]["radius"] == 16.0));
        assert_eq!(list["segments"].as_array().unwrap().len(), 5);
        // The fixed height is too high to reach at 8 percent: said, not hidden.
        assert!(!list["warnings"].as_array().unwrap().is_empty());
        assert_eq!(at("road_settings")["traffic"], "left");
    }

    #[test]
    fn an_agent_adds_water_and_paints_a_forest_through_the_tools() {
        let base = folders("nature");
        let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/library");
        // The server finds the built-in library from the test executable, inside the repository.
        assert!(library.is_dir());
        let results = mcp(
            &base,
            &[
                (
                    "brush_stroke",
                    json!({"mode": "flatten", "radius": 60, "hardness": 0.9, "height": 5, "points": [[0, 0]]}),
                ),
                (
                    "river_add",
                    json!({"points": [[-30, -15], [30, -15]], "width": 6, "depth": 1.5}),
                ),
                (
                    "brush_preset_create",
                    json!({"name": "rocks", "assets": [{"asset": "rock"}], "density": 3, "align": "slope"}),
                ),
                (
                    "brush_paint",
                    json!({"preset": "rocks", "points": [[0, 10]], "radius": 15, "seed": 4}),
                ),
                ("lake_add", json!({"point": [0, 20], "level": 9})),
                ("brush_preset_list", json!({})),
                ("river_list", json!({})),
                ("render_top", json!({"size": 128})),
                ("render_view", json!({"width": 96, "height": 64})),
                ("map_save", json!({"path": "nature.atlas"})),
                ("scatter_erase", json!({"points": [[0, 10]], "radius": 30})),
                ("map_summary", json!({})),
            ],
        );
        let text = |i: usize| {
            results[i]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let data = |i: usize| serde_json::from_str::<Value>(&text(i)).unwrap();
        for (i, result) in results.iter().enumerate() {
            assert_eq!(result["isError"] == true, i == 4, "call {i}: {result}");
        }
        assert!(text(4).contains("leak"), "{}", text(4));
        assert!(data(1)["id"].as_u64().is_some());
        assert!(data(3)["painted"][0]["instances"].as_u64().unwrap() > 0);
        assert!(data(5)["on_map"][0]["instances_shown"].as_u64().unwrap() > 0);
        assert_eq!(data(11)["instances"], 0);
        assert_eq!(data(11)["rivers"], 1);
    }

    #[test]
    fn an_agent_paints_surfaces_and_marks_places_through_the_tools() {
        let base = folders("places");
        let field = json!([[-20, -20], [20, -20], [20, 20], [-20, 20]]);
        let results = mcp(
            &base,
            &[
                (
                    "brush_stroke",
                    json!({"mode": "flatten", "height": 5, "radius": 60, "points": [[0, 0]]}),
                ),
                (
                    "surface_paint",
                    json!({"surface": "mud", "radius": 3, "points": [[0, 0], [10, 0]]}),
                ),
                ("start_set", json!({"position": [1, 2], "yaw": 90})),
                (
                    "batch",
                    json!({"commands": [
                        {"type": "bounds_set", "points": field},
                        {"type": "zone_add", "name": "Field", "points": field},
                    ]}),
                ),
                // Refused: the outline crosses itself.
                (
                    "zone_add",
                    json!({"name": "Knot", "points": [[0, 0], [9, 9], [9, 0], [0, 9]]}),
                ),
                ("map_save", json!({"path": "field.atlas"})),
                ("map_open", json!({"path": "field.atlas"})),
                ("place_list", json!({})),
                ("map_summary", json!({})),
                ("undo", json!({})),
                ("render_top", json!({"size": 64})),
            ],
        );
        assert_eq!(data(&results[1])["surfaces_changed"], json!(true));
        let zone = data(&results[3])["new_zones"][0].clone();
        assert!(failed(&results[4]) && results[4].to_string().contains("cross"));
        let places = data(&results[7]);
        assert_eq!(
            places["start"],
            json!({"position": [1.0, 2.0], "yaw": 90.0})
        );
        assert_eq!(places["bounds"].as_array().unwrap().len(), 4);
        assert_eq!(places["zones"][0]["name"], "Field");
        assert_eq!(places["zones"][0]["id"], zone);
        let mud = data(&results[8])["painted_surfaces_m2"]["mud"].clone();
        assert!((80.0..100.0).contains(&mud.as_f64().unwrap()), "{mud}");
        assert!(failed(&results[9]), "a loaded map has no history");
        assert_eq!(results[10]["content"][0]["mimeType"], "image/png");
    }
}
