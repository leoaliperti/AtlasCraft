//! Measures how long the viewport takes to draw one frame, waiting for the GPU each time.
//! The adapter follows `WGPU_POWER_PREF` (`low` for an integrated GPU) and `WGPU_BACKEND`.
//!
//! `cargo run --release -p atlascraft-render --example frame_time -- 1920 1080`
//!
//! A third argument plants a forest of at least that many instances on 1 km² of hills.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use atlascraft_core::{Command, Document, Library, demo};
use atlascraft_render::{Camera, Viewport};
use glam::Vec3;

const FRAMES: usize = 300;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).map(|a| a.parse::<u32>());
    let width = args.next().transpose()?.unwrap_or(1920);
    let height = args.next().transpose()?.unwrap_or(1080);

    let trees = args.next().transpose()?.unwrap_or(0) as usize;

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference:
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance),
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;

    let mut viewport = Viewport::new(&device);
    let side = if trees > 0 { 1024 } else { 128 };
    let mut map = demo::document(side, 7);
    plant(&mut map, side, trees)?;
    viewport.load(&device, map.terrain(), map.surfaces());
    let squares: BTreeSet<_> = map.instance_squares().collect();
    let mut shown = BTreeMap::<_, Vec<_>>::new();
    for (square, instance) in map.instances_in(&squares) {
        shown.entry(square).or_default().push(instance);
    }
    for (&square, instances) in &shown {
        viewport.set_scatter(&device, square, instances);
    }
    println!(
        "{} instances shown",
        shown.values().map(Vec::len).sum::<usize>()
    );
    viewport.resize(&device, [width, height]);
    let target = Vec3::new(side as f32 / 2.0, 0.0, side as f32 / 2.0);
    println!(
        "adapter: {} ({:?}, {:?})",
        info.name, info.device_type, info.backend
    );
    for distance in [60.0, 170.0, 900.0] {
        let mut times = Vec::with_capacity(FRAMES);
        for i in 0..FRAMES {
            let camera = Camera::looking_at(target, i as f32 * 0.02, -0.6, distance);
            let start = Instant::now();
            viewport.render(&device, &queue, &camera, None);
            device.poll(wgpu::PollType::wait_indefinitely())?;
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let at = |fraction: f64| {
            times
                .get(((FRAMES - 1) as f64 * fraction) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        println!(
            "{width}x{height} from {distance} m, {FRAMES} frames: median {:.2} ms, 95th percentile {:.2} ms",
            at(0.5),
            at(0.95)
        );
    }
    Ok(())
}

/// Paints mixed forest in rows over the map until there are `wanted` instances.
fn plant(
    map: &mut Document,
    side: i32,
    wanted: usize,
) -> Result<(), atlascraft_core::CommandError> {
    map.set_library(Arc::new(Library::builtin(None)));
    let mut z = 32.0;
    while map.instance_count() < wanted && z < f64::from(side) {
        map.execute(&Command::BrushPaint {
            preset: "forest_mixed".to_owned(),
            points: vec![[0.0, z], [f64::from(side), z]],
            radius: 32.0,
            seed: 1,
        })?;
        z += 64.0;
    }
    Ok(())
}
