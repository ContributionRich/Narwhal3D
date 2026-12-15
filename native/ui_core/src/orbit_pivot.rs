//! Orbit-pivot policy and turntable orbit math for "Rotate View Around Gumball" (#512).
//!
//! When the toggle is enabled and the Gumball widget is visible, view rotation orbits
//! around the Gumball origin instead of the usual view centre (`view_location`).
//! Otherwise it orbits the usual view centre.
//!
//! For any rigid rotation `R` around pivot `P`, updating the camera target and
//! orientation via `Q1 = R * Q0` and `L1 = P + R * (L0 - P)` preserves `P`'s
//! camera-local coordinates identically (and therefore its projected screen position
//! within 0 px) for both perspective and orthographic views while keeping
//! `view_distance` unchanged.

/// Default turntable orbit sensitivity in radians per pixel (~0.4 deg/px),
/// matching Blender's default turntable sensitivity.
pub const DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX: f64 = 0.007;

/// Policy decision for one view-rotation drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitPivotDecision {
    /// True when the rotation should orbit the Gumball origin instead of `view_location`.
    pub use_gumball_pivot: bool,
    /// Chosen world-space orbit pivot.
    pub pivot: [f64; 3],
}

/// Updated Blender `RegionView3D` camera target and orientation after one orbit step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitStepResult {
    /// New `rv3d.view_location` in world coordinates.
    pub view_location: [f64; 3],
    /// New unit `rv3d.view_rotation` quaternion in `(w, x, y, z)` order.
    pub view_rotation_wxyz: [f64; 4],
}

fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn finite4(v: [f64; 4]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite() && v[3].is_finite()
}

/// Decide whether a view rotation orbits the Gumball origin or the usual view centre.
///
/// Returns `None` if any coordinate is non-finite.
pub fn resolve_orbit_pivot(
    rotate_around_gumball: bool,
    gumball_visible: bool,
    gumball_origin: [f64; 3],
    view_location: [f64; 3],
) -> Option<OrbitPivotDecision> {
    if !finite3(gumball_origin) || !finite3(view_location) {
        return None;
    }
    if rotate_around_gumball && gumball_visible {
        Some(OrbitPivotDecision {
            use_gumball_pivot: true,
            pivot: gumball_origin,
        })
    } else {
        Some(OrbitPivotDecision {
            use_gumball_pivot: false,
            pivot: view_location,
        })
    }
}

fn quat_normalize(q: [f64; 4]) -> Option<[f64; 4]> {
    let n2 = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !n2.is_finite() || n2 <= 1e-24 {
        return None;
    }
    let inv = 1.0 / n2.sqrt();
    Some([q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv])
}

fn quat_conj(q: [f64; 4]) -> [f64; 4] {
    [q[0], -q[1], -q[2], -q[3]]
}

fn quat_mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}

pub(crate) fn quat_rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let p = [0.0, v[0], v[1], v[2]];
    let r = quat_mul(quat_mul(q, p), quat_conj(q));
    [r[1], r[2], r[3]]
}

fn quat_from_axis_angle(axis: [f64; 3], angle_rad: f64) -> [f64; 4] {
    let half = 0.5 * angle_rad;
    let (s, c) = half.sin_cos();
    [c, axis[0] * s, axis[1] * s, axis[2] * s]
}

/// Apply one turntable orbit drag `(dx_px, dy_px)` around `pivot`.
///
/// `view_rotation_wxyz` is Blender's `(w, x, y, z)` camera orientation mapping camera
/// axes (`+X` right, `+Y` up, `+Z` toward viewer) into world space.
///
/// Returns `None` if any input is non-finite, `sensitivity <= 0`, or the quaternion
/// has near-zero norm.
pub fn orbit_around_pivot(
    view_location: [f64; 3],
    view_rotation_wxyz: [f64; 4],
    pivot: [f64; 3],
    dx_px: f64,
    dy_px: f64,
    sensitivity: f64,
) -> Option<OrbitStepResult> {
    if !finite3(view_location)
        || !finite4(view_rotation_wxyz)
        || !finite3(pivot)
        || !dx_px.is_finite()
        || !dy_px.is_finite()
        || !sensitivity.is_finite()
        || sensitivity <= 0.0
    {
        return None;
    }
    let q0 = quat_normalize(view_rotation_wxyz)?;
    if dx_px == 0.0 && dy_px == 0.0 {
        return Some(OrbitStepResult {
            view_location,
            view_rotation_wxyz: q0,
        });
    }

    // Standard turntable yaw around world +Z (flip sign when camera is inverted)
    // combined with pitch around camera-local +X.
    let up_world = quat_rotate(q0, [0.0, 1.0, 0.0]);
    let yaw_sign = if up_world[2] < 0.0 { 1.0 } else { -1.0 };
    let yaw = yaw_sign * dx_px * sensitivity;
    let pitch = dy_px * sensitivity;

    let q_yaw = quat_from_axis_angle([0.0, 0.0, 1.0], yaw);
    let q_pitch = quat_from_axis_angle([1.0, 0.0, 0.0], pitch);
    let q1 = quat_normalize(quat_mul(quat_mul(q_yaw, q0), q_pitch))?;

    // World-space rigid rotation delta `R` satisfying `R * q0 = q1`.
    let r = quat_mul(q1, quat_conj(q0));
    let offset = [
        view_location[0] - pivot[0],
        view_location[1] - pivot[1],
        view_location[2] - pivot[2],
    ];
    let rotated = quat_rotate(r, offset);
    let l1 = [
        pivot[0] + rotated[0],
        pivot[1] + rotated[1],
        pivot[2] + rotated[2],
    ];
    if !finite3(l1) {
        return None;
    }

    Some(OrbitStepResult {
        view_location: l1,
        view_rotation_wxyz: q1,
    })
}
