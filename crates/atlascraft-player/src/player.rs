//! The character: walking, running, jumping, sliding and flying.
//!
//! The movement advances in fixed ticks, so it is the same at any frame rate. The position shown
//! is interpolated between the last two ticks.

use glam::{Vec2, Vec3, Vec3Swizzles as _};

use crate::collide::{Body, Collider, Surface};

/// Height of the character in metres.
pub const HEIGHT: f32 = 1.8;
/// Height of the eyes above the feet.
pub const EYE_HEIGHT: f32 = 1.65;
const RADIUS: f32 = 0.3;
/// Highest ledge that is walked onto.
const STEP: f32 = 0.45;
/// Walking down, the feet stay on ground that drops by no more than this in one tick.
const SNAP: f32 = 0.45;
/// Cosine of the steepest slope that can be walked (50 degrees).
const MIN_NORMAL_Y: f32 = 0.642_787_6;

const WALK_SPEED: f32 = 4.5;
const RUN_SPEED: f32 = 8.0;
const FLY_SPEED: f32 = 12.0;
const FAST_FLY_SPEED: f32 = 40.0;
const GRAVITY: f32 = 22.0;
/// Upwards speed of a jump, enough for a little over 1.1 m.
const JUMP_SPEED: f32 = 7.2;
const MAX_FALL_SPEED: f32 = 55.0;

const TICK: f64 = 1.0 / 120.0;
/// A frame longer than this counts as this long, so a stall does not turn into a leap.
const MAX_FRAME: f64 = 0.25;
/// Two presses of the jump key closer than this switch between walking and flying.
const DOUBLE_PRESS: f64 = 0.3;
const MAX_PITCH: f32 = 1.55;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Walk,
    Fly,
}

/// What the player asks for during one frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Input {
    /// `-1..=1`, along the view.
    pub forward: f32,
    /// `-1..=1`, to the right of the view.
    pub right: f32,
    /// The jump key is held: jump, or climb while flying.
    pub up: bool,
    /// Held: descend while flying.
    pub down: bool,
    /// Held: move faster.
    pub run: bool,
    /// How many times the jump key went down since the last frame.
    pub jump_presses: u32,
}

/// The character in the map. Yaw 0 looks along -Z; positive pitch looks up.
#[derive(Clone, Debug)]
pub struct Player {
    feet: Vec3,
    previous: Vec3,
    velocity: Vec3,
    yaw: f32,
    pitch: f32,
    mode: Mode,
    grounded: bool,
    /// On a slope too steep to stand on.
    sliding: bool,
    /// Sliding into something, which counts as standing for a jump.
    wedged: bool,
    jump_queued: bool,
    since_press: f64,
    accumulator: f64,
}

impl Player {
    /// A walking character on the highest ground at `x, z`.
    pub fn spawn(world: &(impl Collider + ?Sized), x: f32, z: f32, yaw: f32) -> Self {
        let height = world.floor(x, z, f32::MAX).map_or(0.0, |s| s.height);
        let feet = Vec3::new(x, height, z);
        Self {
            feet,
            previous: feet,
            velocity: Vec3::ZERO,
            yaw,
            pitch: 0.0,
            mode: Mode::Walk,
            grounded: true,
            sliding: false,
            wedged: false,
            jump_queued: false,
            since_press: f64::INFINITY,
            accumulator: 0.0,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether the character stands on something.
    pub fn is_grounded(&self) -> bool {
        self.grounded
    }

    /// Position of the underside, as of the last tick.
    pub fn feet(&self) -> Vec3 {
        self.feet
    }

    /// Where to put the camera in this frame.
    pub fn eye(&self) -> Vec3 {
        let part = (self.accumulator / TICK).clamp(0.0, 1.0) as f32;
        self.previous.lerp(self.feet, part) + Vec3::Y * EYE_HEIGHT
    }

    /// Puts the character on top of ground that has come to cover its feet, for a map that
    /// changes around it.
    pub fn rest_on(&mut self, world: &(impl Collider + ?Sized)) {
        if let Some(surface) = world.floor(self.feet.x, self.feet.z, f32::MAX)
            && surface.height > self.feet.y
        {
            self.feet.y = surface.height;
            self.previous = self.feet;
            self.velocity = Vec3::ZERO;
        }
    }

    pub fn yaw(&self) -> f32 {
        self.yaw
    }

    pub fn pitch(&self) -> f32 {
        self.pitch
    }

    /// Turns the view by angles in radians.
    pub fn look(&mut self, yaw: f32, pitch: f32) {
        if yaw.is_finite() && pitch.is_finite() {
            self.yaw = (self.yaw + yaw).rem_euclid(std::f32::consts::TAU);
            self.pitch = (self.pitch + pitch).clamp(-MAX_PITCH, MAX_PITCH);
        }
    }

    /// Advances by the duration of one frame.
    pub fn update(&mut self, world: &(impl Collider + ?Sized), input: &Input, seconds: f64) {
        let seconds = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        self.since_press += seconds;
        for _ in 0..input.jump_presses {
            if self.since_press <= DOUBLE_PRESS {
                self.toggle_mode();
                self.since_press = f64::INFINITY;
            } else {
                // Kept until a tick runs, so that a short tap is not lost.
                self.jump_queued = true;
                self.since_press = 0.0;
            }
        }
        self.accumulator += seconds.min(MAX_FRAME);
        while self.accumulator >= TICK {
            self.accumulator -= TICK;
            self.previous = self.feet;
            match self.mode {
                Mode::Walk => self.walk(world, input),
                Mode::Fly => self.fly(world, input),
            }
            self.jump_queued = false;
        }
    }

    fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::Walk => Mode::Fly,
            Mode::Fly => Mode::Walk,
        };
        self.velocity = Vec3::ZERO;
        self.grounded = false;
        self.sliding = false;
        self.wedged = false;
        self.jump_queued = false;
    }

