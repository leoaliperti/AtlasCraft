# AtlasCraft

A lightweight desktop editor for 3D game maps, where a person and an AI agent build the same map together. Written in Rust (egui + wgpu), for Linux, macOS and Windows.

**Status:** early development. The design plan is in [docs/PIANO.md](docs/PIANO.md) (Italian).

## Build

Requires Rust 1.95 or newer.

```sh
cargo run --release -p atlascraft-app
```

On Linux you also need the development packages for xkbcommon, Wayland, X11 and GTK 3.

## License

[Apache-2.0](LICENSE).
