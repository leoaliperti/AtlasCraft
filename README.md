# AtlasCraft

A lightweight desktop editor for 3D game maps, where a person and an AI agent build the same map together. Written in Rust (egui + wgpu), for Linux, macOS and Windows.

**Status:** early development. The design plan is in [docs/PIANO.md](docs/PIANO.md) (Italian).

## Build

Requires Rust 1.95 or newer.

```sh
cargo run --release -p atlascraft-app
```

On Linux the app loads the xkbcommon, Wayland or X11, and Vulkan or OpenGL libraries at run time.

The app starts with an empty map: draw with the left button and it becomes an island in the sea.

| Action | Input |
|---|---|
| Raise, lower, smooth, flatten, eraser | `1` to `5` |
| Brush smaller, larger | `[`, `]` |
| Move, zoom, orbit | `WASD`, wheel, middle drag or Shift + drag |
| Undo, redo | Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y |
| New, open, save, save as | Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+Shift+S |

Player View puts you on the map, 1.8 m tall, where objects are solid. Enter and leave it with Tab or the eye button above the tools; the map cannot be edited while inside.

| Action in Player View | Input |
|---|---|
| Look around | mouse (Esc releases it, a click takes it back) |
| Move, run | `WASD`, Shift |
| Jump | Space |
| Switch between walking and flying | Space twice |
| Climb, descend while flying | Space, Ctrl |

The **Assets** tab lists the library with a search field. Drag an asset onto the map to place it; with **Adapt terrain** on, the ground shows how it will change while you drag. The select tool picks and moves placed objects.

| Action on objects | Input |
|---|---|
| Select tool | `V` |
| Turn by 90 degrees | `R` |
| Turn freely | Shift+R, then the wheel (click or Shift+R confirms) |
| Cancel a drag or a turn, deselect | Esc |
| Delete | Del |
| Reshape a road or path (Road, Path or Select tool) | Click it, then drag its points or its line; click the selected line to add a point |
| Sharp corner or smooth curve at the selected road point | `C` |
| Start a new road on an existing one | Ctrl+click |

Unsaved work is copied to a recovery folder every 30 seconds and offered again after a crash. On Linux the file dialogs need a desktop portal or `zenity`.

`--demo` starts with generated hills. `--lang en|it` picks the interface language and `--screenshot <file.png>` saves a picture of the window and exits.

## AI agents

`atlascraft-cli mcp` serves the map tools to an agent over MCP. Point your MCP client at it with the folders it may use:

```sh
atlascraft-cli mcp --automation-read-root <folder> --automation-write-root <folder>
```

To let the agent work on the map you have open, turn on **Allow agents** in the window (off by default, remembered). Changes then appear at once; each batch is one undo step, and a bar offers **Keep** or **Revert**. A change of your own keeps what the agent did before it. The agent can only undo its own changes and cannot discard your unsaved work. The app listens on the local machine only, with a new token each time, in a file only you can read.

Without an open window that allows agents, or with `--headless`, the agent works on a map of its own.

### Objects

Agents place houses, trees, cars and other assets with `asset_list` and `object_place`, `object_move`, `object_rotate`, `object_delete` and `object_list`, alone or inside `batch`. Changes an object makes to the ground are undone when it is moved or deleted. New assets follow [docs/asset-format.md](docs/asset-format.md) (`asset_guide`) and are added with `asset_import`; a project embeds the assets it uses. The built-in library is `assets/library`, found beside the program or above it; `--library <dir>` or `ATLASCRAFT_LIBRARY` override it.
### Water, forests and programmable brushes

`river_add` carves a river along a line, with water that never runs uphill, and `lake_add` fills a closed basin; both are rules over the painted ground, so deleting them restores it. `brush_paint` scatters assets along a stroke with a preset: the built-in forests or one saved with `brush_preset_create`. `scatter_erase` removes what was painted. The desktop viewport does not draw water or painted instances yet; `render_top`, `render_view` and the exports do.

### Roads

`road_draw` adds roads and footpaths to one network, with junctions where they meet. `road_edit` changes nodes and segments, `roundabout` turns a junction into a roundabout, `road_settings` sets the slope limit, sidewalk width and driving side, and `road_list` reports the network and what could not be done as asked. The ground is cut and filled around roads without changing what was painted, water is crossed on bridges, and Player View walks over them. The desktop window shows roads and bridges but has no road tool yet.

## Export

```sh
atlascraft-cli export unity|unreal|glb --project <map.atlas> --output <folder>
```

Agents use the `map_export` tool, which writes only inside the write roots. `unity` writes RAW16 terrain tiles, splatmaps, models and a C# editor importer (it needs the glTFast package); `unreal` writes a Landscape heightmap, weightmaps, models and a Python editor script (the Landscape itself is created by hand); `glb` writes the whole map as one file. Each engine export has a `README.txt` with the steps. The importers have not yet been run in either engine.

## License

[Apache-2.0](LICENSE).
