# AtlasCraft

A lightweight desktop editor for 3D game maps, where a person and an AI agent build the same map together. Written in Rust (egui + wgpu), for Linux, macOS and Windows.

**Status:** early development. The design plan is in [docs/PIANO.md](docs/PIANO.md) (Italian).

## Build

Requires Rust 1.95 or newer.

```sh
cargo run --release -p atlascraft-app
```

On Linux the app loads the xkbcommon, Wayland or X11, and Vulkan or OpenGL libraries at run time.

`--lang en|it` picks the interface language and `--screenshot <file.png>` saves a picture of the window and exits.

## License

[Apache-2.0](LICENSE).
