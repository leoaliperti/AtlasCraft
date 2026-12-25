# AtlasCraft

A desktop editor for 3D game maps, where a person and an AI agent can work on the same map. You shape the ground with brushes, add water, forests, roads and objects, walk around in first person, and export the result for a game engine. Written in Rust (egui and wgpu).

## Status

Early development (version 0.1.0). The design plan is in [docs/PIANO.md](docs/PIANO.md) (in Italian); it describes more than what exists today.

What has not been verified:

- **Unity export.** The importer script has never been run inside Unity.
- **Unreal export.** The importer script has been run only in Unreal Engine 5.9 on Linux, on a map with roads, buildings and a forest. Rivers, lakes, bridges and tilted objects have not been tried there.
- **Chat tab.** The three adapters are tested only against fake CLIs (shell scripts), not against the real Claude Code, Codex or opencode in the test suite.
- **macOS and Windows.** CI compiles the workspace there but runs no tests, and the app has not been tried on either system. Tests run on Linux only.

The application and command line are built from source; this repository has no installers or packaged releases.

## What works

- Terrain brushes: raise, lower, smooth, flatten and eraser.
- Rivers, lakes, forests and programmable scatter brushes.
- Roads and footpaths with junctions, bridges and roundabouts; the lines can be edited afterwards.
- A library of low-poly assets (buildings, vegetation, street furniture, vehicles, rocks, foundations), with import of your own. The format is described in [docs/asset-format.md](docs/asset-format.md).
- Painted surfaces (asphalt, broken asphalt, grass, gravel, mud, slippery) on the ground and on roads, for the look and the grip of a game.
- A start point, the bounds of the playable area and zones with a name.
- Player View: walk or fly on the map.
- Undo and redo, `.atlas` project files, and recovery of unsaved work.
- Export to Unity, Unreal Engine and glTF, with the **Export map** button, from the command line or by an agent. The button asks for a format and an empty destination folder.
- Agent access over MCP, and a Chat tab inside the window.
- Interface in English and Italian.

## Build and run

You need:

