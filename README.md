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

Player View puts you on the map, 1.8 m tall. Enter and leave it with Tab or the eye button above the tools; the map cannot be edited while inside.

| Action in Player View | Input |
|---|---|
| Look around | mouse (Esc releases it, a click takes it back) |
| Move, run | `WASD`, Shift |
| Jump | Space |
| Switch between walking and flying | Space twice |
| Climb, descend while flying | Space, Ctrl |

Unsaved work is copied to a recovery folder every 30 seconds and offered again after a crash. On Linux the file dialogs need a desktop portal or `zenity`.

`--demo` starts with generated hills. `--lang en|it` picks the interface language and `--screenshot <file.png>` saves a picture of the window and exits.

## AI agents

`atlascraft-cli mcp` serves the map tools to an agent over MCP. Point your MCP client at it with the folders it may use:

```sh
atlascraft-cli mcp --automation-read-root <folder> --automation-write-root <folder>
```

To let the agent work on the map you have open, turn on **Allow agents** in the window (off by default, remembered). Changes then appear at once; each batch is one undo step, and a bar offers **Keep** or **Revert**. A change of your own keeps what the agent did before it. The agent can only undo its own changes and cannot discard your unsaved work. The app listens on the local machine only, with a new token each time, in a file only you can read.

Without an open window that allows agents, or with `--headless`, the agent works on a map of its own.

## License

[Apache-2.0](LICENSE).
