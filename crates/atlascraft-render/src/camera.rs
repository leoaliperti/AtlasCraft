//! A free camera that pans over the ground, zooms towards a point and orbits around one.

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};

/// Vertical field of view.
const FOV_Y: f32 = 50.0 * std::f32::consts::PI / 180.0;
const NEAR: f32 = 0.5;
/// Steepest and flattest downward pitch, so the camera never flips or looks above the horizon.
const PITCH_RANGE: (f32, f32) = (-1.55, -0.08);
const DISTANCE_RANGE: (f32, f32) = (3.0, 1500.0);

/// Camera position and orientation. Yaw 0 looks along -Z; negative pitch looks down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    yaw: f32,
    pitch: f32,
}

impl Camera {
    /// A camera `distance` away from `target`, looking at it.
    pub fn looking_at(target: Vec3, yaw: f32, pitch: f32, distance: f32) -> Self {
        let mut camera = Self {
            eye: target,
            yaw,
            pitch: pitch.clamp(PITCH_RANGE.0, PITCH_RANGE.1),
        };
        camera.eye = target - camera.forward() * distance;
        camera
    }

    fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }

    /// Unit view direction.
    pub fn forward(&self) -> Vec3 {
        self.rotation() * Vec3::NEG_Z
    }

    /// World to clip space, with reversed depth (near is 1, far is 0) and no far plane.
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let view = Mat4::from_rotation_translation(self.rotation(), self.eye).inverse();
        Mat4::perspective_infinite_reverse_rh(FOV_Y, aspect, NEAR) * view
    }

    /// World direction of the ray through `ndc`, where x and y run from -1 to 1, y up.
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> Vec3 {
        let half = (FOV_Y * 0.5).tan();
        (self.rotation() * Vec3::new(ndc.x * half * aspect, ndc.y * half, -1.0)).normalize()
    }

    /// Moves over the ground. `amount.x` is to the right, `amount.y` is forward, both in metres.
    pub fn pan(&mut self, amount: Vec2) {
        let turn = Quat::from_rotation_y(self.yaw);
        self.eye += turn * Vec3::new(amount.x, 0.0, -amount.y);
    }

    /// Scales the distance to `point` by `factor`, keeping `point` where it is on screen.
    pub fn zoom(&mut self, point: Vec3, factor: f32) {
        let offset = self.eye - point;
        let distance = offset.length();
        if distance <= f32::EPSILON {
            return;
        }
        let wanted = (distance * factor).clamp(DISTANCE_RANGE.0, DISTANCE_RANGE.1);
        self.eye = point + offset * (wanted / distance);
    }

    /// Rotates around `pivot`, keeping `pivot` where it is on screen.
    pub fn orbit(&mut self, pivot: Vec3, yaw: f32, pitch: f32) {
        let before = self.rotation();
        self.yaw = (self.yaw + yaw).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + pitch).clamp(PITCH_RANGE.0, PITCH_RANGE.1);
        self.eye = pivot + self.rotation() * (before.inverse() * (self.eye - pivot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(camera: &Camera, point: Vec3) -> Vec2 {
        camera.view_projection(1.6).project_point3(point).truncate()
    }

    #[test]
    fn orbit_and_zoom_keep_the_picked_point_under_the_cursor() {
        let mut camera = Camera::looking_at(Vec3::new(64.0, 0.0, 64.0), 0.4, -0.7, 150.0);
        let cursor = Vec2::new(0.35, -0.2);
        let pivot = camera.eye + camera.ray(cursor, 1.6) * 90.0;
        camera.orbit(pivot, 0.8, -0.3);
        assert!(screen(&camera, pivot).distance(cursor) < 1e-3);
        camera.zoom(pivot, 0.5);
        assert!(screen(&camera, pivot).distance(cursor) < 1e-3);
        assert!((camera.eye.distance(pivot) - 45.0).abs() < 0.01);
    }

    #[test]
    fn pan_stays_level_and_follows_the_view() {
        let mut camera = Camera::looking_at(Vec3::ZERO, 1.2, -0.6, 100.0);
        let start = camera.eye;
        camera.pan(Vec2::new(0.0, 10.0));
        let moved = camera.eye - start;
        assert!(moved.y.abs() < 1e-4);
        assert!(moved.dot(camera.forward()) > 0.0);
    }
}
