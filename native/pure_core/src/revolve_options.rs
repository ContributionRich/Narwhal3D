//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure option validation and angle resolution for `Revolve`.
//!
//! `OURS:` Policy choices for `status: needs-info` (#52):
//! - `Output` accepts `"Surface"` (default, exact OCCT surface/solid via
//!   `make_revolve`) and refuses `"SubD"` explicitly by name because SubD
//!   geometry creation is not implemented yet.
//! - `SplitAtTangents` defaults to `false` (matching `ExtrudeCrv` / `ExtrudeSrf`)
//!   and is supported for `Output=Surface`: `false` merges tangent-continuous
//!   polycurve joins into one exact NURBS profile surface (no edge at tangent
//!   joins), while `true` keeps each segment separate so tangent joins become
//!   joined edges with analytic surfaces. Non-tangent (kinked) joins always
//!   keep an edge in both modes.
//!   `OURS:` a tangent join is a polycurve segment join whose outgoing and
//!   incoming unit tangents agree within the document angle tolerance.
//! - `Deformable` defaults to `false` (exact surface of revolution) and refuses
//!   `true` explicitly by name rather than silently building an unparameterized
//!   approximation.
//! - `FullCircle` sets the revolution angle to `360.0` degrees (using `0.0`
//!   when no start angle has been supplied yet, or preserving an already
//!   entered start angle).

use crate::{checked_slice, raw_span_is_valid};
use std::mem::{size_of, MaybeUninit};

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_BAD_ANGLE: i32 = 2;
const ERR_INVALID: i32 = -1;

const OPT_OK: i32 = 0;
const OPT_REFUSE_OUTPUT_SUBD: i32 = 1;
const OPT_REFUSE_SPLIT_AT_TANGENTS: i32 = 2;
const OPT_REFUSE_DEFORMABLE: i32 = 3;
const OPT_INVALID_OUTPUT_MODE: i32 = 4;

const MAX_OUTPUT_MODE_LEN: usize = 4096;
const MAX_OUT_ANGLES_CAP: usize = 1024;
const MAX_REVOLVE_JOINS: usize = 20_000;
const REQUIRED_ANGLE_COUNT: usize = 3;
const MIN_TANGENT_NORM: f64 = 1e-12;

/// Tangent-join planning errors for `Revolve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevolveTangentError {
    InvalidAngleTolerance,
}

/// Supported/refused option policy errors for `Revolve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevolveOptionError {
    OutputSubDUnsupported,
    SplitAtTangentsUnsupported,
    DeformableUnsupported,
    InvalidOutputMode,
}

/// Angle normalization and range errors for `Revolve`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevolveAngleError {
    InvalidStartAngle,
    InvalidRevolutionAngle,
    AngleOverflow,
}

/// Normalized `(start_deg, end_deg, revolution_deg)` tuple for `make_revolve`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RevolveAngles {
    pub start_deg: f64,
    pub end_deg: f64,
    pub revolution_deg: f64,
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Validate `Revolve` `Output`, `SplitAtTangents`, and `Deformable` options.
pub fn validate_revolve_options(
    output_mode: &str,
    _split_at_tangents: bool,
    deformable: bool,
) -> Result<(), RevolveOptionError> {
    match output_mode {
        "Surface" => {}
        "SubD" => return Err(RevolveOptionError::OutputSubDUnsupported),
        _ => return Err(RevolveOptionError::InvalidOutputMode),
    }
    if deformable {
        return Err(RevolveOptionError::DeformableUnsupported);
    }
    Ok(())
}

/// Classify whether two adjacent polycurve segment tangents meet tangentially
/// (G1 continuous) within `angle_tol_rad`.
///
/// `OURS:` Degenerate (near-zero) or non-finite tangents, or invalid negative /
/// non-finite tolerances, are conservatively classified as non-tangent (kinks)
/// so they are never merged.
pub fn is_tangent_join(t_prev: [f64; 3], t_next: [f64; 3], angle_tol_rad: f64) -> bool {
    if !angle_tol_rad.is_finite() || angle_tol_rad < 0.0 {
        return false;
    }
    if !t_prev.iter().all(|v| v.is_finite()) || !t_next.iter().all(|v| v.is_finite()) {
        return false;
    }
    let n0 = (t_prev[0] * t_prev[0] + t_prev[1] * t_prev[1] + t_prev[2] * t_prev[2]).sqrt();
    let n1 = (t_next[0] * t_next[0] + t_next[1] * t_next[1] + t_next[2] * t_next[2]).sqrt();
    if n0 <= MIN_TANGENT_NORM || n1 <= MIN_TANGENT_NORM {
        return false;
    }
    let u = [t_prev[0] / n0, t_prev[1] / n0, t_prev[2] / n0];
    let v = [t_next[0] / n1, t_next[1] / n1, t_next[2] / n1];
    let cx = u[1] * v[2] - u[2] * v[1];
    let cy = u[2] * v[0] - u[0] * v[2];
    let cz = u[0] * v[1] - u[1] * v[0];
    let cross_norm = (cx * cx + cy * cy + cz * cz).sqrt();
    let dot = u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let angle = cross_norm.datan2(dot);
    angle <= angle_tol_rad
}

