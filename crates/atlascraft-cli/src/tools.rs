//! The MCP tools: their names, schemas and texts, and the trait that runs them. Nothing here
//! holds a map, so a session in another process can serve the same tools.

use atlascraft_core::Command;
use craft_mcp_server::{Effect, Info, Options, Server, Tools, object, tool};
use serde_json::{Value, json};

/// Largest number of commands in one `batch`.
pub const MAX_BATCH: usize = 200;
/// Largest `repeat` of `brush_stroke`.
pub const MAX_REPEAT: u64 = 100;
/// Most columns or rows of `map_heights`.
pub const MAX_GRID: u64 = 64;
/// Longest request line.
const MAX_LINE: usize = 4 * 1024 * 1024;

const INSTRUCTIONS: &str = "AtlasCraft edits 3D game maps. Units are metres. Y is up. The map \
lies in the X/Z plane: +X is east (right in the top-down picture), +Z is south (down in it). Sea \
level is y = 0. A map starts empty (void); paint it to make ground, and whatever stays void is \
sea. Ground below 0 is under water. Coordinates may be negative; the map reaches 100000 m from \
the origin and heights 10000 m from sea level.

Objects (houses, trees, cars...) come from asset_list and are placed with object_place; new ones \
are made following asset_guide and added with asset_import.

Water: river_add carves a river along a line from source to mouth, lake_add floods a closed basin. \
Vegetation and props: brush_paint scatters assets along a stroke using a preset (built-in forest_mixed, \
forest_pine, forest_broadleaf, forest_palm, or your own from brush_preset_create); scatter_erase \
removes them. Rivers and lakes are rules over the painted ground: deleting one restores it.

Workflow: map_new or map_open, then brush_stroke, object_place or batch, check with render_top, render_view, \
map_summary and map_heights, then map_save. Changes are only kept on disk by map_save.

When the AtlasCraft window is open and allows agents, the tools act on the map the user sees and \
map_summary says session \"window\": changes show at once, each batch or stroke is one undo step, \
the user can keep or revert them, and camera_view shows what the user looks at. Otherwise the \
session is \"headless\": a map of your own.

Shaping tips: `raise` adds at most `strength` metres per dab, and a dab is stamped every quarter \
radius along the line, so one pass over a point adds about 6 x strength metres and a single point \
only `strength` metres. To set an elevation directly, use `flatten` with `height` and strength 1: \
it builds a flat area of radius hardness x radius that slopes away to the previous ground (sea \
level where void). Finish with `smooth`.";

/// Runs the tools. Arguments have been checked against the top level of the tool's schema.
pub trait Backend {
    /// The MCP tool result of one call; failures are results with `isError`.
    fn call(&mut self, name: &str, args: &Value) -> Value;
    /// What to tell the agent about this session, such as the folders it may use.
    fn describe(&self) -> String;
}

/// A [`Backend`] served with these definitions.
pub struct Served<B>(B);

impl<B: Backend> Tools for Served<B> {
    fn instructions(&self) -> String {
        format!("{INSTRUCTIONS}\n\n{}", self.0.describe())
    }

    fn list(&mut self) -> Vec<Value> {
        definitions()
    }

    fn call(&mut self, name: &str, args: &Value) -> Value {
        self.0.call(name, args)
    }
}

/// An MCP server over `backend`.
pub fn server<B: Backend>(backend: B) -> Server<Served<B>> {
    let info = Info {
        name: "atlascraft",
        title: "AtlasCraft",
        version: env!("CARGO_PKG_VERSION"),
        max_line: MAX_LINE,
    };
    Server::new(info, Served(backend)).with_options(Options {
        tool_errors_as_results: true,
        ..Options::default()
    })
}

