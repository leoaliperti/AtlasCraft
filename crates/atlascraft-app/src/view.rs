//! The central 3D view: input, camera and the picture of the map.

use std::time::Instant;

use atlascraft_core::Chunk;
use atlascraft_render::{Camera, Viewport};
use eframe::egui::{self, Key, PointerButton, Pos2, Rect, Sense, Ui};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use glam::{Vec2, Vec3};

use crate::i18n::Translator;

/// Radians of orbit per point of pointer movement.
const ORBIT_SPEED: f32 = 0.006;
/// Zoom strength per point of wheel movement.
const ZOOM_SPEED: f32 = 0.002;
const PICK_DISTANCE: f32 = 4000.0;

pub struct MapView {
    render_state: RenderState,
    chunk: Chunk,
    viewport: Viewport,
    camera: Camera,
    drawn: Option<Camera>,
    texture: Option<egui::TextureId>,
    /// The point the current orbit drag turns around.
    pivot: Option<Vec3>,
    hover: Option<Vec3>,
    draw_ms: f64,
}

impl MapView {
    pub fn new(render_state: RenderState) -> Self {
        let chunk = Chunk::hills(1.0, 7);
        let viewport = Viewport::new(&render_state.device, &chunk);
        let center = chunk.size() * 0.5;
        let camera = Camera::looking_at(Vec3::new(center, 0.0, center), 0.6, -0.65, 175.0);
        Self {
            render_state,
            chunk,
            viewport,
            camera,
            drawn: None,
            texture: None,
            pivot: None,
            hover: None,
            draw_ms: 0.0,
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        self.pan(ui);

        let (press, delta, shift) = ui.input(|i| {
            (
                i.pointer.press_origin(),
                i.pointer.delta(),
                i.modifiers.shift,
            )
        });
        let orbiting = response.drag_started_by(PointerButton::Middle)
            || (shift && response.drag_started_by(PointerButton::Primary));
        if orbiting {
            self.pivot = press.and_then(|at| self.pick(rect, at));
        }
        if response.drag_stopped() {
            self.pivot = None;
        }
        if let Some(pivot) = self.pivot
            && response.dragged()
        {
            self.camera
                .orbit(pivot, -delta.x * ORBIT_SPEED, -delta.y * ORBIT_SPEED);
        }

        self.hover = response.hover_pos().and_then(|at| self.pick(rect, at));
        let wheel = ui.input(|i| i.smooth_scroll_delta().y);
        if let Some(point) = self.hover
            && wheel != 0.0
        {
            self.camera.zoom(point, (-wheel * ZOOM_SPEED).exp());
        }

        self.draw(ui, rect);
    }

    /// WASD moves over the ground while no text field has the keyboard.
    fn pan(&mut self, ui: &Ui) {
        if ui.ctx().text_edit_focused() {
            return;
        }
        let (direction, seconds) = ui.input(|i| {
            if i.modifiers.command {
                return (Vec2::ZERO, 0.0);
            }
            let axis = |positive, negative| {
                f32::from(u8::from(i.key_down(positive)))
                    - f32::from(u8::from(i.key_down(negative)))
            };
            // A long idle gap must not turn into one long jump.
            (
                Vec2::new(axis(Key::D, Key::A), axis(Key::W, Key::S)),
                i.stable_dt.min(0.05),
            )
        });
        if direction != Vec2::ZERO {
            // Metres per second grow with the height, so panning feels the same at any zoom.
            let speed = self.camera.eye.y.abs().max(20.0) * 0.6;
            self.camera.pan(direction.normalize() * speed * seconds);
            ui.ctx().request_repaint();
        }
    }

    /// The terrain or ground point under the screen position `at`.
    fn pick(&self, rect: Rect, at: Pos2) -> Option<Vec3> {
        let ndc = Vec2::new(
            (at.x - rect.center().x) / rect.width(),
            (rect.center().y - at.y) / rect.height(),
        ) * 2.0;
        let direction = self.camera.ray(ndc, rect.width() / rect.height());
        let eye = self.camera.eye;
        self.chunk
            .raycast(eye, direction, PICK_DISTANCE)
            .or_else(|| {
                let distance = -eye.y / direction.y;
                (distance > 0.0 && distance < PICK_DISTANCE).then(|| eye + direction * distance)
            })
    }

    /// Redraws the picture only when the camera or the size changed, then shows it.
    fn draw(&mut self, ui: &Ui, rect: Rect) {
        let RenderState {
            device,
            queue,
            renderer,
            ..
        } = &self.render_state;
        let pixels = rect.size() * ui.ctx().pixels_per_point();
        let size = [pixels.x.round() as u32, pixels.y.round() as u32];
        if let Some(view) = self.viewport.resize(device, size) {
            let mut renderer = renderer.write();
            match self.texture {
                Some(id) => renderer.update_egui_texture_from_wgpu_texture(
                    device,
                    view,
                    wgpu::FilterMode::Linear,
                    id,
                ),
                None => {
                    self.texture = Some(renderer.register_native_texture(
                        device,
                        view,
                        wgpu::FilterMode::Linear,
                    ))
                }
            }
            self.drawn = None;
        }
        if self.drawn != Some(self.camera) {
            let start = Instant::now();
            self.viewport.render(device, queue, &self.camera);
            self.draw_ms = start.elapsed().as_secs_f64() * 1000.0;
            self.drawn = Some(self.camera);
        }
        if let Some(id) = self.texture {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().image(id, rect, uv, egui::Color32::WHITE);
        }
    }

    /// The readouts of the status bar.
    pub fn status(&self, translator: &Translator) -> Vec<String> {
        let format = translator.catalogs().format();
        let metres = |value: f32| format!("{} m", format.number(f64::from(value), 1));
        let coordinates = self.hover.map_or_else(
            || "—".to_owned(),
            |p| format!("X {}  Z {}", metres(p.x), metres(p.z)),
        );
        let height = self.hover.map_or_else(|| "—".to_owned(), |p| metres(p.y));
        let memory = resident_megabytes().map_or_else(
            || "—".to_owned(),
            |mb| format!("{} MB", format.number(mb, 0)),
        );
        vec![
            coordinates,
            format!("{}: {height}", translator.t("Height")),
            format!(
                "{}: {} ms",
                translator.t("Viewport CPU time"),
                format.number(self.draw_ms, 2)
            ),
            format!("{}: {memory}", translator.t("Memory")),
            self.render_state.adapter.get_info().name,
            format!(
                "{}: {}",
                translator.t("Agent"),
                translator.t("not connected")
            ),
        ]
    }
}

/// Resident memory of this process; only read on Linux for now.
fn resident_megabytes() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kilobytes: f64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes / 1024.0)
}