- Rust 1.95 or newer (edition 2024), for example from [rustup](https://rustup.rs).
- A network connection for the first build: several dependencies are fetched from Git repositories.

Build the whole workspace, so that the command-line tool ends up next to the app (the Chat tab needs it):

```sh
cargo build --release
./target/release/atlascraft-app
```

On Windows the programs are `target\release\atlascraft-app.exe` and `target\release\atlascraft-cli.exe`.

On Linux, the app loads the xkbcommon, Wayland or X11, and Vulkan or OpenGL libraries at run time. File dialogs need a desktop portal (`xdg-desktop-portal` with a backend) or `zenity`.

The built-in assets are the folder `assets/library`, searched for beside the program and in the folders above it. If you move the programs elsewhere, take the folder along or point the `ATLASCRAFT_LIBRARY` environment variable at it.

Options of the app:

| Option | Effect |
|---|---|
| `<map.atlas>` | Open this project |
| `--tool <name>` | Start with this tool in hand, such as `road`, `surface` or `start-point` |
| `--demo` | Start with generated hills instead of an empty map |
| `--lang en` or `--lang it` | Interface language (default: the system's) |
| `--screenshot <file.png>` | Save a picture of the window and exit |

For development: `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. Rules for contributors and agents are in [AGENTS.md](AGENTS.md).

## Controls

The map starts empty, which is all sea. Draw with the left button to raise an island.

In the tables, Ctrl means Cmd on macOS, except for flying down in Player View.

### Camera and files

| Action | Input |
|---|---|
| Move over the map | `W` `A` `S` `D` |
| Zoom | Mouse wheel |
| Orbit | Middle drag, or Shift + left drag |
| Undo | Ctrl+Z |
| Redo | Ctrl+Shift+Z or Ctrl+Y |
| New, open, save, save as | Ctrl+N, Ctrl+O, Ctrl+S, Ctrl+Shift+S |

### Tools

| Tool | Key |
|---|---|
| Select | `V` |
| Raise, lower, smooth, flatten | `1`, `2`, `3`, `4` |
| Eraser | `5` |
| River, lake, forest | `6`, `7`, `8` |
| Road, path | `9`, `0` |
| Programmable brush | `B` |
| Surface | `T` |
| Start point | `P` |
| Map bounds | `L` |
| Zone | `Z` |

`[` and `]`, or `,` and `.`, make the tool in hand smaller or larger: brush size, river width, lake water level, lanes of a road, width of a path, or radius of a forest, surface or brush stroke.

### Drawing water, roads and vegetation

| Action | Input |
|---|---|
| Draw a river, road or path | Click points, or drag a line (rivers go from source to mouth) |
| Finish the line | Enter, double-click or right-click |
| Take back the last point | Backspace |
| Cancel | Esc |
| Fill a lake | Click inside a closed basin |
| Paint a forest or brush | Drag, release to confirm |

### Surfaces and places

A surface changes no height: it says what the ground or a road is covered with, one square metre at a time. **None (erase)** takes the paint off.

| Action | Input |
|---|---|
| Paint a surface | Drag, release to confirm |
| Set the start | Click, or drag from it towards where it faces |
| Outline the bounds or a zone | Drag around the area, or click its corners and press Enter |
| Rename, reshape or delete a zone | Choose it in the options bar, then type its name, draw it again or press **Delete zone** |

### Editing roads

| Action | Input |
|---|---|
| Reshape (Road, Path or Select tool) | Click a road, then drag its points or its line |
| Add a point | Click the selected line |
| Delete the selected point or stretch | Delete |
| Sharp corner or smooth curve at the selected point | `C` |
| Start a new road on an existing one | Ctrl+click |
| Switch the Road tool to roundabouts and back | `O` |
| Size a new roundabout | Mouse wheel over the junction, or `[` `]` / `,` `.` |
| Place a roundabout, or select one | Click the junction |
| Remove the selected roundabout | Delete |

### Objects

Drag an asset from the **Assets** tab onto the map. With **Adapt terrain** on, the ground under it is levelled or cut, and restored if the object is moved or deleted. With the Select tool, click an object to pick it and drag to move it.

| Action | Input |
|---|---|
| Turn by 90 degrees | `R` |
| Turn freely | Shift+R, then the wheel; click or Shift+R confirms |
| Cancel a drag or a turn, deselect | Esc |
| Delete | Delete |

**Import asset** in the Assets tab adds an asset folder (`model.glb` and `asset.json`). An imported asset is available until the program closes; once placed, it is stored inside the project.

### Player View

Press Tab, or the eye button above the tools, to stand on the map. Objects are solid and the map cannot be edited from inside. Tab leaves.

| Action | Input |
|---|---|
| Look around | Mouse (Esc releases it, a click takes it back) |
| Move | `W` `A` `S` `D` |
| Run | Shift |
| Jump | Space |
| Switch between walking and flying | Space twice |
| Climb and descend while flying | Space, Ctrl |

Unsaved work is copied to a recovery folder every 30 seconds and offered again after a crash.

## Working with an agent

### Chat tab

The Chat tab drives an agent CLI that you have installed and signed in to yourself: **Claude Code**, **Codex** or **opencode**. AtlasCraft does not ask for, read or store your credentials. Use of the model is subject to that provider's account and terms.

1. Install one of the CLIs so that `claude`, `codex` or `opencode` can be found on `PATH`.
2. Choose it as **Provider**. If it is not signed in, **Connect** opens its sign-in in a terminal. This works with common Linux terminal programs; on macOS and Windows, run the command shown in the panel yourself.
3. Press **Allow agents** and write your message. The CLI's permission requests appear in the chat for you to allow or deny, and **Stop** interrupts the answer.

The agent reaches the map through `atlascraft-cli mcp`, which has to be next to the app or on `PATH`. Files it reads or writes through the map tools are limited to the chat's own folder inside the application data directory. Turning agents off ends the chat session.

### Your own MCP client

`atlascraft-cli mcp` serves the map tools over MCP on standard input and output. Configure your client to start it with the folders it may use (both kinds are required):

```sh
atlascraft-cli mcp --automation-read-root <folder> --automation-write-root <folder>
```

Agents can create, open and save maps, paint terrain and surfaces, place and import assets, build water, vegetation and roads, mark the start, the bounds and zones, export, and look at the result (`render_top`, `render_view`, and `camera_view` for what you see in the window).

To let the agent work on the map you have open, turn on **Allow agents** in the window. It is off by default and remembered. Changes appear at once, each batch is one undo step, and a bar offers **Accept** or **Undo agent changes** for everything agents changed since you last accepted, with an orange outline around that area. If you edit after the agent, undoing its changes waits until you have undone your own later edits. The agent can undo only its own latest changes and cannot discard your unsaved work. The app listens on the local machine only, with a new token each time, kept in a file only you can read.

Without a window that allows agents, or with `--headless`, the agent works on a map of its own.

## Command line

`atlascraft-cli run` applies a JSON script of editing commands to a project without opening a window. `--assets <folder>` adds a folder of your own assets to the library, so that a whole map can be rebuilt from files. See `atlascraft-cli run --help`.

## Export

```sh
atlascraft-cli export unity --project <map.atlas> --output <folder>
atlascraft-cli export unreal --project <map.atlas> --output <folder>
atlascraft-cli export glb --project <map.atlas> --output <folder>
```

A folder that is not empty is refused unless you pass `--overwrite`. Agents use the `map_export` tool, which writes only inside the write roots.

| Target | Output |
|---|---|
| `unity` | RAW16 terrain tiles, splatmaps, GLB models and a C# editor importer. Needs the glTFast package. `--tile-size` sets the largest tile. |
| `unreal` | Landscape heightmap, weightmaps, GLB models and a Python editor script. The script makes the Landscape, places everything and sets collisions; on engine versions without `LandscapeEditorSubsystem` you create the Landscape by hand. |
| `glb` | The whole map as one `map.glb`. |

The Unity and Unreal manifests also carry what a game needs to know and cannot read from a mesh, in the units and axes of the engine: the centre line and width of every road, the grid of painted surfaces, the start, the bounds and the zones. Painted stretches of road have a material of their own, such as `surface-mud`. The Unreal script places a Player Start and invisible walls along the bounds.

The Unity and Unreal exports include a `README.txt` with the import steps. The Unity importer has not been run in its engine yet, so expect to have to fix things.

## License

[Apache-2.0](LICENSE).