/// The properties of a stroke, shared by `brush_stroke` and the commands of `batch`.
fn stroke_properties() -> Value {
    let (low, high) = atlascraft_core::RADIUS_RANGE;
    json!({
        "mode": {"type": "string", "enum": ["raise", "lower", "smooth", "flatten", "erase"],
            "description": "raise/lower add or remove height (void starts at 0). smooth averages neighbours (void stays void). flatten moves towards `height`. erase makes ground void (sea) and ignores hardness and strength."},
        "points": {"type": "array", "minItems": 1, "maxItems": atlascraft_core::MAX_POINTS,
            "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
            "description": "Line the brush follows, as [x, z] world positions in metres. One point stamps once."},
        "radius": {"type": "number", "minimum": low, "maximum": high, "description": "Metres from the centre of the brush to its edge."},
        "hardness": {"type": "number", "minimum": 0, "maximum": 1, "description": "Part of the radius at full strength before fading to 0 at the edge."},
        "shape": {"type": "string", "enum": ["circle", "square"]},
        "strength": {"type": "number", "minimum": 0, "maximum": 1, "description": "raise/lower: metres added per dab. smooth/flatten: fraction of the gap closed per dab."},
        "height": {"type": "number", "description": "flatten only: target height in metres. Default: the height under the first point (0 if void). The area within hardness x radius of the line gets exactly this height (with strength 1); from there to radius it slopes to the previous ground."},
    })
}

fn line(description: &str) -> Value {
    json!({"type": "array", "minItems": 1, "maxItems": atlascraft_core::MAX_POINTS,
        "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
        "description": description})
}

/// The properties of the water, painting and eraser commands, shared by their tools and `batch`.
fn nature_properties() -> Value {
    use atlascraft_core::water::{RIVER_DEPTH, RIVER_WIDTH};
    let (low, high) = atlascraft_core::RADIUS_RANGE;
    json!({
        "points": line("Line of [x, z] world positions in metres. A river runs from the first point (source) to the last (mouth)."),
        "width": {"type": "number", "minimum": RIVER_WIDTH.0, "maximum": RIVER_WIDTH.1, "description": "River: width of the water in metres."},
        "depth": {"type": "number", "minimum": RIVER_DEPTH.0, "maximum": RIVER_DEPTH.1, "description": "River: metres from the water surface to the bed."},
        "point": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "Lake: [x, z] of a place inside the basin, on painted ground below level."},
        "level": {"type": "number", "description": "Lake: height of the water surface in metres."},
        "preset": {"type": "string", "description": "Brush preset name, from brush_preset_list."},
        "radius": {"type": "number", "minimum": low, "maximum": high, "description": "Metres around the line that are painted or erased."},
        "seed": {"type": "integer", "minimum": 0, "description": "Random seed: the same map, stroke and seed give the same result. Default 0."},
        "id": {"type": "integer", "minimum": 1, "description": "Id of the river, lake or object."},
    })
}

fn pick(all: Value, names: &[&str]) -> Value {
    let mut all = all;
    if let Some(map) = all.as_object_mut() {
        map.retain(|name, _| names.contains(&name.as_str()));
    }
    all
}

fn preset_properties() -> Value {
    use atlascraft_core::scatter::{DENSITY_RANGE, MAX_PRESET_ASSETS, SCALE_RANGE, SPACING_RANGE};
    let pair = json!({"type": "array", "items": {"type": "number", "minimum": SCALE_RANGE.0, "maximum": SCALE_RANGE.1}, "minItems": 2, "maxItems": 2,
        "description": "Smallest and largest random scale factor. Default [1, 1]. Assets that shape the ground (buildings, benches) become objects and are not scaled."});
    json!({
        "name": {"type": "string", "description": "a-z, 0-9 and _; saving an existing name replaces it. Built-in forest names are taken."},
        "assets": {"type": "array", "minItems": 1, "maxItems": MAX_PRESET_ASSETS,
            "items": object(json!({
                "asset": {"type": "string", "description": "Asset id, from asset_list."},
                "weight": {"type": "number", "minimum": 0.001, "maximum": 1000, "description": "How often it is picked compared with the others. Default 1."},
            }), &["asset"]),
            "description": "What is scattered."},
        "density": {"type": "number", "minimum": DENSITY_RANGE.0, "maximum": DENSITY_RANGE.1, "description": "Instances per 100 square metres, before exclusions and spacing."},
        "min_spacing": {"type": "number", "minimum": SPACING_RANGE.0, "maximum": SPACING_RANGE.1, "description": "Metres kept between instances. Default 0."},
        "yaw": {"type": "number", "minimum": -360, "maximum": 360, "description": "Facing in degrees before variation. Default 0."},
        "yaw_variation": {"type": "number", "minimum": 0, "maximum": 360, "description": "Width of the random turn around yaw, in degrees. Default 360."},
        "scale": pair,
        "align": {"type": "string", "enum": ["upright", "slope"], "description": "Stand vertical or tilt with the ground. Default upright. Assets that shape the ground stay upright."},
        "max_slope": {"type": "number", "minimum": 0, "maximum": 90, "description": "Steepest ground to put anything on, degrees. Default 90."},
        "avoid_water": {"type": "boolean", "description": "Leave out rivers, lakes and the sea. Default true."},
        "avoid_objects": {"type": "boolean", "description": "Leave out places under objects. Default true."},
    })
}

