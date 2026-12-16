//! Measures how long the viewport takes to draw one frame, waiting for the GPU each time.
//! The adapter follows `WGPU_POWER_PREF` (`low` for an integrated GPU) and `WGPU_BACKEND`.
//!
//! `cargo run --release -p atlascraft-render --example frame_time -- 1920 1080`

use std::time::Instant;

use atlascraft_core::demo;
use atlascraft_render::{Camera, Viewport};
use glam::Vec3;

const FRAMES: usize = 300;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).map(|a| a.parse::<u32>());
    let width = args.next().transpose()?.unwrap_or(1920);
    let height = args.next().transpose()?.unwrap_or(1080);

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
    viewport.load(&device, &demo::hills(128, 7));
    viewport.resize(&device, [width, height]);
    let target = Vec3::new(64.0, 0.0, 64.0);
    let mut times = Vec::with_capacity(FRAMES);
    for i in 0..FRAMES {
        let camera = Camera::looking_at(target, i as f32 * 0.02, -0.6, 170.0);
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
        "adapter: {} ({:?}, {:?})",
        info.name, info.device_type, info.backend
    );
    println!(
        "{width}x{height}, {FRAMES} frames: median {:.2} ms, 95th percentile {:.2} ms",
        at(0.5),
        at(0.95)
    );
    Ok(())
}
