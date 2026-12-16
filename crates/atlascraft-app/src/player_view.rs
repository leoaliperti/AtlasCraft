//! Player View in the window: turns keys and mouse motion into the character's input, holds the
//! cursor while looking around and remembers the editor camera to go back to.

use std::time::Instant;

use atlascraft_core::{Solid, Terrain};
use atlascraft_player::{Collider, Input, Mode, Player, Sea};
use atlascraft_render::Camera;
use eframe::egui::{self, CursorGrab, CursorIcon, Event, Key, ViewportCommand};
use glam::Vec3;

/// Radians turned per unit of mouse motion.
const LOOK_SPEED: f32 = 0.0025;
/// Objects further than this cannot be reached within one frame.
const NEARBY: f32 = 30.0;

/// One stay inside the map.
pub struct Visit {
    player: Player,
    /// What is solid of the objects on the map.
    solids: Vec<Solid>,
    /// The camera to put back on leaving.
    pub editor_camera: Camera,
    /// When the previous frame moved the character.
    last: Option<Instant>,
    captured: bool,
}

impl Visit {
    /// Puts a character on the ground at `x, z`, looking the way the editor camera does.
    pub fn new(terrain: &Terrain, solids: Vec<Solid>, editor_camera: Camera, at: Vec3) -> Self {
        let objects = solids.as_slice();
        let world: [&dyn Collider; 3] = [terrain, &Sea, &objects];
        let player = Player::spawn(&world, at.x, at.z, editor_camera.yaw());
        Self {
            player,
            solids,
            editor_camera,
            last: None,
            captured: false,
        }
    }

    /// Whether the mouse turns the view and the cursor is held.
    pub fn is_captured(&self) -> bool {
        self.captured
    }

    pub fn player(&self) -> &Player {
        &self.player
    }

    pub fn set_solids(&mut self, solids: Vec<Solid>) {
        self.solids = solids;
    }

    /// Lifts the character if the ground or an object has come to cover its feet.
    pub fn rest_on(&mut self, terrain: &Terrain) {
        let objects = self.solids.as_slice();
        let world: [&dyn Collider; 2] = [terrain, &objects];
        self.player.rest_on(&world);
    }

    /// The way of moving, as told to agents.
    pub fn mode_key(&self) -> &'static str {
        match self.player.mode() {
            Mode::Walk => "walking",
            Mode::Fly => "flying",
        }
    }

    pub fn camera(&self) -> Camera {
        Camera::first_person(self.player.eye(), self.player.yaw(), self.player.pitch())
    }

    /// Takes or gives back the cursor.
    pub fn capture(&mut self, context: &egui::Context, on: bool) {
        if self.captured != on {
            self.captured = on;
            let grab = if on { grab_mode() } else { CursorGrab::None };
            context.send_viewport_cmd(ViewportCommand::CursorGrab(grab));
        }
    }

    /// Moves the character by one frame of input. While `blocked`, something else is being asked
    /// of the user and the character stays still.
    pub fn advance(&mut self, context: &egui::Context, terrain: &Terrain, blocked: bool) {
        let events = context.input(|i| i.events.clone());
        let lost = events
            .iter()
            .any(|e| matches!(e, Event::WindowFocused(false)));
        if blocked || lost {
            self.capture(context, false);
        }
        let now = Instant::now();
        let seconds = self
            .last
            .replace(now)
            .map_or(0.0, |last| now.duration_since(last).as_secs_f64());
        if blocked {
            return;
        }
        if self.captured {
            // Nothing may keep the keyboard, or Space would press it.
            context.memory_mut(|m| {
                if let Some(focused) = m.focused() {
                    m.surrender_focus(focused);
                }
            });
            context.set_cursor_icon(CursorIcon::None);
            for event in &events {
                if let Event::MouseMoved(delta) = event {
                    self.player
                        .look(-delta.x * LOOK_SPEED, -delta.y * LOOK_SPEED);
                }
            }
        }
        // With the cursor free, keys may belong to a focused part of the interface.
        let listening = context.memory(|m| m.focused().is_none());
        let input = if listening {
            read_keys(context)
        } else {
            Input::default()
        };
        let feet = self.player.feet();
        let near: Vec<Solid> = self
            .solids
            .iter()
            .filter(|solid| near(solid, feet))
            .cloned()
            .collect();
        let near = near.as_slice();
        let world: [&dyn Collider; 3] = [terrain, &Sea, &near];
        self.player.update(&world, &input, seconds);
    }

    /// The name of the current way of moving, to translate.
    pub fn mode_name(&self) -> &'static str {
        match self.player.mode() {
            Mode::Walk => "Walk",
            Mode::Fly => "Fly",
        }
    }
}

/// Whether the box around a solid comes within [`NEARBY`] of `at`.
fn near(solid: &Solid, at: Vec3) -> bool {
    [(0, at.x), (1, at.z)].into_iter().all(|(axis, value)| {
        let corners = solid.polygon.iter().filter_map(|p| p.get(axis));
        corners.clone().any(|c| *c > value - NEARBY) && corners.clone().any(|c| *c < value + NEARBY)
    })
}

fn read_keys(context: &egui::Context) -> Input {
    context.input(|i| {
        let axis = |positive, negative| {
            f32::from(u8::from(i.key_down(positive))) - f32::from(u8::from(i.key_down(negative)))
        };
        let jump_presses = i
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::Key {
                        key: Key::Space,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
            .count() as u32;
        Input {
            forward: axis(Key::W, Key::S),
            right: axis(Key::D, Key::A),
            up: i.key_down(Key::Space),
            down: i.modifiers.ctrl,
            run: i.modifiers.shift,
            jump_presses,
        }
    })
}

/// How this window system can hold the cursor: Wayland and macOS lock it in place, the others
/// keep it inside the window. The view turns with the raw mouse motion either way.
fn grab_mode() -> CursorGrab {
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if cfg!(target_os = "macos") || (cfg!(target_os = "linux") && wayland) {
        CursorGrab::Locked
    } else {
        CursorGrab::Confined
    }
}