/// Decide for each polycurve segment join whether the two adjacent segments
/// should be merged into one exact NURBS profile curve (`true`) or kept as
/// separate edges (`false`).
///
/// - When `split_at_tangents == true`: every join returns `false` so tangent
///   joins become joined edges and segments keep their analytic types.
/// - When `split_at_tangents == false`: tangent joins return `true` (merge into
///   one surface with no edge at the tangent join) and kinked joins return
///   `false` (keep an edge at the kink).
pub fn plan_revolve_tangent_merges(
    join_tangents: &[([f64; 3], [f64; 3])],
    angle_tol_rad: f64,
    split_at_tangents: bool,
) -> Result<Vec<bool>, RevolveTangentError> {
    if !angle_tol_rad.is_finite() || !(0.0..=std::f64::consts::PI).contains(&angle_tol_rad) {
        return Err(RevolveTangentError::InvalidAngleTolerance);
    }
    if split_at_tangents {
        return Ok(vec![false; join_tangents.len()]);
    }
    Ok(join_tangents
        .iter()
        .map(|&(t_prev, t_next)| is_tangent_join(t_prev, t_next, angle_tol_rad))
        .collect())
}

/// Keep an edge at every merge-planned join that lies ON the revolve axis.
///
/// A profile joint on the axis becomes a pole of the revolved surface. Merging the
/// two segments there puts that singularity INSIDE one face, which OCCT refuses
/// ("the OCCT operation failed", BH-0010, MEASURED); revolved per segment, each
/// face ends at the pole as a degenerate edge, which it accepts. Returns `None`
/// for a degenerate axis or non-finite input.
pub fn clear_revolve_pole_merges(
    merge: &mut [bool],
    join_points: &[[f64; 3]],
    axis_p1: [f64; 3],
    axis_p2: [f64; 3],
    tolerance: f64,
) -> Option<()> {
    if merge.len() != join_points.len() || !tolerance.is_finite() || tolerance < 0.0 {
        return None;
    }
    let d = [
        axis_p2[0] - axis_p1[0],
        axis_p2[1] - axis_p1[1],
        axis_p2[2] - axis_p1[2],
    ];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !len.is_finite() || len <= MIN_TANGENT_NORM || !axis_p1.iter().all(|v| v.is_finite()) {
        return None;
    }
    let u = [d[0] / len, d[1] / len, d[2] / len];
    for (flag, p) in merge.iter_mut().zip(join_points) {
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        let w = [p[0] - axis_p1[0], p[1] - axis_p1[1], p[2] - axis_p1[2]];
        let c = [
            w[1] * u[2] - w[2] * u[1],
            w[2] * u[0] - w[0] * u[2],
            w[0] * u[1] - w[1] * u[0],
        ];
        if (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt() <= tolerance {
            *flag = false;
        }
    }
    Some(())
}

/// Normalize and validate `Revolve` start, end, and revolution sweep angles.
pub fn resolve_revolve_angles(
    full_circle: bool,
    start_deg: Option<f64>,
    revolution_deg: Option<f64>,
) -> Result<RevolveAngles, RevolveAngleError> {
    let start = match start_deg {
        Some(value) => {
            if !value.is_finite() {
                return Err(RevolveAngleError::InvalidStartAngle);
            }
            value
        }
        None => 0.0,
    };
    let revolution = if full_circle {
        360.0
    } else {
        let value = revolution_deg.unwrap_or(360.0);
        if !value.is_finite() || value == 0.0 || value.abs() > 360.0 {
            return Err(RevolveAngleError::InvalidRevolutionAngle);
        }
        value
    };
    let end = start + revolution;
    if !end.is_finite() {
        return Err(RevolveAngleError::AngleOverflow);
    }
    Ok(RevolveAngles {
        start_deg: start,
        end_deg: end,
        revolution_deg: revolution,
    })
}

/// Return the ABI version for the `Revolve` options/angle C exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_revolve_options_abi() -> u32 {
    1
}

