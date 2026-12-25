# Phase 0: workspace, application shell and viewport spike

Status of the parts of phase 0 covered here: workspace, craft-libs integration, window with English
and Italian, and the wgpu viewport. The other phase 0 experiments of the plan (the three agent CLIs
and the Unity import) are **not done**. The Unreal import was tried later: see the README.

## What exists

| Crate | Content |
|---|---|
| `atlascraft-core` | 128 x 128 cell heightfield chunk, procedural hills, ray picking |
| `atlascraft-render` | orbit camera, offscreen viewport (terrain, ground grid, 4x MSAA, reversed depth) |
| `atlascraft-app` | craft-ui shell, translations, viewport input, screenshot mode |

This table and the measurements below describe the application before terrain editing (phase 1)
was added; chat, assets and the water, forest and road tools are still shown disabled.

## Craft libraries

- craft-libs is pinned by revision. The egui, winit and skrifa forks must be repeated in the
  workspace `[patch.crates-io]`.
- The full craft-ui shell (`AppShell`) and runtime work. The app has its own eframe `App` calling
  the documented `embed` hooks, because `app::run` does not give the app the wgpu render state.
- `craft-i18n` works for the app's own strings: the Italian catalog is embedded with
  `include_str!`, without the external craft-i18n data repository. A test checks that the interface
  strings have an Italian row. Words drawn by the libraries themselves stay in English.
- Numbers follow the system's regional format, not the interface language.

## Measurements

Measured on Linux (Wayland), with an Intel UHD Graphics 750 and a discrete NVIDIA GPU.

Time to draw one viewport frame (one chunk, 32 768 triangles, grid, 4x MSAA), offscreen, waiting
for the GPU, median of 300 frames (95th percentile in brackets), release build:

| Size | UHD 750 | RTX 3090 |
|---|---|---|
| 1280 x 720 | 1.18 ms (1.41) | 0.09 ms (0.12) |
| 1920 x 1080 | 2.12 ms (2.44) | 0.11 ms (0.15) |
| 3840 x 2160 | 7.61 ms (8.74) | 0.25 ms (0.31) |

Reproduce with
`WGPU_POWER_PREF=low cargo run --release -p atlascraft-render --example frame_time -- 1920 1080`.

These numbers exclude the interface and presentation, and say nothing yet about the plan's target of
60 FPS on 1 km² with 20 000 instances.

- Idle: no CPU time used over 5 s (debug build under Xvfb). The viewport is redrawn only when the
  camera or its size changes.
- Resident memory shown by the app: about 240 to 330 MB.
- Release binary (thin LTO, stripped): 30 MB. About 320 crates in the Linux build.
- Release build from scratch: about 5.5 minutes. `target/` grows to several GB (debug: 8 GB).
- Start-up time: not measured.

## Problems

- **The window cannot open on the integrated GPU on this machine.** With `WGPU_POWER_PREF=low`,
  Wayland rejects the Intel buffers ("failed to import supplied dmabufs") and wgpu then panics in
  `Surface::configure`; under XWayland and with `WGPU_BACKEND=gl` start-up fails with an error.
  This is probably because the desktop is composited on the discrete GPU. The integrated GPU was
  therefore measured offscreen only. It should be measured in the window on a machine whose display
  is on the integrated GPU.
- Under Xvfb, Mesa prints DRI3 warnings; the screenshot still works.
- Dependency licences are all on the Craft allowlist (`craft-contrib/standards/licences.md`).
- CI is written but has not run; the macOS and Windows builds are unverified.
- Memory use is read only on Linux; elsewhere the status bar shows a dash.
- The disabled chat field does not stretch to the panel width.