/// The properties of the object commands, shared by the object tools and `batch`.
fn object_properties() -> Value {
    json!({
        "asset": {"type": "string", "description": "Asset id, from asset_list."},
        "id": {"type": "integer", "minimum": 1, "description": "Object id, from object_place or object_list."},
        "position": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2,
            "description": "World position [x, z] of the object's origin (centre of its base), metres. Its height follows from the ground."},
        "yaw": {"type": "number", "description": "Degrees around the vertical axis: 0 the front faces south (+Z), 90 east (+X), 180 north, 270 west. Default 0."},
        "adapt_terrain": {"type": "boolean", "description": "Let the object level or cut the ground under it, as its asset says; moving or deleting it restores the ground. Default true."},
    })
}

fn only(names: &[&str]) -> Value {
    let mut all = object_properties();
    if let Some(map) = all.as_object_mut() {
        map.retain(|name, _| names.contains(&name.as_str()));
    }
    all
}

fn batch_schema() -> Value {
    let mut properties = stroke_properties();
    if let (Some(all), Value::Object(more)) = (properties.as_object_mut(), object_properties()) {
        all.extend(more);
    }
    // Shared names keep the wording of the stroke.
    if let (Some(all), Value::Object(more)) = (properties.as_object_mut(), nature_properties()) {
        for (name, schema) in more {
            all.entry(name).or_insert(schema);
        }
    }
    properties["type"] = json!({"type": "string",
        "enum": ["stroke", "object_place", "object_move", "object_rotate", "object_delete",
            "river_add", "river_delete", "lake_add", "lake_delete", "brush_paint", "scatter_erase"],
        "description": "stroke needs mode, points, radius, hardness, shape, strength. object_place needs asset and position (yaw, adapt_terrain optional). object_move needs id and position (yaw optional), object_rotate id and yaw, object_delete id. river_add needs points, width, depth; lake_add point and level; river_delete and lake_delete id; brush_paint preset, points, radius (seed optional); scatter_erase points and radius (preset optional)."});
    properties["continues"] = json!({"type": "boolean", "description": "Stroke only: goes on from the previous command, a stroke with the same brush. Default false."});
    let items = object(properties, &["type"]);
    object(
        json!({"commands": {"type": "array", "minItems": 1, "maxItems": MAX_BATCH, "items": items,
            "description": "Commands applied in order."}}),
        &["commands"],
    )
}

fn point_3d(description: &str) -> Value {
    json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": description})
}