/// Validate `Revolve` options across the C ABI.
///
/// Returns:
/// - `0`: accepted (`Output=Surface`, `SplitAtTangents=No|Yes`, `Deformable=No`)
/// - `1`: `Output=SubD` is unsupported
/// - `2`: reserved (`SplitAtTangents` was previously refused here)
/// - `3`: `Deformable=Yes` is unsupported
/// - `4`: unrecognized `Output` mode
/// - `-1`: malformed ABI input (null/misaligned/oversized/non-UTF-8 or flag > 1)
///
/// # Safety
/// For non-zero `output_len`, `output_ptr` must reference `output_len`
/// readable UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_validate_option(
    output_ptr: *const u8,
    output_len: usize,
    split_at_tangents: u8,
    deformable: u8,
) -> i32 {
    if output_len > MAX_OUTPUT_MODE_LEN || split_at_tangents > 1 || deformable > 1 {
        return ERR_INVALID;
    }
    let Some(bytes) = (unsafe { checked_slice(output_ptr, output_len) }) else {
        return ERR_INVALID;
    };
    let Ok(output_mode) = std::str::from_utf8(bytes) else {
        return ERR_INVALID;
    };
    match validate_revolve_options(output_mode, split_at_tangents != 0, deformable != 0) {
        Ok(()) => OPT_OK,
        Err(RevolveOptionError::OutputSubDUnsupported) => OPT_REFUSE_OUTPUT_SUBD,
        Err(RevolveOptionError::SplitAtTangentsUnsupported) => OPT_REFUSE_SPLIT_AT_TANGENTS,
        Err(RevolveOptionError::DeformableUnsupported) => OPT_REFUSE_DEFORMABLE,
        Err(RevolveOptionError::InvalidOutputMode) => OPT_INVALID_OUTPUT_MODE,
    }
}

/// Resolve `[start_deg, end_deg, revolution_deg]` across the C ABI.
///
/// Returns:
/// - `0`: success; `*out_len` is `3` and `out_angles[0..3]` receives
///   `[start_deg, end_deg, revolution_deg]`.
/// - `1`: `out_capacity < 3`; `*out_len` receives `3` and `out_angles` is untouched.
/// - `2`: invalid start/revolution angle; neither `out_angles` nor `out_len` is written.
/// - `-1`: malformed ABI input (null/misaligned/overlapping buffers or flag > 1);
///   neither `out_angles` nor `out_len` is written.
///
/// # Safety
/// `out_len` must reference one writable `usize`, `out_angles` must reference
/// `out_capacity` writable `f64` slots (or be null when `out_capacity == 0`), and
/// `out_angles` and `out_len` must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_resolve_angles(
    full_circle: u8,
    has_start: u8,
    start_deg: f64,
    has_rev: u8,
    rev_deg: f64,
    out_angles: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if full_circle > 1 || has_start > 1 || has_rev > 1 || out_capacity > MAX_OUT_ANGLES_CAP {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_angles.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_angles.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) {
        return ERR_INVALID;
    }

    let resolved = match resolve_revolve_angles(
        full_circle != 0,
        (has_start != 0).then_some(start_deg),
        (has_rev != 0).then_some(rev_deg),
    ) {
        Ok(angles) => angles,
        Err(_) => return ERR_BAD_ANGLE,
    };

    unsafe {
        out_len.write(REQUIRED_ANGLE_COUNT);
    }
    if out_capacity < REQUIRED_ANGLE_COUNT {
        return ERR_SHORT;
    }

    let values = [
        resolved.start_deg,
        resolved.end_deg,
        resolved.revolution_deg,
    ];
    for (idx, value) in values.iter().enumerate() {
        unsafe {
            out_angles.add(idx).write(*value);
        }
    }
    OK
}

