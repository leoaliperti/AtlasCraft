//! A free camera that pans over the ground, zooms towards a point and orbits around one.

use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};

/// Vertical field of view of the editor camera.
const FOV_Y: f32 = 50.0 * std::f32::consts::PI / 180.0;
const NEAR: f32 = 0.5;
/// Seen from inside the map the view is wider and things can be closer.
const FIRST_PERSON_FOV_Y: f32 = 65.0 * std::f32::consts::PI / 180.0;
const FIRST_PERSON_NEAR: f32 = 0.1;
/// Steepest and flattest downward pitch, so the camera never flips or looks above the horizon.
const PITCH_RANGE: (f32, f32) = (-1.55, -0.08);
const DISTANCE_RANGE: (f32, f32) = (3.0, 1500.0);

/// Camera position and orientation. Yaw 0 looks along -Z; negative pitch looks down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    yaw: f32,
    pitch: f32,
    fov_y: f32,
    near: f32,
}

impl Camera {
    /// A camera `distance` away from `target`, looking at it.
    pub fn looking_at(target: Vec3, yaw: f32, pitch: f32, distance: f32) -> Self {
        let mut camera = Self {
            eye: target,
            yaw,
            pitch: pitch.clamp(PITCH_RANGE.0, PITCH_RANGE.1),
            fov_y: FOV_Y,
            near: NEAR,
        };
        camera.eye = target - camera.forward() * distance;
        camera
    }

    /// The camera of a character in the map, looking any way but straight up or down.
    pub fn first_person(eye: Vec3, yaw: f32, pitch: f32) -> Self {
        Self {
            eye,
            yaw,
            pitch,
            fov_y: FIRST_PERSON_FOV_Y,
            near: FIRST_PERSON_NEAR,
        }
    }

    /// Vertical field of view in radians.
    pub fn fov_y(&self) -> f32 {
        self.fov_y
    }

    /// Heading in radians; 0 looks along -Z.
    pub fn yaw(&self) -> f32 {
        self.yaw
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
        Mat4::perspective_infinite_reverse_rh(self.fov_y, aspect, self.near) * view
    }

    /// World direction of the ray through `ndc`, where x and y run from -1 to 1, y up.
    pub fn ray(&self, ndc: Vec2, aspect: f32) -> Vec3 {
        let half = (self.fov_y * 0.5).tan();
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

/// Whether any part of the box `min..max` can appear in the picture of `view_projection`. It may
/// say yes for a box just outside a corner, never no for a visible one.
pub fn may_see(view_projection: Mat4, min: Vec3, max: Vec3) -> bool {
    let [x, y, z, w] = [0, 1, 2, 3].map(|i| view_projection.row(i));
    // Left, right, bottom, top and near; there is no far plane.
    [w + x, w - x, w + y, w - y, w - z]
        .into_iter()
        .all(|plane| {
            // The corner of the box furthest towards the inside of the plane.
            let corner = Vec3::select(plane.truncate().cmpge(Vec3::ZERO), max, min);
            plane.dot(corner.extend(1.0)) >= 0.0
        })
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
    fn only_boxes_in_front_of_the_camera_are_drawn() {
        let camera = Camera::looking_at(Vec3::ZERO, 0.0, -0.7, 100.0);
        let view = camera.view_projection(1.6);
        let seen = |center: Vec3| may_see(view, center - 8.0, center + 8.0);
        assert!(seen(Vec3::ZERO));
        assert!(!seen(Vec3::new(1000.0, 0.0, 0.0)));
        assert!(!seen(Vec3::new(0.0, 0.0, 600.0)));
        // A box that only reaches into the picture is drawn.
        assert!(may_see(view, Vec3::splat(-5000.0), Vec3::splat(5000.0)));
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
