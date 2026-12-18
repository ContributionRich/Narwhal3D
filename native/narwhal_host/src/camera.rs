// SPDX-License-Identifier: GPL-3.0-or-later
//! Viewport camera in the app's terms: a target (`view_location`), a camera-to-world
//! rotation quaternion `(w, x, y, z)` and a distance, as the current viewport keeps them.
//! Orbit is ui_core's `orbit_around_pivot` at its default sensitivity; the mouse-button
//! mapping is ui_core's navigation table (`narwhal_ui_nav_map`).

use narwhal_ui_core::orbit_pivot::{orbit_around_pivot, DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX};

pub type P3 = [f64; 3];
/// Row-major 4x4 (the selection core's convention: `clip = M * [x, y, z, 1]`).
pub type M4 = [f64; 16];

/// OURS: 50 mm lens on a 36 mm sensor across the larger viewport side.
pub const LENS_MM: f64 = 50.0;
pub const SENSOR_MM: f64 = 36.0;
/// OURS: one wheel notch scales the view distance by this factor.
pub const WHEEL_ZOOM_FACTOR: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub target: P3,
    pub rotation: [f64; 4],
    pub distance: f64,
    pub width: f64,
    pub height: f64,
}

/// ui_core navigation actions (`NavAction` codes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Rotate,
    Pan,
    Zoom,
    Dolly,
    Other,
}

#[repr(C)]
#[derive(Default)]
struct NavActionReply {
    action: u32,
    blender_op: u32,
    implemented: u32,
    reserved: u32,
}

extern "C" {
    fn narwhal_ui_nav_map(
        op: u32,
        arg0: u32,
        mods: u32,
        output: *mut NavActionReply,
        output_bytes: usize,
    ) -> u32;
}

pub const MOD_CTRL: u32 = 1;
pub const MOD_SHIFT: u32 = 2;
pub const MOD_ALT: u32 = 4;

fn nav_map(op: u32, arg0: u32, mods: u32) -> Nav {
    let mut reply = NavActionReply::default();
    // SAFETY: valid, aligned output of the declared size.
    let status = unsafe {
        narwhal_ui_nav_map(
            op,
            arg0,
            mods & 7,
            &mut reply,
            std::mem::size_of::<NavActionReply>(),
        )
    };
    match (status, reply.action) {
        (0, 0) => Nav::Rotate,
        (0, 1) => Nav::Pan,
        (0, 2) => Nav::Zoom,
        (0, 3) => Nav::Dolly,
        _ => Nav::Other,
    }
}

/// Right-button drag action for the modifiers (perspective view).
pub fn rmb_action(mods: u32) -> Nav {
    nav_map(0, 1, mods)
}

/// Wheel action for the modifiers.
pub fn scroll_action(mods: u32) -> Nav {
    nav_map(2, 0, mods)
}

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

pub fn rotate(q: [f64; 4], v: P3) -> P3 {
    let p = qmul(
        qmul(q, [0.0, v[0], v[1], v[2]]),
        [q[0], -q[1], -q[2], -q[3]],
    );
    [p[1], p[2], p[3]]
}

fn axis_angle(axis: P3, angle: f64) -> [f64; 4] {
    let (s, c) = (angle / 2.0).sin_cos();
    [c, axis[0] * s, axis[1] * s, axis[2] * s]
}

impl Camera {
    /// OURS: the default perspective direction (looking down from the front-right).
    pub fn new(width: f64, height: f64) -> Self {
        let q = qmul(
            axis_angle([0.0, 0.0, 1.0], 35f64.to_radians()),
            axis_angle([1.0, 0.0, 0.0], 60f64.to_radians()),
        );
        Self {
            target: [0.0; 3],
            rotation: q,
            distance: 50.0,
            width,
            height,
        }
    }

    pub fn eye(&self) -> P3 {
        let back = rotate(self.rotation, [0.0, 0.0, self.distance]);
        [
            self.target[0] + back[0],
            self.target[1] + back[1],
            self.target[2] + back[2],
        ]
    }

    /// Tangent of half the field of view across the larger side.
    fn half_tan(&self) -> f64 {
        SENSOR_MM / (2.0 * LENS_MM)
    }

    fn clip(&self) -> (f64, f64) {
        (self.distance * 1e-3, self.distance * 1e3)
    }