/// Plan polycurve tangent-join merges for `Revolve` across the C ABI.
///
/// `tangents` holds `join_count * 6` `f64` values: for each join `j`,
/// `[t_prev_x, t_prev_y, t_prev_z, t_next_x, t_next_y, t_next_z]`.
///
/// Returns:
/// - `0`: success; `*out_len` is `join_count` and `out_merge[0..join_count]`
///   receives `1` (merge across join) or `0` (keep separate edge).
/// - `1`: `out_capacity < join_count`; `*out_len` receives `join_count` and
///   `out_merge` is untouched.
/// - `2`: invalid `angle_tol_rad` (non-finite or outside `[0, PI]`); neither
///   `out_merge` nor `out_len` is written.
/// - `-1`: malformed ABI input (null/misaligned/overlapping buffers, flag > 1,
///   or count/capacity > `MAX_REVOLVE_JOINS`); neither `out_merge` nor
///   `out_len` is written.
///
/// # Safety
/// For non-zero `join_count`, `tangents` must reference `join_count * 6`
/// readable `f64` values. `out_len` must reference one writable `usize`,
/// `out_merge` must reference `out_capacity` writable `u8` slots (or be null
/// when `out_capacity == 0`), and `tangents`, `out_merge`, and `out_len` must
/// not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_plan_tangent_merges(
    tangents: *const f64,
    join_count: usize,
    angle_tol_rad: f64,
    split_at_tangents: u8,
    out_merge: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if split_at_tangents > 1 || join_count > MAX_REVOLVE_JOINS || out_capacity > MAX_REVOLVE_JOINS {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_merge.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    let Some(tangent_floats) = join_count.checked_mul(6) else {
        return ERR_INVALID;
    };
    let Some(raw_tangents) = (unsafe { checked_slice(tangents, tangent_floats) }) else {
        return ERR_INVALID;
    };
    if ranges_overlap(
        out_merge.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) || ranges_overlap(
        tangents,
        tangent_floats,
        out_merge.cast_const(),
        out_capacity,
    ) || ranges_overlap(tangents, tangent_floats, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    let mut pairs = Vec::with_capacity(join_count);
    for chunk in raw_tangents.chunks_exact(6) {
        pairs.push((
            [chunk[0], chunk[1], chunk[2]],
            [chunk[3], chunk[4], chunk[5]],
        ));
    }
    let plan = match plan_revolve_tangent_merges(&pairs, angle_tol_rad, split_at_tangents != 0) {
        Ok(flags) => flags,
        Err(RevolveTangentError::InvalidAngleTolerance) => return ERR_BAD_ANGLE,
    };

    unsafe {
        out_len.write(plan.len());
    }
    if out_capacity < plan.len() {
        return ERR_SHORT;
    }
    for (idx, merge) in plan.iter().enumerate() {
        unsafe {
            out_merge.add(idx).write(u8::from(*merge));
        }
    }
    OK
}

/// C ABI wrapper for [`clear_revolve_pole_merges`].
///
/// `join_points` holds `join_count * 3` doubles, `axis` holds 6 (p1 then p2) and
/// `merge_inout` holds `join_count` flags (0/1) that are cleared in place at
/// joins on the axis. Returns `0` on success, `2` for a degenerate axis,
/// non-finite input or a negative tolerance (nothing written), `-1` for
/// malformed buffers or flags (nothing written).
///
/// # Safety
/// The three buffers must be readable for the stated lengths, `merge_inout`
/// writable, and `merge_inout` must not overlap the others.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_revolve_clear_pole_merges(
    join_points: *const f64,
    join_count: usize,
    axis: *const f64,
    tolerance: f64,
    merge_inout: *mut u8,
) -> i32 {
    if join_count > MAX_REVOLVE_JOINS {
        return ERR_INVALID;
    }
    let Some(point_floats) = join_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    let Some(raw_points) = (unsafe { checked_slice(join_points, point_floats) }) else {
        return ERR_INVALID;
    };
    let Some(raw_axis) = (unsafe { checked_slice(axis, 6) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(merge_inout.cast_const(), join_count)
        || ranges_overlap(
            join_points,
            point_floats,
            merge_inout.cast_const(),
            join_count,
        )
        || ranges_overlap(axis, 6, merge_inout.cast_const(), join_count)
    {
        return ERR_INVALID;
    }
    let Some(raw_flags) = (unsafe { checked_slice(merge_inout.cast_const(), join_count) }) else {
        return ERR_INVALID;
    };
    if raw_flags.iter().any(|&f| f > 1) {
        return ERR_INVALID;
    }
    let mut flags: Vec<bool> = raw_flags.iter().map(|&f| f == 1).collect();
    let points: Vec<[f64; 3]> = raw_points
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let p1 = [raw_axis[0], raw_axis[1], raw_axis[2]];
    let p2 = [raw_axis[3], raw_axis[4], raw_axis[5]];
    if clear_revolve_pole_merges(&mut flags, &points, p1, p2, tolerance).is_none() {
        return ERR_BAD_ANGLE;
    }
    for (idx, flag) in flags.iter().enumerate() {
        unsafe {
            merge_inout.add(idx).write(u8::from(*flag));
        }
    }
    OK
}

// Allow direct uninitialized-buffer verification via `MaybeUninit`.
#[allow(dead_code)]
fn _maybe_uninit_marker(_: MaybeUninit<f64>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;

    #[test]
    fn validate_options_accepts_surface_defaults_and_refuses_unsupported() {
        assert_eq!(validate_revolve_options("Surface", false, false), Ok(()));
        assert_eq!(validate_revolve_options("Surface", true, false), Ok(()));
        assert_eq!(
            validate_revolve_options("SubD", false, false),
            Err(RevolveOptionError::OutputSubDUnsupported)
        );
        assert_eq!(
            validate_revolve_options("SubD", true, false),
            Err(RevolveOptionError::OutputSubDUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Surface", false, true),
            Err(RevolveOptionError::DeformableUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Surface", true, true),
            Err(RevolveOptionError::DeformableUnsupported)
        );
        assert_eq!(
            validate_revolve_options("Mesh", false, false),
            Err(RevolveOptionError::InvalidOutputMode)
        );
    }

    #[test]
    fn classify_tangent_joins_respects_tolerance_kinks_cusps_and_degenerate_inputs() {
        let tol = 1.0_f64.to_radians();
        // Exact tangent (line +Z to quarter arc +Z at (5,0,4)).
        assert!(is_tangent_join([0.0, 0.0, 1.0], [0.0, 0.0, 4.0], tol));
        // Within tolerance (0.5 deg < 1 deg).
        let half_deg = 0.5_f64.to_radians();
        assert!(is_tangent_join(
            [0.0, 0.0, 1.0],
            [half_deg.dsin(), 0.0, half_deg.dcos()],
            tol
        ));
        // Outside tolerance (2 deg > 1 deg).
        let two_deg = 2.0_f64.to_radians();
        assert!(!is_tangent_join(
            [0.0, 0.0, 1.0],
            [two_deg.dsin(), 0.0, two_deg.dcos()],
            tol
        ));
        // 90-degree kink.
        assert!(!is_tangent_join([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], tol));
        // 180-degree reversal (cusp) is NOT tangent.
        assert!(!is_tangent_join([0.0, 0.0, 1.0], [0.0, 0.0, -1.0], tol));
        // Zero / degenerate / non-finite tangents never merge.
        assert!(!is_tangent_join([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], tol));
        assert!(!is_tangent_join([f64::NAN, 0.0, 1.0], [0.0, 0.0, 1.0], tol));
        assert!(!is_tangent_join([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], -0.1));
    }

    #[test]
    fn clear_pole_merges_keeps_an_edge_only_at_joins_on_the_axis() {
        // Axis = world Y through the origin; join 0 on it, join 1 off it.
        let mut merge = vec![true, true];
        let pts = [[0.0, 1.0, 0.0], [-2.0, 1.0, 0.0]];
        clear_revolve_pole_merges(&mut merge, &pts, [0.0; 3], [0.0, 1.0, 0.0], 1e-7).unwrap();
        assert_eq!(merge, vec![false, true]);
        let mut kept = vec![false, true];
        clear_revolve_pole_merges(&mut kept, &pts, [5.0, 0.0, 0.0], [5.0, 1.0, 0.0], 1e-7).unwrap();
        assert_eq!(kept, vec![false, true]);
        assert!(clear_revolve_pole_merges(&mut merge, &pts, [0.0; 3], [0.0; 3], 1e-7).is_none());
        assert!(
            clear_revolve_pole_merges(&mut merge, &pts[..1], [0.0; 3], [0.0, 1.0, 0.0], 1e-7)
                .is_none()
        );
        let mut flags = [1u8, 1u8];
        let flat = [0.0, 1.0, 0.0, -2.0, 1.0, 0.0];
        let axis = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let rc = unsafe {
            narwhal_pure_core_revolve_clear_pole_merges(
                flat.as_ptr(),
                2,
                axis.as_ptr(),
                1e-7,
                flags.as_mut_ptr(),
            )
        };
        assert_eq!((rc, flags), (OK, [0, 1]));
        let mut bad = [2u8, 1u8];
        let rc = unsafe {
            narwhal_pure_core_revolve_clear_pole_merges(
                flat.as_ptr(),
                2,
                axis.as_ptr(),
                1e-7,
                bad.as_mut_ptr(),
            )
        };
        assert_eq!((rc, bad), (ERR_INVALID, [2, 1]));
    }

    #[test]
    fn plan_tangent_merges_distinguishes_split_yes_vs_no_and_kinks() {
        let tol = 1.0_f64.to_radians();
        let joins = [
            ([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]), // tangent join
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]), // 90 deg kink
            ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), // tangent join
        ];
        // SplitAtTangents=No merges tangent joins and preserves kinks.
        assert_eq!(
            plan_revolve_tangent_merges(&joins, tol, false),
            Ok(vec![true, false, true])
        );
        // SplitAtTangents=Yes keeps every segment separate.
        assert_eq!(
            plan_revolve_tangent_merges(&joins, tol, true),
            Ok(vec![false, false, false])
        );
        // Invalid tolerance is refused.
        assert_eq!(
            plan_revolve_tangent_merges(&joins, -0.01, false),
            Err(RevolveTangentError::InvalidAngleTolerance)
        );
        assert_eq!(
            plan_revolve_tangent_merges(&joins, f64::NAN, false),
            Err(RevolveTangentError::InvalidAngleTolerance)
        );
        assert_eq!(
            plan_revolve_tangent_merges(&joins, 4.0, false),
            Err(RevolveTangentError::InvalidAngleTolerance)
        );
        // Ported from spike/test_revolve_options.py: infinite tolerance and a
        // 180-degree cusp, which must never merge.
        assert_eq!(
            plan_revolve_tangent_merges(&joins, f64::INFINITY, false),
            Err(RevolveTangentError::InvalidAngleTolerance)
        );
        assert_eq!(
            plan_revolve_tangent_merges(&[([0.0, 0.0, 1.0], [0.0, 0.0, -1.0])], tol, false),
            Ok(vec![false])
        );
    }

    #[test]
    fn resolve_angles_handles_defaults_full_circle_and_bounds() {
        assert_eq!(
            resolve_revolve_angles(false, None, None),
            Ok(RevolveAngles {
                start_deg: 0.0,
                end_deg: 360.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(true, None, None),
            Ok(RevolveAngles {
                start_deg: 0.0,
                end_deg: 360.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(true, Some(45.0), Some(90.0)),
            Ok(RevolveAngles {
                start_deg: 45.0,
                end_deg: 405.0,
                revolution_deg: 360.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(90.0), Some(-120.0)),
            Ok(RevolveAngles {
                start_deg: 90.0,
                end_deg: -30.0,
                revolution_deg: -120.0,
            })
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(0.0)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(-0.0)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(360.1)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(-360.1)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(f64::NAN), Some(90.0)),
            Err(RevolveAngleError::InvalidStartAngle)
        );
        assert_eq!(
            resolve_revolve_angles(false, Some(0.0), Some(f64::INFINITY)),
            Err(RevolveAngleError::InvalidRevolutionAngle)
        );
        // Ported from spike/test_revolve_options.py: -inf revolution, inf start
        // and the 0.001-degree margins on both sides of a full turn.
        for bad in [f64::NEG_INFINITY, f64::NAN, 360.001, -360.001] {
            assert_eq!(
                resolve_revolve_angles(false, Some(0.0), Some(bad)),
                Err(RevolveAngleError::InvalidRevolutionAngle)
            );
        }
        assert_eq!(
            resolve_revolve_angles(false, Some(f64::INFINITY), Some(90.0)),
            Err(RevolveAngleError::InvalidStartAngle)
        );
    }

    #[test]
    fn ffi_validate_option_checks_utf8_flags_and_codes() {
        assert_eq!(narwhal_pure_core_revolve_options_abi(), 1);
        let surface = b"Surface";
        let subd = b"SubD";
        let bad_utf8 = [0xff_u8, 0xfe_u8];

        unsafe {
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 0),
                OPT_OK
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(subd.as_ptr(), subd.len(), 0, 0),
                OPT_REFUSE_OUTPUT_SUBD
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 1, 0),
                OPT_OK
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 1),
                OPT_REFUSE_DEFORMABLE
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(b"Solid".as_ptr(), 5, 0, 0),
                OPT_INVALID_OUTPUT_MODE
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(std::ptr::null(), 1, 0, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(bad_utf8.as_ptr(), bad_utf8.len(), 0, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 2, 0),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_revolve_validate_option(surface.as_ptr(), surface.len(), 0, 2),
                ERR_INVALID
            );
        }
    }

    #[test]
    fn ffi_resolve_angles_handles_maybe_uninit_short_ok_and_errors() {
        let mut out = MaybeUninit::<[f64; 3]>::uninit();
        let mut out_len = MaybeUninit::<usize>::uninit();

        let rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                1,
                1,
                30.0,
                0,
                0.0,
                out.as_mut_ptr().cast::<f64>(),
                3,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { out.assume_init() }, [30.0, 390.0, 360.0]);

        // ERR_SHORT writes needed length without writing into the short uninitialized buffer.
        let mut short_out = [MaybeUninit::<f64>::uninit(); 2];
        let mut short_len = MaybeUninit::<usize>::uninit();
        let short_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                1,
                15.0,
                1,
                90.0,
                short_out.as_mut_ptr().cast::<f64>(),
                2,
                short_len.as_mut_ptr(),
            )
        };
        assert_eq!(short_rc, ERR_SHORT);
        assert_eq!(unsafe { short_len.assume_init() }, 3);

        // Zero-capacity size query with null output pointer.
        let mut query_len = MaybeUninit::<usize>::uninit();
        let query_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                0,
                0.0,
                std::ptr::null_mut(),
                0,
                query_len.as_mut_ptr(),
            )
        };
        assert_eq!(query_rc, ERR_SHORT);
        assert_eq!(unsafe { query_len.assume_init() }, 3);

        // ERR_BAD_ANGLE leaves outputs untouched.
        let mut untouched = [42.0_f64; 3];
        let mut untouched_len = 99_usize;
        let bad_angle_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                1,
                0.0,
                untouched.as_mut_ptr(),
                3,
                &mut untouched_len,
            )
        };
        assert_eq!(bad_angle_rc, ERR_BAD_ANGLE);
        assert_eq!(untouched, [42.0_f64; 3]);
        assert_eq!(untouched_len, 99);

        // Overlapping buffers and bad flags return ERR_INVALID without writing.
        let mut shared = [0_usize; 4];
        let overlap_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                0,
                0,
                0.0,
                0,
                0.0,
                shared.as_mut_ptr().cast::<f64>(),
                1,
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_rc, ERR_INVALID);
        assert_eq!(shared, [0_usize; 4]);

        let mut ok_len = 77_usize;
        let bad_flag_rc = unsafe {
            narwhal_pure_core_revolve_resolve_angles(
                2,
                0,
                0.0,
                0,
                0.0,
                untouched.as_mut_ptr(),
                3,
                &mut ok_len,
            )
        };
        assert_eq!(bad_flag_rc, ERR_INVALID);
        assert_eq!(ok_len, 77);
    }

    #[test]
    fn ffi_plan_tangent_merges_handles_ok_short_zero_and_errors() {
        let tol = 1.0_f64.to_radians();
        let tangents: [f64; 12] = [
            0.0, 0.0, 1.0, 0.0, 0.0, 1.0, // tangent
            0.0, 0.0, 1.0, 1.0, 0.0, 0.0, // kink
        ];
        let mut out = [9_u8; 2];
        let mut out_len = 99_usize;
        let rc = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                tangents.as_ptr(),
                2,
                tol,
                0,
                out.as_mut_ptr(),
                2,
                &mut out_len,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_len, 2);
        assert_eq!(out, [1, 0]);

        let rc_yes = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                tangents.as_ptr(),
                2,
                tol,
                1,
                out.as_mut_ptr(),
                2,
                &mut out_len,
            )
        };
        assert_eq!(rc_yes, OK);
        assert_eq!(out_len, 2);
        assert_eq!(out, [0, 0]);

        // Zero joins succeeds with null pointers.
        let mut zero_len = 77_usize;
        let rc_zero = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                std::ptr::null(),
                0,
                tol,
                0,
                std::ptr::null_mut(),
                0,
                &mut zero_len,
            )
        };
        assert_eq!(rc_zero, OK);
        assert_eq!(zero_len, 0);

        // Short buffer returns ERR_SHORT and writes required length without touching out.
        let mut short_out = [55_u8; 1];
        let mut short_len = 99_usize;
        let rc_short = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                tangents.as_ptr(),
                2,
                tol,
                0,
                short_out.as_mut_ptr(),
                1,
                &mut short_len,
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(short_len, 2);
        assert_eq!(short_out, [55]);

        // Invalid tolerance returns ERR_BAD_ANGLE without touching outputs.
        let mut untouched = [44_u8; 2];
        let mut untouched_len = 88_usize;
        let rc_bad = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                tangents.as_ptr(),
                2,
                -1.0,
                0,
                untouched.as_mut_ptr(),
                2,
                &mut untouched_len,
            )
        };
        assert_eq!(rc_bad, ERR_BAD_ANGLE);
        assert_eq!(untouched, [44, 44]);
        assert_eq!(untouched_len, 88);

        // Invalid flag returns ERR_INVALID without touching outputs.
        let rc_flag = unsafe {
            narwhal_pure_core_revolve_plan_tangent_merges(
                tangents.as_ptr(),
                2,
                tol,
                2,
                untouched.as_mut_ptr(),
                2,
                &mut untouched_len,
            )
        };
        assert_eq!(rc_flag, ERR_INVALID);
        assert_eq!(untouched, [44, 44]);
        assert_eq!(untouched_len, 88);
    }

    fn eval_rational_bspline(
        degree: usize,
        poles: &[[f64; 3]],
        weights: &[f64],
        knots: &[f64],
        u: f64,
    ) -> [f64; 3] {
        // Exact Cox-de Boor evaluation in homogeneous coordinates (x*w, y*w, z*w, w).
        let n = poles.len();
        assert_eq!(weights.len(), n);
        assert_eq!(knots.len(), n + degree + 1);
        let u_max = knots[n];
        let span = if u >= u_max {
            n - 1
        } else {
            let mut s = degree;
            while s + 1 < n && u >= knots[s + 1] {
                s += 1;
            }
            s
        };
        let mut d = Vec::with_capacity(degree + 1);
        for j in 0..=degree {
            let idx = span - degree + j;
            let w = weights[idx];
            d.push([poles[idx][0] * w, poles[idx][1] * w, poles[idx][2] * w, w]);
        }
        for r in 1..=degree {
            for j in (r..=degree).rev() {
                let i = span - degree + j;
                let denom = knots[i + degree + 1 - r] - knots[i];
                let alpha = if denom.abs() > 0.0 {
                    (u - knots[i]) / denom
                } else {
                    0.0
                };
                let prev = d[j - 1];
                for (c, value) in d[j].iter_mut().enumerate() {
                    *value = (1.0 - alpha) * prev[c] + alpha * *value;
                }
            }
        }
        let h = d[degree];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    }

    #[test]
    fn merged_rational_nurbs_profile_matches_line_and_quarter_arc_exactly() {
        // Tangent fixture (#344): line (5,0,0)->(5,0,4) joined G1 at (5,0,4) to
        // quarter arc center (4,0,4), radius 1, from (5,0,4) to (4,0,5).
        let tol = 1.0_f64.to_radians();
        assert_eq!(
            plan_revolve_tangent_merges(&[([0.0, 0.0, 1.0], [0.0, 0.0, 1.0])], tol, false),
            Ok(vec![true])
        );
        assert_eq!(
            plan_revolve_tangent_merges(&[([0.0, 0.0, 1.0], [0.0, 0.0, 1.0])], tol, true),
            Ok(vec![false])
        );

        let u_join = 4.0_f64;
        let u_end = 4.0_f64 + std::f64::consts::FRAC_PI_2;
        let poles = [
            [5.0, 0.0, 0.0],
            [5.0, 0.0, 2.0],
            [5.0, 0.0, 4.0],
            [5.0, 0.0, 5.0],
            [4.0, 0.0, 5.0],
        ];
        let weights = [1.0, 1.0, 1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0];
        let knots = [0.0, 0.0, 0.0, u_join, u_join, u_end, u_end, u_end];

        // Sample 65 points along the line span [0, 4], including both endpoints.
        for k in 0..=64 {
            let u = u_join * (k as f64) / 64.0;
            let p = eval_rational_bspline(2, &poles, &weights, &knots, u);
            let err = ((p[0] - 5.0).dpowi(2) + p[1].dpowi(2) + (p[2] - u).dpowi(2)).sqrt();
            assert!(
                err < 1e-12,
                "line span mismatch at u={u}: p={p:?}, err={err:e}"
            );
        }

        // Exact tangent join point (5, 0, 4).
        let p_join = eval_rational_bspline(2, &poles, &weights, &knots, u_join);
        assert!((p_join[0] - 5.0).abs() < 1e-12);
        assert!(p_join[1].abs() < 1e-12);
        assert!((p_join[2] - 4.0).abs() < 1e-12);

        // One-sided unit tangents at the join agree with +Z and are G1 continuous.
        let eps = 1e-7;
        let p_left = eval_rational_bspline(2, &poles, &weights, &knots, u_join - eps);
        let p_right = eval_rational_bspline(2, &poles, &weights, &knots, u_join + eps);
        let t_left = [
            p_join[0] - p_left[0],
            p_join[1] - p_left[1],
            p_join[2] - p_left[2],
        ];
        let t_right = [
            p_right[0] - p_join[0],
            p_right[1] - p_join[1],
            p_right[2] - p_join[2],
        ];
        assert!(is_tangent_join(t_left, t_right, 1e-6));

        // Sample 65 points along the quarter-arc span [4, 4 + pi/2], including endpoints.
        for k in 0..=64 {
            let frac = (k as f64) / 64.0;
            let u = u_join + (u_end - u_join) * frac;
            let p = eval_rational_bspline(2, &poles, &weights, &knots, u);
            let radial_err = ((p[0] - 4.0).dhypot(p[2] - 4.0) - 1.0).abs();
            assert!(
                radial_err < 1e-12 && p[1].abs() < 1e-12,
                "arc span mismatch at u={u}: p={p:?}, radial_err={radial_err:e}"
            );
            assert!(p[0] >= 4.0 - 1e-12 && p[0] <= 5.0 + 1e-12);
            assert!(p[2] >= 4.0 - 1e-12 && p[2] <= 5.0 + 1e-12);
        }

        // Exact final endpoint (4, 0, 5).
        let p_end = eval_rational_bspline(2, &poles, &weights, &knots, u_end);
        assert!((p_end[0] - 4.0).abs() < 1e-12);
        assert!(p_end[1].abs() < 1e-12);
        assert!((p_end[2] - 5.0).abs() < 1e-12);
    }
}
