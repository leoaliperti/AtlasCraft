//! The central 3D view: input, camera, painting and the picture of the map.

use std::time::Instant;

use atlascraft_core::{CommandError, Shape, Terrain};
use atlascraft_render::{BrushOutline, Camera, Viewport};
use eframe::egui::{self, Key, PointerButton, Pos2, Rect, Sense, Ui};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use glam::{Vec2, Vec3};

use crate::brush::Brush;
use crate::i18n::Translator;
use crate::player_view::Visit;
use crate::session::Session;

/// Radians of orbit per point of pointer movement.
const ORBIT_SPEED: f32 = 0.006;
/// Zoom strength per point of wheel movement.
const ZOOM_SPEED: f32 = 0.002;
const PICK_DISTANCE: f32 = 4000.0;
const START_DISTANCE: f32 = 175.0;

/// What the user sees, for an agent.
pub struct Seen {
    pub eye: [f64; 3],
    /// The point in the middle of the picture.
    pub target: [f64; 3],
    pub direction: [f32; 3],
    /// Vertical field of view in degrees.
    pub fov_y: f64,
    pub pixels: [u32; 2],
    /// `"editor"`, or the way of moving in Player View.
    pub mode: &'static str,
    /// The point of the map under the pointer.
    pub pointer: Option<[f32; 3]>,
}

/// What the picture on screen was drawn from.
type Drawn = (Camera, Option<BrushOutline>);

pub struct MapView {
    render_state: RenderState,
    viewport: Viewport,
    camera: Camera,
    drawn: Option<Drawn>,
    texture: Option<egui::TextureId>,
    /// The point the current orbit drag turns around.
    pivot: Option<Vec3>,
    /// The map as it was when the brush went down. The pointer is placed on it, so that terrain
    /// rising under a still pointer does not drag the stroke towards the camera.
    held: Option<Terrain>,
    hover: Option<Vec3>,
    /// Surface height under the pointer.
    height: Option<f32>,
    draw_ms: f64,
    /// Size of the picture on screen.
    pixels: [u32; 2],
    /// Set while in Player View.
    visit: Option<Visit>,
}

impl MapView {
    pub fn new(render_state: RenderState) -> Self {
        let viewport = Viewport::new(&render_state.device);
        Self {
            render_state,
            viewport,
            camera: start_camera(None),
            drawn: None,
            texture: None,
            pivot: None,
            held: None,
            hover: None,
            height: None,
            draw_ms: 0.0,
            pixels: [1, 1],
            visit: None,
        }
    }

    /// Whether the view is in Player View, where the map cannot be edited.
    pub fn is_inside(&self) -> bool {
        self.visit.is_some()
    }

    /// Whether Player View holds the cursor.
    pub fn holds_cursor(&self) -> bool {
        self.visit.as_ref().is_some_and(Visit::is_captured)
    }

    /// Gives the cursor back without leaving Player View.
    pub fn release_cursor(&mut self, context: &egui::Context) {
        if let Some(visit) = &mut self.visit {
            visit.capture(context, false);
        }
    }

    /// Enters Player View where the middle of the picture looks, or leaves it.
    pub fn toggle_player_view(&mut self, context: &egui::Context, session: &mut Session) {
        if self.leave(context) {
            return;
        }
        session.end_stroke();
        self.held = None;
        self.pivot = None;
        self.hover = None;
        let (eye, forward) = (self.camera.eye, self.camera.forward());
        let at = session
            .terrain()
            .pick(eye, forward, PICK_DISTANCE)
            .unwrap_or(eye);
        let mut visit = Visit::new(session.terrain(), self.camera, at);
        visit.capture(context, true);
        self.visit = Some(visit);
        context.memory_mut(|m| {
            if let Some(focused) = m.focused() {
                m.surrender_focus(focused);
            }
        });
        context.request_repaint();
    }

    /// Goes back to the editor camera. Returns false if the view was not in Player View.
    fn leave(&mut self, context: &egui::Context) -> bool {
        let Some(mut visit) = self.visit.take() else {
            return false;
        };
        visit.capture(context, false);
        self.camera = visit.editor_camera;
        context.request_repaint();
        true
    }