    /// World-to-clip matrix, row-major, depth 0..1 (GPU convention).
    pub fn view_projection(&self) -> M4 {
        let x = rotate(self.rotation, [1.0, 0.0, 0.0]);
        let y = rotate(self.rotation, [0.0, 1.0, 0.0]);
        let z = rotate(self.rotation, [0.0, 0.0, 1.0]);
        let e = self.eye();
        let d = |a: P3| -(a[0] * e[0] + a[1] * e[1] + a[2] * e[2]);
        let view = [
            x[0],
            x[1],
            x[2],
            d(x),
            y[0],
            y[1],
            y[2],
            d(y),
            z[0],
            z[1],
            z[2],
            d(z),
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let t = self.half_tan();
        let (sx, sy) = if self.width >= self.height {
            (1.0 / t, self.width / (self.height * t))
        } else {
            (self.height / (self.width * t), 1.0 / t)
        };
        let (n, f) = self.clip();
        let proj = [
            sx,
            0.0,
            0.0,
            0.0,
            0.0,
            sy,
            0.0,
            0.0,
            0.0,
            0.0,
            f / (n - f),
            n * f / (n - f),
            0.0,
            0.0,
            -1.0,
            0.0,
        ];
        mul(&proj, &view)
    }

    /// World units per screen pixel at view depth `depth`.
    pub fn units_per_pixel_at(&self, depth: f64) -> f64 {
        2.0 * self.half_tan() * depth / self.width.max(self.height)
    }

    /// Screen pixels per world unit at the target distance.
    pub fn pixels_per_unit(&self) -> f64 {
        self.width.max(self.height) / (2.0 * self.half_tan() * self.distance)
    }

    /// Fits a bounding box in view, keeping the direction.
    pub fn zoom_extents(&mut self, lo: P3, hi: P3) {
        self.target = [
            (lo[0] + hi[0]) / 2.0,
            (lo[1] + hi[1]) / 2.0,
            (lo[2] + hi[2]) / 2.0,
        ];
        let r = 0.5
            * ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2))
                .sqrt()
                .max(1e-6);
        let aspect = self.width.min(self.height) / self.width.max(self.height);
        let t = self.half_tan() * aspect;
        self.distance = r * 1.1 / t.atan().sin();
    }

    pub fn orbit(&mut self, dx: f64, dy: f64) {
        if let Some(step) = orbit_around_pivot(
            self.target,
            self.rotation,
            self.target,
            -dx,
            -dy,
            DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
        ) {
            // The pivot is the target, so only the rotation changes for the target.
            self.rotation = step.view_rotation_wxyz;
        }
    }

    /// Pans so the scene follows the pointer (pixels, y down).
    pub fn pan(&mut self, dx: f64, dy: f64) {
        let s = 1.0 / self.pixels_per_unit();
        let x = rotate(self.rotation, [1.0, 0.0, 0.0]);
        let y = rotate(self.rotation, [0.0, 1.0, 0.0]);
        for k in 0..3 {
            self.target[k] += (-dx * x[k] + dy * y[k]) * s;
        }
    }

    /// `notches > 0` zooms in.
    pub fn zoom(&mut self, notches: f64) {
        self.distance /= WHEEL_ZOOM_FACTOR.powf(notches);
    }

    /// Unit ray through a window pixel (y down): origin, direction.
    pub fn ray(&self, px: f64, py: f64) -> (P3, P3) {
        let t = self.half_tan();
        let m = self.width.max(self.height) / 2.0;
        let sx = (px - self.width / 2.0) / m * t;
        let sy = (self.height / 2.0 - py) / m * t;
        let d = rotate(self.rotation, [sx, sy, -1.0]);
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        (self.eye(), [d[0] / n, d[1] / n, d[2] / n])
    }
}

pub fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_mapping_comes_from_ui_core() {
        assert_eq!(rmb_action(0), Nav::Rotate);
        assert_eq!(rmb_action(MOD_SHIFT), Nav::Pan);
        assert_eq!(rmb_action(MOD_CTRL), Nav::Zoom);
        assert_eq!(scroll_action(0), Nav::Zoom);
        assert_eq!(scroll_action(MOD_ALT), Nav::Dolly);
    }

    #[test]
    fn target_projects_to_the_viewport_centre() {
        let mut c = Camera::new(800.0, 600.0);
        c.target = [3.0, 4.0, 5.0];
        let m = c.view_projection();
        let p = [3.0, 4.0, 5.0, 1.0];
        let row = |r: usize| (0..4).map(|k| m[r * 4 + k] * p[k]).sum::<f64>();
        let w = row(3);
        assert!(w > 0.0);
        assert!((row(0) / w).abs() < 1e-12 && (row(1) / w).abs() < 1e-12);
        let (o, d) = c.ray(400.0, 300.0);
        let to = [3.0 - o[0], 4.0 - o[1], 5.0 - o[2]];
        let n = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
        assert!((to[0] / n - d[0]).abs() < 1e-12);
    }

    #[test]
    fn orbit_keeps_the_target_and_distance() {
        let mut c = Camera::new(800.0, 600.0);
        c.target = [1.0, 2.0, 3.0];
        let before = c.eye();
        c.orbit(40.0, 10.0);
        assert_eq!(c.target, [1.0, 2.0, 3.0]);
        let e = c.eye();
        let dist = ((e[0] - 1.0).powi(2) + (e[1] - 2.0).powi(2) + (e[2] - 3.0).powi(2)).sqrt();
        assert!((dist - c.distance).abs() < 1e-9);
        assert_ne!(before, e);
    }
}