    /// The wanted velocity over the ground.
    fn heading(&self, input: &Input, speed: f32) -> Vec2 {
        let (sin, cos) = self.yaw.sin_cos();
        let forward = Vec2::new(-sin, -cos);
        let right = Vec2::new(cos, -sin);
        (forward * input.forward + right * input.right).clamp_length_max(1.0) * speed
    }

    fn walk(&mut self, world: &(impl Collider + ?Sized), input: &Input) {
        let dt = TICK as f32;
        let speed = if input.run { RUN_SPEED } else { WALK_SPEED };
        let wanted = if self.sliding {
            self.velocity.xz()
        } else {
            self.heading(input, speed)
        };
        let was_grounded = self.grounded;
        if (was_grounded || self.wedged) && (input.up || self.jump_queued) {
            self.velocity.y = JUMP_SPEED;
            self.grounded = false;
            self.wedged = false;
        } else if was_grounded {
            self.velocity.y = 0.0;
        } else {
            self.velocity.y = (self.velocity.y - GRAVITY * dt).max(-MAX_FALL_SPEED);
        }
        (self.velocity.x, self.velocity.z) = (wanted.x, wanted.y);

        let moved = self.advance(world, wanted * dt, true);
        if self.sliding {
            self.wedged = !moved;
        }

        let old = self.feet.y;
        let mut new = old + self.velocity.y * dt;
        if self.velocity.y > 0.0
            && let Some(ceiling) = world.ceiling(self.feet.x, self.feet.z, old + HEIGHT * 0.5)
            && new + HEIGHT > ceiling
        {
            new = ceiling - HEIGHT;
            self.velocity.y = 0.0;
        }
        match world.floor(self.feet.x, self.feet.z, old.max(new) + STEP) {
            Some(surface) if new <= surface.height => self.land(surface),
            Some(surface)
                if was_grounded
                    && self.velocity.y <= 0.0
                    && surface.height >= old - SNAP
                    && surface.normal.y >= MIN_NORMAL_Y =>
            {
                self.land(surface);
            }
            _ => {
                self.feet.y = new;
                self.grounded = false;
                self.sliding = false;
            }
        }
    }

    /// Puts the feet on `surface`: to stand on it, or to slide down if it is too steep.
    fn land(&mut self, surface: Surface) {
        self.feet.y = surface.height;
        if surface.normal.y >= MIN_NORMAL_Y {
            self.velocity.y = 0.0;
            self.grounded = true;
            self.sliding = false;
            self.wedged = false;
        } else {
            // Keep only the speed along the slope; gravity then pulls downhill.
            let into = self.velocity.dot(surface.normal).min(0.0);
            self.velocity -= surface.normal * into;
            if self.wedged {
                self.velocity = Vec3::ZERO;
            }
            self.grounded = false;
            self.sliding = true;
        }
    }

    fn fly(&mut self, world: &(impl Collider + ?Sized), input: &Input) {
        let dt = TICK as f32;
        let speed = if input.run { FAST_FLY_SPEED } else { FLY_SPEED };
        let over = self.heading(input, speed);
        let climb = f32::from(i8::from(input.up) - i8::from(input.down)) * speed;
        self.velocity = Vec3::new(over.x, climb, over.y);
        self.advance(world, over * dt, false);

        let old = self.feet.y;
        let mut new = old + climb * dt;
        if climb > 0.0
            && let Some(ceiling) = world.ceiling(self.feet.x, self.feet.z, old + HEIGHT * 0.5)
        {
            new = new.min(ceiling - HEIGHT);
        }
        if let Some(surface) = world.floor(self.feet.x, self.feet.z, old.max(new) + STEP) {
            new = new.max(surface.height);
        }
        self.feet.y = new;
    }

    /// Moves over the ground, sliding along what is in the way. Returns false if something was
    /// asked for and nothing could be done. On foot, too steep a slope cannot be climbed.
    fn advance(&mut self, world: &(impl Collider + ?Sized), by: Vec2, on_foot: bool) -> bool {
        if by == Vec2::ZERO {
            return true;
        }
        for step in [by, Vec2::new(by.x, 0.0), Vec2::new(0.0, by.y)] {
            if step != Vec2::ZERO && self.can_stand(world, step, on_foot) {
                self.feet.x += step.x;
                self.feet.z += step.y;
                return true;
            }
        }
        false
    }

    fn can_stand(&self, world: &(impl Collider + ?Sized), by: Vec2, on_foot: bool) -> bool {
        let body = |feet, radius| Body {
            feet,
            radius,
            height: HEIGHT,
            step: STEP,
        };
        let target = self.feet + Vec3::new(by.x, 0.0, by.y);
        // A character that is already too close to a wall may still move away from it.
        if world.blocks(&body(target, RADIUS))
            && (!world.blocks(&body(self.feet, RADIUS)) || world.blocks(&body(target, 0.0)))
        {
            return false;
        }
        !(on_foot
            && world
                .floor(target.x, target.z, self.feet.y + STEP)
                .is_some_and(|s| s.height > self.feet.y + 1e-4 && s.normal.y < MIN_NORMAL_Y))
    }
}