/// Every tool.
pub fn definitions() -> Vec<Value> {
    let discard = json!({"type": "boolean", "description": "Set true to drop unsaved changes of the current map. Default false."});
    let path = |text: &str| json!({"type": "string", "description": text});
    let number = |text: &str| json!({"type": "number", "description": text});
    let pixels = |text: &str, high: u32| json!({"type": "integer", "minimum": 64, "maximum": high, "description": text});
    let grid = |text: &str| json!({"type": "integer", "minimum": 2, "maximum": MAX_GRID, "description": text});

    let mut brush = stroke_properties();
    brush["repeat"] = json!({"type": "integer", "minimum": 1, "maximum": MAX_REPEAT,
        "description": "Apply the stroke this many times, as one undo step; with raise/lower each time adds its height again (single point, strength 1, repeat 20 = 20 m at the centre). Default 1."});
    brush["hardness"]["description"] =
        json!("Part of the radius at full strength before fading to 0 at the edge. Default 0.5.");
    brush["strength"]["description"] = json!(
        "raise/lower: metres added per dab. smooth/flatten: fraction of the gap closed per dab. Default 1 for flatten, else 0.5."
    );
    brush["shape"]["description"] = json!("Default circle.");

    vec![
        tool(
            "map_new",
            "New map",
            "Start an empty map, replacing the current one. The session starts with an empty map with 1 m cells.",
            object(
                json!({
                    "cell_size": {"type": "number", "enum": [0.5, 1, 2], "description": "Metres between height samples, fixed for the map. Default 1."},
                    "discard_unsaved": discard,
                }),
                &[],
            ),
            Effect::Replaces,
        ),
        tool(
            "map_open",
            "Open map",
            "Open a .atlas project, replacing the current map. Undo history starts empty.",
            object(
                json!({"path": path("The .atlas file; relative paths start at the first write root."), "discard_unsaved": discard}),
                &["path"],
            ),
            Effect::Replaces,
        ),
        tool(
            "map_save",
            "Save map",
            "Write the map to a .atlas project inside a write root.",
            object(
                json!({
                    "path": path("Must end in .atlas; relative paths start at the first write root. Default: the file the map was opened from or last saved to."),
                    "overwrite": {"type": "boolean", "description": "Allow replacing an existing file other than the map's own. Default false."},
                }),
                &[],
            ),
            Effect::Files,
        ),
        tool(
            "map_export",
            "Export map",
            "Export the map for a game engine into a folder inside a write root. unity: RAW16 terrain tiles, splatmaps, GLB models, manifest.json and a C# editor importer (needs the glTFast package). unreal: Landscape heightmap and weightmaps, GLB models, manifest.json and a Python editor script (the Landscape itself is imported by hand, see README.txt). glb: the whole map as one map.glb.",
            object(
                json!({
                    "format": {"type": "string", "enum": ["unity", "unreal", "glb"], "description": "What to export for."},
                    "path": path("The folder to write into, created if needed; relative paths start at the first write root."),
                    "overwrite": {"type": "boolean", "description": "Allow writing into a folder that is not empty, replacing files of the same name. Default false."},
                    "tile_size": {"type": "integer", "description": "unity only: largest number of samples along one side of a terrain tile, 2^n + 1 from 33 to 4097. Default 513."},
                }),
                &["format", "path"],
            ),
            Effect::Files,
        ),
        tool(
            "map_summary",
            "Map summary",
            "Cell size, file, unsaved changes, painted extent in X/Z (metres), land and underwater area (square metres), lowest and highest height and one position that has the highest (the first found if several do).",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "map_heights",
            "Heights of an area",
            "Heights sampled on a regular grid over a rectangle. Returns x (column positions), z (row positions) and heights[row][column] in metres, null where void. Samples are points, not averages: small features between them are missed.",
            object(
                json!({
                    "min_x": number("West edge, metres."),
                    "min_z": number("North edge, metres."),
                    "max_x": number("East edge, metres; more than min_x."),
                    "max_z": number("South edge, metres; more than min_z."),
                    "columns": grid("Samples along X. Default 17."),
                    "rows": grid("Samples along Z. Default 17."),
                }),
                &["min_x", "min_z", "max_x", "max_z"],
            ),
            Effect::ReadOnly,
        ),
        tool(
            "brush_stroke",
            "Brush stroke",
            "Paint one brush stroke on the terrain (one undo step).",
            object(brush, &["mode", "points", "radius"]),
            Effect::Edits,
        ),
        tool(
            "batch",
            "Batch of commands",
            "Apply several terrain, object, water and painting commands as one undo step. If any is refused, none is applied.",
            batch_schema(),
            Effect::Edits,
        ),
        tool(
            "asset_list",
            "List assets",
            "The assets that can be placed: the built-in library, the ones imported with asset_import and those the map's objects use. Sizes are in metres. Also lists library folders that were refused.",
            object(
                json!({"category": {"type": "string",
                    "enum": ["buildings", "vegetation", "street", "vehicles", "nature", "foundations"],
                    "description": "Only this category."}}),
                &[],
            ),
            Effect::ReadOnly,
        ),
        tool(
            "asset_guide",
            "Asset rules",
            "The rules a new asset (model.glb and asset.json) must follow. Read this before making one for asset_import.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "asset_import",
            "Import asset",
            "Check an asset folder (model.glb and asset.json, named like the asset's id) and add it to the assets that can be placed. Every problem found is reported so it can be fixed. An imported asset lasts until this program closes; once placed it is saved inside the project. Objects already placed keep the version they have.",
            object(
                json!({"path": path("The asset folder, inside a read root; relative paths start at the first write root.")}),
                &["path"],
            ),
            Effect::Files,
        ),
        tool(
            "object_place",
            "Place object",
            "Put an asset on the map (one undo step). Returns the object with its id and height.",
            object(
                only(&["asset", "position", "yaw", "adapt_terrain"]),
                &["asset", "position"],
            ),
            Effect::Edits,
        ),
        tool(
            "object_move",
            "Move object",
            "Move an object, optionally turning it to a yaw; the ground it had changed is restored.",
            object(only(&["id", "position", "yaw"]), &["id", "position"]),
            Effect::Edits,
        ),
        tool(
            "object_rotate",
            "Rotate object",
            "Turn an object to a yaw angle (absolute, not added).",
            object(only(&["id", "yaw"]), &["id", "yaw"]),
            Effect::Edits,
        ),
        tool(
            "object_delete",
            "Delete object",
            "Remove an object; the ground it had changed is restored.",
            object(only(&["id"]), &["id"]),
            Effect::Edits,
        ),
        tool(
            "object_list",
            "List objects",
            "The objects on the map with id, asset, position, height y and yaw.",
            object(
                json!({
                    "min_x": number("West edge, metres. Give all four edges or none."),
                    "min_z": number("North edge, metres."),
                    "max_x": number("East edge, metres."),
                    "max_z": number("South edge, metres."),
                }),
                &[],
            ),
            Effect::ReadOnly,
        ),
        tool(
            "river_add",
            "Add river",
            "Carve a river along a line, from the source (first point) to the mouth (last point), as one undo step. The water surface follows the lowest ground met so far, so it never goes uphill; higher ground on the way is cut through (refused if the cut would exceed 30 m). The painted terrain itself is kept: river_delete restores it. Returns the river's id.",
            object(
                pick(nature_properties(), &["points", "width", "depth"]),
                &["points", "width", "depth"],
            ),
            Effect::Edits,
        ),
        tool(
            "river_delete",
            "Delete river",
            "Remove a river; the ground it had carved is restored.",
            object(pick(nature_properties(), &["id"]), &["id"]),
            Effect::Edits,
        ),
        tool(
            "river_list",
            "List rivers",
            "The rivers with id, line, width, depth and the water level at source and mouth.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "lake_add",
            "Add lake",
            "Fill the basin around a point with water up to a level. Refused, with the place of the leak, if the water would reach void (empty map or sea), or if the basin is too large. Shape the basin first with brush_stroke. Returns the lake's id. If later edits open the basin, the lake stays but holds no water (see lake_list).",
            object(
                pick(nature_properties(), &["point", "level"]),
                &["point", "level"],
            ),
            Effect::Edits,
        ),
        tool(
            "lake_delete",
            "Delete lake",
            "Remove a lake.",
            object(pick(nature_properties(), &["id"]), &["id"]),
            Effect::Edits,
        ),
        tool(
            "lake_list",
            "List lakes",
            "The lakes with id, point, level, flooded area and, for a lake that holds no water now, why.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "brush_preset_create",
            "Create brush preset",
            "Save a scatter brush in the project (one undo step): which assets, how dense, how they vary and what they keep away from. It is data only; paint with it using brush_paint. Saving an existing name replaces the preset and leaves what was painted.",
            object(preset_properties(), &["name", "assets", "density"]),
            Effect::Edits,
        ),
        tool(
            "brush_preset_list",
            "List brush presets",
            "The presets saved in the project, the built-in forest presets and how many instances of each are shown on the map.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "brush_preset_delete",
            "Delete brush preset",
            "Delete a saved preset. What was painted with it stays.",
            object(
                json!({"name": {"type": "string", "description": "Preset name."}}),
                &["name"],
            ),
            Effect::Edits,
        ),
        tool(
            "brush_paint",
            "Paint with a preset",
            "Scatter a preset's assets within radius of a line, as one undo step. Deterministic for the same map, stroke and seed. Paint only places on existing ground; the answer counts what was placed and what was left out (off the map, water, too steep, objects, too close), so check it. Painting the same area again keeps the spacing. Assets that shape the ground, such as buildings, become ordinary objects with their foundations.",
            object(
                pick(nature_properties(), &["preset", "points", "radius", "seed"]),
                &["preset", "points", "radius"],
            ),
            Effect::Edits,
        ),
        tool(
            "scatter_erase",
            "Erase painted things",
            "Remove painted vegetation and props, including objects a preset painted, within radius of a line (one undo step). Objects placed with object_place are not touched.",
            object(
                pick(nature_properties(), &["preset", "points", "radius"]),
                &["points", "radius"],
            ),
            Effect::Edits,
        ),
        tool(
            "undo",
            "Undo",
            "Take back the last change. In the open window only your own latest changes can be undone, not the user's.",
            object(json!({}), &[]),
            Effect::Edits,
        ),
        tool(
            "redo",
            "Redo",
            "Bring back the last undone change.",
            object(json!({}), &[]),
            Effect::Edits,
        ),
        tool(
            "camera_view",
            "What the user sees",
            "A picture of the map through the camera of the open AtlasCraft window (without the interface), with the camera position and direction, the view mode (editor, or walking or flying in Player View), the selected brush tool and where the pointer is on the map. Fails when no window is open.",
            object(json!({}), &[]),
            Effect::ReadOnly,
        ),
        tool(
            "render_top",
            "Top-down picture",
            "A PNG of the map from straight above, shaded by height and slope (sand at the shore, then green, brown, grey, white above 150 m; blue is water, dark blue is empty sea). Rivers, lakes, painted instances (dots) and objects are drawn. +X is right, +Z is down; grid lines are labelled with world coordinates. By default it frames everything painted.",
            object(
                json!({
                    "min_x": number("West edge, metres. Give all four edges or none."),
                    "min_z": number("North edge, metres."),
                    "max_x": number("East edge, metres."),
                    "max_z": number("South edge, metres."),
                    "size": pixels("Pixels of the longer side. Default 768.", 1600),
                }),
                &[],
            ),
            Effect::ReadOnly,
        ),
        tool(
            "render_view",
            "Camera picture",
            "A PNG of the map seen by a perspective camera. Without eye and target it looks at the painted area from the south, 35 degrees above. Large maps are drawn with coarser terrain.",
            object(
                json!({
                    "eye": point_3d("Camera position [x, y, z] in metres (y is height). Give eye and target or neither."),
                    "target": point_3d("Point [x, y, z] at the centre of the picture."),
                    "fov_y": {"type": "number", "minimum": 10, "maximum": 120, "description": "Vertical field of view in degrees. Default 50."},
                    "width": pixels("Pixels. Default 960.", 1600),
                    "height": pixels("Pixels. Default 640.", 1200),
                }),
                &[],
            ),
            Effect::ReadOnly,
        ),
    ]
}

/// Reads a command as the engine defines it, which refuses unknown and missing fields.
pub(crate) fn command(value: Value) -> Result<Command, serde_json::Error> {
    serde_json::from_value(value)
}