    /// Shows the view. While `blocked`, the map does not react to input.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        session: &mut Session,
        brush: Brush,
        blocked: bool,
    ) -> Result<(), CommandError> {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return Ok(());
        }
        self.upload(ui.ctx(), session);
        if self.visit.is_some() {
            self.show_visit(ui, rect, &response, session, blocked);
            return Ok(());
        }

        let pointer = if blocked {
            None
        } else {
            self.pan(ui);
            self.navigate(ui, rect, &response);
            response.hover_pos()
        };
        let painted = self.paint(ui, rect, &response, session, brush, blocked);
        self.upload(ui.ctx(), session);

        self.hover = pointer.and_then(|at| self.pick(rect, at, session.terrain()));
        let wheel = ui.input(|i| i.smooth_scroll_delta().y);
        if let Some(point) = self.hover
            && wheel != 0.0
        {
            self.camera.zoom(point, (-wheel * ZOOM_SPEED).exp());
        }
        let height = self
            .hover
            .and_then(|p| session.terrain().height_at(p.x, p.z));
        if height != self.height {
            // The status bar was laid out before the view.
            ui.ctx().request_repaint();
        }
        self.height = height;

        // The outline follows the brush, which during a stroke is placed on the held map.
        let center = match &self.held {
            Some(held) => pointer.and_then(|at| self.pick(rect, at, held)),
            None => self.hover,
        };
        let outline = center
            .filter(|_| self.pivot.is_none())
            .map(|p| BrushOutline {
                center: [p.x, p.z],
                radius: brush.radius() as f32,
                hardness: (brush.hardness / 100.0) as f32,
                square: brush.shape == Shape::Square,
            });
        self.draw(ui, rect, outline);
        painted
    }

    /// One frame of Player View, which repaints continuously.
    fn show_visit(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        response: &egui::Response,
        session: &Session,
        blocked: bool,
    ) {
        let Some(visit) = &mut self.visit else {
            return;
        };
        if response.clicked() && !blocked {
            visit.capture(ui.ctx(), true);
        }
        visit.advance(ui.ctx(), session.terrain(), blocked);
        self.camera = visit.camera();
        self.draw(ui, rect, None);
        ui.ctx().request_repaint();
    }

    /// Brings the meshes up to date with the map.
    fn upload(&mut self, context: &egui::Context, session: &mut Session) {
        let stale = session.take_stale();
        if stale.everything {
            // Another map: the character has nowhere to be.
            self.leave(context);
        }
        let device = &self.render_state.device;
        if stale.everything {
            self.viewport.load(device, session.terrain());
            self.camera = start_camera(self.viewport.bounds());
            self.held = None;
        } else if !stale.chunks.is_empty() {
            self.viewport
                .update(device, session.terrain(), &stale.chunks);
            // Only an agent changes the map during Player View.
            if let Some(visit) = &mut self.visit {
                visit.rest_on(session.terrain());
            }
        } else {
            return;
        }
        self.drawn = None;
    }

    /// Orbits with a middle drag or a Shift drag.
    fn navigate(&mut self, ui: &Ui, rect: Rect, response: &egui::Response) {
        let (press, delta, shift) = ui.input(|i| {
            (
                i.pointer.press_origin(),
                i.pointer.delta(),
                i.modifiers.shift,
            )
        });
        let orbiting = response.drag_started_by(PointerButton::Middle)
            || (shift && self.held.is_none() && response.drag_started_by(PointerButton::Primary));
        if orbiting {
            // The pivot is what the drag started on.
            self.pivot = press.and_then(|at| {
                let (eye, direction) = (self.camera.eye, self.ray(rect, at));
                let distance = -eye.y / direction.y;
                (distance > 0.0 && distance < PICK_DISTANCE).then(|| eye + direction * distance)
            });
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
    }

    /// Turns the left button's presses, movements and releases into one stroke per drag. They
    /// are read one by one, so a drag shorter than a frame is not lost.
    fn paint(
        &mut self,
        ui: &Ui,
        rect: Rect,
        response: &egui::Response,
        session: &mut Session,
        brush: Brush,
        blocked: bool,
    ) -> Result<(), CommandError> {
        let events = ui.input(|i| i.events.clone());
        let mut points = Vec::new();
        let mut result = Ok(());
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if !blocked
                    && !modifiers.shift
                    && rect.contains(pos)
                    && response.contains_pointer() =>
                {
                    // A text field keeps the keyboard until something else takes it.
                    ui.memory_mut(|m| {
                        if let Some(focused) = m.focused() {
                            m.surrender_focus(focused);
                        }
                    });
                    self.held = Some(session.terrain().clone());
                    if let Some(point) = self.stroke_point(rect, pos) {
                        result = result.and(session.begin_stroke(brush, point));
                    }
                }
                egui::Event::PointerMoved(pos) if session.is_painting() => {
                    points.extend(self.stroke_point(rect, pos));
                }
                egui::Event::PointerButton {
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    result = result.and(session.continue_stroke(std::mem::take(&mut points)));
                    session.end_stroke();
                    self.held = None;
                }
                _ => {}
            }
        }
        result = result.and(session.continue_stroke(points));
        // The release can be lost, for example when the window loses the focus.
        if !ui.input(|i| i.pointer.primary_down()) || blocked {
            session.end_stroke();
            self.held = None;
        }
        result
    }

    /// Where on the ground the pointer puts the brush.
    fn stroke_point(&self, rect: Rect, at: Pos2) -> Option<[f64; 2]> {
        let point = self.pick(rect, at, self.held.as_ref()?)?;
        Some([f64::from(point.x), f64::from(point.z)])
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

    fn ray(&self, rect: Rect, at: Pos2) -> Vec3 {
        let ndc = Vec2::new(
            (at.x - rect.center().x) / rect.width(),
            (rect.center().y - at.y) / rect.height(),
        ) * 2.0;
        self.camera.ray(ndc, rect.width() / rect.height())
    }

    /// The point seen at the screen position `at`: on the land, or on the surface of the sea.
    fn pick(&self, rect: Rect, at: Pos2, terrain: &Terrain) -> Option<Vec3> {
        let (eye, direction) = (self.camera.eye, self.ray(rect, at));
        let hit = terrain.pick(eye, direction, PICK_DISTANCE)?;
        if hit.y < 0.0 && eye.y > 0.0 && direction.y < 0.0 {
            return Some(eye + direction * (-eye.y / direction.y));
        }
        Some(hit)
    }

    /// Redraws the picture only when something in it changed, then shows it.
    fn draw(&mut self, ui: &Ui, rect: Rect, outline: Option<BrushOutline>) {
        let RenderState {
            device,
            queue,
            renderer,
            ..
        } = &self.render_state;
        let pixels = rect.size() * ui.ctx().pixels_per_point();
        let size = [pixels.x.round() as u32, pixels.y.round() as u32];
        self.pixels = size;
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
        if self.drawn != Some((self.camera, outline)) {
            let start = Instant::now();
            self.viewport.render(device, queue, &self.camera, outline);
            self.draw_ms = start.elapsed().as_secs_f64() * 1000.0;
            self.drawn = Some((self.camera, outline));
        }
        if let Some(id) = self.texture {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().image(id, rect, uv, egui::Color32::WHITE);
        }
    }

    pub fn seen(&self, terrain: &Terrain) -> Seen {
        let (eye, forward) = (self.camera.eye, self.camera.forward());
        let target = terrain
            .pick(eye, forward, PICK_DISTANCE)
            .filter(|hit| hit.distance(eye) >= 1.0)
            .unwrap_or_else(|| eye + forward * 100.0);
        let wide = |v: Vec3| v.to_array().map(f64::from);
        Seen {
            eye: wide(eye),
            target: wide(target),
            direction: forward.to_array(),
            fov_y: f64::from(self.camera.fov_y().to_degrees()),
            pixels: self.pixels,
            mode: self.visit.as_ref().map_or("editor", |v| v.mode_key()),
            pointer: self.hover.map(|p| p.to_array()),
        }
    }

    /// The readouts of the status bar.
    pub fn status(&self, translator: &Translator) -> Vec<String> {
        let format = translator.catalogs().format();
        let metres = |value: f32| format!("{} m", format.number(f64::from(value), 1));
        // In Player View the readouts are about the character, not the pointer.
        let feet = self.visit.as_ref().map(|visit| visit.player().feet());
        let coordinates = feet.or(self.hover).map_or_else(
            || "X —  Z —".to_owned(),
            |p| format!("X {}  Z {}", metres(p.x), metres(p.z)),
        );
        let height = feet
            .map(|p| p.y)
            .or(self.height)
            .map_or_else(|| "—".to_owned(), metres);
        let memory = resident_megabytes().map_or_else(
            || "—".to_owned(),
            |mb| format!("{} MB", format.number(mb, 0)),
        );
        let height = format!("{}: {height}", translator.t("Height"));
        if let Some(visit) = &self.visit {
            // The way of moving and how to get out take the place of the editor's readouts.
            let hint = if visit.is_captured() {
                translator.t("Press Esc to release the mouse, Tab to leave Player View")
            } else {
                translator.t("Click the view to look around, press Tab to leave Player View")
            };
            let mode = translator.t(visit.mode_name()).to_owned();
            return vec![mode, coordinates, height, hint.to_owned()];
        }
        vec![
            coordinates,
            height,
            format!(
                "{}: {} ms",
                translator.t("Viewport CPU time"),
                format.number(self.draw_ms, 2)
            ),
            format!("{}: {memory}", translator.t("Memory")),
            self.render_state.adapter.get_info().name,
        ]
    }
}

/// Looks at the middle of a map that has something on it, or at the origin of an empty one.
fn start_camera(bounds: Option<(Vec3, Vec3)>) -> Camera {
    let (target, distance) = bounds.map_or((Vec3::ZERO, START_DISTANCE), |(min, max)| {
        let middle = (min + max) * 0.5;
        let extent = (max.x - min.x).max(max.z - min.z);
        (
            Vec3::new(middle.x, 0.0, middle.z),
            (extent * 1.35).clamp(60.0, 1500.0),
        )
    });
    Camera::looking_at(target, 0.6, -0.75, distance)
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
