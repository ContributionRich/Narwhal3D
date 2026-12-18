//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Executable transform specification and independent test vectors for `ArrayPolar`
//! partial-fill, item-count/end-angle, rotation (`Rotate=Yes/No`), negative/zero/360-degree,
//! and CPlane-axis semantics.
//!
//! See `docs/ARRAYPOLAR_PARTIAL_FILL_SPEC.md` for public-source citations and policy boundaries.
//! Deliberate project choices where public reference documentation is silent or uses an
//! application tolerance are marked `OURS:`.
//!
//! Production C ABI exports (`narwhal_pure_core_array_polar_step_angle_deg_v1` and
//! `narwhal_pure_core_array_polar_compute_steps_v1`) expose `step_angle_deg` and
//! `compute_polar_steps` for `ArrayPolarCmd` partial-fill activation (#465). Unproven options
//! (`StepAngle`, `ZOffset`, `Rotate=No`) remain unactivated in `narwhal3d/commands.py`.
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

/// C ABI status: success.
pub const ARRAY_POLAR_OK: i32 = 0;
/// C ABI status: invalid pointer, overlap, alignment, rotate flag, non-finite input, or degenerate axis.
pub const ARRAY_POLAR_ERR_INVALID_ARG: i32 = -1;
/// C ABI status: `count < 2`.
pub const ARRAY_POLAR_ERR_INVALID_COUNT: i32 = -2;
/// C ABI status: `|fill_deg| <= ZERO_ANGLE_TOL_DEG`.
pub const ARRAY_POLAR_ERR_ZERO_FILL: i32 = -3;
/// C ABI status: caller output capacity is smaller than `count`.
pub const ARRAY_POLAR_ERR_CAPACITY: i32 = -4;
/// Practical upper bound on polar array item count across the C ABI to prevent OOM.
pub const MAX_POLAR_ITEMS: usize = 1_000_000;

/// Canonical full-circle fill span in degrees.
pub const FULL_CIRCLE_DEG: f64 = 360.0;

/// OURS: tolerance in degrees for recognizing `±360°` full-circle fill, matching the existing
/// `1e-12` threshold in `ArrayPolarCmd` (`narwhal3d/commands.py`).
pub const FULL_CIRCLE_TOL_DEG: f64 = 1.0e-12;

/// OURS: minimum magnitude in degrees below which a fill angle is refused as zero (`0°`).
/// Public help does not specify an exact epsilon for refusing zero-span polar arrays.
pub const ZERO_ANGLE_TOL_DEG: f64 = 1.0e-12;

/// OURS: minimum Euclidean norm below which an axis vector is refused as degenerate.
pub const AXIS_NORM_TOL: f64 = 1.0e-12;

/// OURS: maximum allowed orthogonality drift `|x_unit · y_unit|` when deriving a CPlane axis,
/// matching `narwhal3d/cplane.py`.
pub const CPLANE_ORTHO_TOL: f64 = 1.0e-6;

/// Rotation mode for copies in `ArrayPolar`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RotateMode {
    /// `Rotate=Yes` (default): rotate each copy rigidly about `(center, axis)`.
    Yes,
    /// `Rotate=No`: keep original orientation and translate each copy by orbiting `pivot` about
    /// `(center, axis)`.
    ///
    /// OURS: public help states orientation is preserved without specifying the exact multi-object
    /// or bounding-box pivot rule; callers supply the reference `pivot` explicitly (with
    /// [`aabb_center`] available as the single-fixture default).
    No { pivot: [f64; 3] },
}

/// Validation and refusal errors for [`ArrayPolarSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayPolarError {
    /// `count < 2` (count includes the original object at index `0`).
    InvalidCount,
    /// Any input coordinate or fill angle is `NaN` or `±Inf` (or produces non-finite transforms).
    NonFiniteInput,
    /// Fill angle is zero or within [`ZERO_ANGLE_TOL_DEG`] of zero.
    ZeroFillAngle,
    /// Axis vector has norm `<= AXIS_NORM_TOL`, or CPlane axes are not perpendicular.
    DegenerateAxis,
    /// Fixture point slice is empty.
    EmptyPoints,
}

/// Input parameters for a polar array transform schedule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArrayPolarSpec {
    pub center: [f64; 3],
    pub axis: [f64; 3],
    pub count: usize,
    pub fill_deg: f64,
    pub rotate: RotateMode,
}

/// One item transform in a polar array schedule (`index = 0` is the original at `0°`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolarStep {
    pub index: usize,
    pub angle_deg: f64,
    pub angle_rad: f64,
    /// Row-major 4×4 affine matrix `[row][col]` mapping `[x, y, z, 1]^T`.
    pub matrix: [[f64; 4]; 4],
}

fn v3_finite(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

fn v3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn v3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn v3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn v3_normalize(v: [f64; 3]) -> Result<[f64; 3], ArrayPolarError> {
    if !v3_finite(v) {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    let norm = v3_dot(v, v).sqrt();
    if !norm.is_finite() {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    if norm <= AXIS_NORM_TOL {
        return Err(ArrayPolarError::DegenerateAxis);
    }
    Ok([v[0] / norm, v[1] / norm, v[2] / norm])
}

/// Derive the right-handed CPlane normal `xaxis × yaxis` from CPlane axis vectors.
pub fn cplane_zaxis(xaxis: [f64; 3], yaxis: [f64; 3]) -> Result<[f64; 3], ArrayPolarError> {
    let x = v3_normalize(xaxis)?;
    let y = v3_normalize(yaxis)?;
    if v3_dot(x, y).abs() > CPLANE_ORTHO_TOL {
        return Err(ArrayPolarError::DegenerateAxis);
    }
    v3_normalize(v3_cross(x, y))
}

/// OURS: compute the world axis-aligned bounding-box center `0.5 * (min + max)` as a
/// deterministic default pivot for single-fixture `RotateMode::No`.
pub fn aabb_center(points: &[[f64; 3]]) -> Result<[f64; 3], ArrayPolarError> {
    if points.is_empty() {
        return Err(ArrayPolarError::EmptyPoints);
    }
    let mut min_pt = points[0];
    let mut max_pt = points[0];
    for &p in points {
        if !v3_finite(p) {
            return Err(ArrayPolarError::NonFiniteInput);
        }
        for k in 0..3 {
            if p[k] < min_pt[k] {
                min_pt[k] = p[k];
            }
            if p[k] > max_pt[k] {
                max_pt[k] = p[k];
            }
        }
    }
    let center = [
        0.5 * (min_pt[0] + max_pt[0]),
        0.5 * (min_pt[1] + max_pt[1]),
        0.5 * (min_pt[2] + max_pt[2]),
    ];
    if !v3_finite(center) {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    Ok(center)
}

/// Validate `count` and `fill_deg` and return the signed per-item step angle in degrees.
///
/// - Full circle (`|fill_deg| == 360°` within [`FULL_CIRCLE_TOL_DEG`]): `fill_deg / count`,
///   matching public specification (`RH-61743`, `RH-81869`) so the final item does not overlap
///   the original at `0°`.
/// - All other valid non-zero spans (partial fill `< 360°`, negative non-360°, or multi-turn
///   `> 360°` such as `720°`): `fill_deg / (count - 1)`, placing item `count - 1` inclusively at
///   `fill_deg`.
pub fn step_angle_deg(count: usize, fill_deg: f64) -> Result<f64, ArrayPolarError> {
    if count < 2 {
        return Err(ArrayPolarError::InvalidCount);
    }
    if !fill_deg.is_finite() {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    if fill_deg.abs() <= ZERO_ANGLE_TOL_DEG {
        return Err(ArrayPolarError::ZeroFillAngle);
    }
    let is_full_circle = (fill_deg.abs() - FULL_CIRCLE_DEG).abs() <= FULL_CIRCLE_TOL_DEG;
    let divisor = if is_full_circle { count } else { count - 1 } as f64;
    let step = fill_deg / divisor;
    if !step.is_finite() {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    Ok(step)
}

fn rodrigues_3x3(unit_axis: [f64; 3], angle_rad: f64) -> [[f64; 3]; 3] {
    let [kx, ky, kz] = unit_axis;
    let (s, c) = angle_rad.dsin_cos();
    let t = 1.0 - c;
    [
        [t * kx * kx + c, t * kx * ky - s * kz, t * kx * kz + s * ky],
        [t * kx * ky + s * kz, t * ky * ky + c, t * ky * kz - s * kx],
        [t * kx * kz - s * ky, t * ky * kz + s * kx, t * kz * kz + c],
    ]
}

fn mul_3x3(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [v3_dot(m[0], v), v3_dot(m[1], v), v3_dot(m[2], v)]
}

fn identity_4x4() -> [[f64; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn matrix_finite(m: &[[f64; 4]; 4]) -> bool {
    m.iter().all(|row| row.iter().all(|x| x.is_finite()))
}

/// Compute all `spec.count` polar array step transforms (`index = 0..spec.count`).
pub fn compute_polar_steps(spec: &ArrayPolarSpec) -> Result<Vec<PolarStep>, ArrayPolarError> {
    if !v3_finite(spec.center) {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    if let RotateMode::No { pivot } = spec.rotate {
        if !v3_finite(pivot) {
            return Err(ArrayPolarError::NonFiniteInput);
        }
    }
    let unit_axis = v3_normalize(spec.axis)?;
    let step_deg = step_angle_deg(spec.count, spec.fill_deg)?;

    let mut steps = Vec::with_capacity(spec.count);
    for index in 0..spec.count {
        if index == 0 {
            steps.push(PolarStep {
                index: 0,
                angle_deg: 0.0,
                angle_rad: 0.0,
                matrix: identity_4x4(),
            });
            continue;
        }
        let angle_deg = (index as f64) * step_deg;
        let angle_rad = angle_deg.to_radians();
        if !angle_deg.is_finite() || !angle_rad.is_finite() {
            return Err(ArrayPolarError::NonFiniteInput);
        }
        let rot = rodrigues_3x3(unit_axis, angle_rad);
        let matrix = match spec.rotate {
            RotateMode::Yes => {
                let rc = mul_3x3(&rot, spec.center);
                let tr = v3_sub(spec.center, rc);
                [
                    [rot[0][0], rot[0][1], rot[0][2], tr[0]],
                    [rot[1][0], rot[1][1], rot[1][2], tr[1]],
                    [rot[2][0], rot[2][1], rot[2][2], tr[2]],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            RotateMode::No { pivot } => {
                let offset = v3_sub(pivot, spec.center);
                let rotated_offset = mul_3x3(&rot, offset);
                let tr = v3_sub(rotated_offset, offset);
                [
                    [1.0, 0.0, 0.0, tr[0]],
                    [0.0, 1.0, 0.0, tr[1]],
                    [0.0, 0.0, 1.0, tr[2]],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
        };
        if !matrix_finite(&matrix) {
            return Err(ArrayPolarError::NonFiniteInput);
        }
        steps.push(PolarStep {
            index,
            angle_deg,
            angle_rad,
            matrix,
        });
    }
    Ok(steps)
}

/// Apply a row-major 4×4 affine matrix to a 3D point.
pub fn apply_matrix(matrix: &[[f64; 4]; 4], point: [f64; 3]) -> [f64; 3] {
    [
        matrix[0][0] * point[0] + matrix[0][1] * point[1] + matrix[0][2] * point[2] + matrix[0][3],
        matrix[1][0] * point[0] + matrix[1][1] * point[1] + matrix[1][2] * point[2] + matrix[1][3],
        matrix[2][0] * point[0] + matrix[2][1] * point[1] + matrix[2][2] * point[2] + matrix[2][3],
    ]
}

/// Transform all vertices of a fixture across every step in `spec`.
pub fn transform_fixture(
    spec: &ArrayPolarSpec,
    points: &[[f64; 3]],
) -> Result<Vec<Vec<[f64; 3]>>, ArrayPolarError> {
    if points.is_empty() {
        return Err(ArrayPolarError::EmptyPoints);
    }
    if !points.iter().all(|&p| v3_finite(p)) {
        return Err(ArrayPolarError::NonFiniteInput);
    }
    let steps = compute_polar_steps(spec)?;
    let mut out = Vec::with_capacity(steps.len());
    for step in &steps {
        let transformed: Vec<[f64; 3]> = points
            .iter()
            .map(|&p| apply_matrix(&step.matrix, p))
            .collect();
        if !transformed.iter().all(|&p| v3_finite(p)) {
            return Err(ArrayPolarError::NonFiniteInput);
        }
        out.push(transformed);
    }
    Ok(out)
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

fn map_error(err: ArrayPolarError) -> i32 {
    match err {
        ArrayPolarError::InvalidCount => ARRAY_POLAR_ERR_INVALID_COUNT,
        ArrayPolarError::ZeroFillAngle => ARRAY_POLAR_ERR_ZERO_FILL,
        ArrayPolarError::NonFiniteInput
        | ArrayPolarError::DegenerateAxis
        | ArrayPolarError::EmptyPoints => ARRAY_POLAR_ERR_INVALID_ARG,
    }
}

/// Compute the signed per-item step angle in degrees across the C ABI.
///
/// Returns `ARRAY_POLAR_OK` (`0`) on success, or a negative error code on invalid count,
/// zero fill, non-finite input, or invalid output pointer. `out_step_deg` is untouched on error.
///
/// # Safety
/// `out_step_deg` must reference 1 writable, properly aligned `f64` slot (may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_array_polar_step_angle_deg_v1(
    count: usize,
    fill_deg: f64,
    out_step_deg: *mut f64,
) -> i32 {
    if out_step_deg.is_null() || !raw_span_is_valid(out_step_deg.cast_const(), 1) {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    }
    let step = match step_angle_deg(count, fill_deg) {
        Ok(step) => step,
        Err(err) => return map_error(err),
    };
    unsafe {
        ptr::write(out_step_deg, step);
    }
    ARRAY_POLAR_OK
}

/// Compute all `count` polar array step angles (degrees) and row-major 4×4 affine matrices
/// across the C ABI.
///
/// Two-pass sizing: pass `out_angles_deg = null`, `out_matrices = null`, `out_cap = 0` to
/// validate inputs and receive the required step count in `*out_len`.
///
/// On any error, no output buffer (including `out_len`) is written.
///
/// # Safety
/// - `center` and `axis` must reference 3 initialized `f64` values each.
/// - When `rotate == 0`, `pivot` must reference 3 initialized `f64` values.
/// - `out_len` must reference 1 writable `usize` slot (may be uninitialized).
/// - When `out_cap > 0`, `out_angles_deg` must reference `out_cap` writable `f64` slots and
///   `out_matrices` must reference `out_cap * 16` writable `f64` slots (may be uninitialized).
/// - All output buffers must be pairwise disjoint and disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_array_polar_compute_steps_v1(
    center: *const f64,
    axis: *const f64,
    count: usize,
    fill_deg: f64,
    rotate: u8,
    pivot: *const f64,
    out_angles_deg: *mut f64,
    out_matrices: *mut f64,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if rotate > 1 || center.is_null() || axis.is_null() || out_len.is_null() {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    }
    if !raw_span_is_valid(out_len.cast_const(), 1) {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    }
    let Some(center_slice) = (unsafe { checked_slice(center, 3) }) else {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    };
    let Some(axis_slice) = (unsafe { checked_slice(axis, 3) }) else {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    };
    if ranges_overlap(center, 3, out_len.cast_const(), 1)
        || ranges_overlap(axis, 3, out_len.cast_const(), 1)
    {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    }

    let rotate_mode = if rotate == 1 {
        RotateMode::Yes
    } else {
        if pivot.is_null() {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        }
        let Some(pivot_slice) = (unsafe { checked_slice(pivot, 3) }) else {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        };
        if ranges_overlap(pivot, 3, out_len.cast_const(), 1) {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        }
        RotateMode::No {
            pivot: [pivot_slice[0], pivot_slice[1], pivot_slice[2]],
        }
    };

    let sizing_query = out_cap == 0 && out_angles_deg.is_null() && out_matrices.is_null();
    if !sizing_query && out_cap > 0 {
        if out_angles_deg.is_null() || out_matrices.is_null() {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        }
        let Some(mat_cap) = out_cap.checked_mul(16) else {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        };
        if !raw_span_is_valid(out_angles_deg.cast_const(), out_cap)
            || !raw_span_is_valid(out_matrices.cast_const(), mat_cap)
        {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        }
        if ranges_overlap(
            out_angles_deg.cast_const(),
            out_cap,
            out_matrices.cast_const(),
            mat_cap,
        ) || ranges_overlap(
            out_angles_deg.cast_const(),
            out_cap,
            out_len.cast_const(),
            1,
        ) || ranges_overlap(out_matrices.cast_const(), mat_cap, out_len.cast_const(), 1)
            || ranges_overlap(center, 3, out_angles_deg.cast_const(), out_cap)
            || ranges_overlap(center, 3, out_matrices.cast_const(), mat_cap)
            || ranges_overlap(axis, 3, out_angles_deg.cast_const(), out_cap)
            || ranges_overlap(axis, 3, out_matrices.cast_const(), mat_cap)
            || (rotate == 0
                && (ranges_overlap(pivot, 3, out_angles_deg.cast_const(), out_cap)
                    || ranges_overlap(pivot, 3, out_matrices.cast_const(), mat_cap)))
        {
            return ARRAY_POLAR_ERR_INVALID_ARG;
        }
    }

    if count > MAX_POLAR_ITEMS {
        return ARRAY_POLAR_ERR_INVALID_ARG;
    }

    let spec = ArrayPolarSpec {
        center: [center_slice[0], center_slice[1], center_slice[2]],
        axis: [axis_slice[0], axis_slice[1], axis_slice[2]],
        count,
        fill_deg,
        rotate: rotate_mode,
    };
    let steps = match compute_polar_steps(&spec) {
        Ok(steps) => steps,
        Err(err) => return map_error(err),
    };

    if sizing_query {
        unsafe {
            ptr::write(out_len, steps.len());
        }
        return ARRAY_POLAR_OK;
    }

    if out_cap < steps.len() {
        return ARRAY_POLAR_ERR_CAPACITY;
    }

    unsafe {
        for (i, step) in steps.iter().enumerate() {
            ptr::write(out_angles_deg.add(i), step.angle_deg);
            let mut flat = [0.0_f64; 16];
            for r in 0..4 {
                for c in 0..4 {
                    flat[r * 4 + c] = step.matrix[r][c];
                }
            }
            ptr::copy_nonoverlapping(flat.as_ptr(), out_matrices.add(i * 16), 16);
        }
        ptr::write(out_len, steps.len());
    }
    ARRAY_POLAR_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1.0e-11;

    /// Asymmetric planar L-bracket fixture: AABB `[10, 13] × [0, 2] × [0, 0]`, center `(11.5, 1.0, 0.0)`.
    /// Non-trivial edges `(3, 0, 0)` and `(0, 2, 0)` make `Rotate=Yes` vs `Rotate=No`, angle signs,
    /// and `fill / count` vs `fill / (count - 1)` unambiguously distinguishable.
    const ASYMMETRIC_L: [[f64; 3]; 6] = [
        [10.0, 0.0, 0.0],
        [13.0, 0.0, 0.0],
        [13.0, 1.0, 0.0],
        [11.0, 1.0, 0.0],
        [11.0, 2.0, 0.0],
        [10.0, 2.0, 0.0],
    ];

    fn assert_v3_close(actual: [f64; 3], expected: [f64; 3]) {
        for k in 0..3 {
            assert!(
                (actual[k] - expected[k]).abs() <= EPS,
                "actual={actual:?} expected={expected:?} (axis {k})"
            );
        }
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        let d = v3_sub(a, b);
        v3_dot(d, d).sqrt()
    }

    fn v3_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
    }

    fn det3(m: &[[f64; 4]; 4]) -> f64 {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    #[test]
    fn partial_fill_uses_count_minus_one_and_hits_end_angle_inclusively() {
        // RH-61743 published vector: 5 items, FillAngle = 180 -> 0/45/90/135/180
        let spec_180 = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            count: 5,
            fill_deg: 180.0,
            rotate: RotateMode::Yes,
        };
        let steps_180 = compute_polar_steps(&spec_180).unwrap();
        let angles_180: Vec<f64> = steps_180.iter().map(|s| s.angle_deg).collect();
        assert_eq!(angles_180, vec![0.0, 45.0, 90.0, 135.0, 180.0]);

        // RH-61743 published vector: 5 items, FillAngle = 90 -> 0/22.5/45/67.5/90
        let spec_90 = ArrayPolarSpec {
            fill_deg: 90.0,
            ..spec_180
        };
        let steps_90 = compute_polar_steps(&spec_90).unwrap();
        let angles_90: Vec<f64> = steps_90.iter().map(|s| s.angle_deg).collect();
        assert_eq!(angles_90, vec![0.0, 22.5, 45.0, 67.5, 90.0]);

        // Verify asymmetric fixture at 0°, 90°, 180° under 180° / 3 items
        let spec_3_180 = ArrayPolarSpec {
            count: 3,
            fill_deg: 180.0,
            ..spec_180
        };
        let items = transform_fixture(&spec_3_180, &ASYMMETRIC_L).unwrap();
        assert_eq!(items.len(), 3);
        assert_v3_close(items[0][0], [10.0, 0.0, 0.0]);
        assert_v3_close(items[0][1], [13.0, 0.0, 0.0]);
        assert_v3_close(items[0][5], [10.0, 2.0, 0.0]);
        // 90° CCW around +Z: (x, y) -> (-y, x)
        assert_v3_close(items[1][0], [0.0, 10.0, 0.0]);
        assert_v3_close(items[1][1], [0.0, 13.0, 0.0]);
        assert_v3_close(items[1][5], [-2.0, 10.0, 0.0]);
        // 180° end angle: (x, y) -> (-x, -y)
        assert_v3_close(items[2][0], [-10.0, 0.0, 0.0]);
        assert_v3_close(items[2][1], [-13.0, 0.0, 0.0]);
        assert_v3_close(items[2][5], [-10.0, -2.0, 0.0]);
    }

    #[test]
    fn full_circle_360_and_minus_360_divide_by_count_without_overlap() {
        // +360° with 4 items -> 0/90/180/270 (NOT 0/120/240/360)
        let pos = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            count: 4,
            fill_deg: 360.0,
            rotate: RotateMode::Yes,
        };
        let pos_steps = compute_polar_steps(&pos).unwrap();
        let pos_angles: Vec<f64> = pos_steps.iter().map(|s| s.angle_deg).collect();
        assert_eq!(pos_angles, vec![0.0, 90.0, 180.0, 270.0]);

        let pos_items = transform_fixture(&pos, &ASYMMETRIC_L).unwrap();
        assert_v3_close(pos_items[3][0], [0.0, -10.0, 0.0]);
        assert_v3_close(pos_items[3][1], [0.0, -13.0, 0.0]);

        // RH-81869: -360° with 6 items -> 0/-60/-120/-180/-240/-300 (no overlap at -360°)
        let neg = ArrayPolarSpec {
            count: 6,
            fill_deg: -360.0,
            ..pos
        };
        let neg_steps = compute_polar_steps(&neg).unwrap();
        let neg_angles: Vec<f64> = neg_steps.iter().map(|s| s.angle_deg).collect();
        assert_eq!(neg_angles, vec![0.0, -60.0, -120.0, -180.0, -240.0, -300.0]);
        let neg_items = transform_fixture(&neg, &ASYMMETRIC_L).unwrap();
        // Last item at -300° == +60°; must not coincide with item 0.
        assert!(dist(neg_items[5][0], neg_items[0][0]) > 1.0);
        let c60 = 0.5;
        let s60 = 3.0_f64.sqrt() * 0.5;
        assert_v3_close(neg_items[5][0], [10.0 * c60, 10.0 * s60, 0.0]);
    }

    #[test]
    fn adjacent_to_360_and_multi_turn_720_use_count_minus_one() {
        for (fill_deg, expected_last) in [(359.0, 359.0), (361.0, 361.0), (720.0, 720.0)] {
            let spec = ArrayPolarSpec {
                center: [0.0, 0.0, 0.0],
                axis: [0.0, 0.0, 1.0],
                count: 5,
                fill_deg,
                rotate: RotateMode::Yes,
            };
            let steps = compute_polar_steps(&spec).unwrap();
            assert!((steps[4].angle_deg - expected_last).abs() <= EPS);
            assert!((steps[1].angle_deg - fill_deg / 4.0).abs() <= EPS);
        }

        // Minimum count = 2: 360° puts copy at 180°, while 180° puts copy at 180°
        let two_360 = compute_polar_steps(&ArrayPolarSpec {
            center: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            count: 2,
            fill_deg: 360.0,
            rotate: RotateMode::Yes,
        })
        .unwrap();
        assert_eq!(two_360[1].angle_deg, 180.0);

        let two_neg90 = compute_polar_steps(&ArrayPolarSpec {
            center: [0.0; 3],
            axis: [0.0, 0.0, 1.0],
            count: 2,
            fill_deg: -90.0,
            rotate: RotateMode::Yes,
        })
        .unwrap();
        assert_eq!(two_neg90[1].angle_deg, -90.0);
    }

    #[test]
    fn negative_partial_fill_sweeps_clockwise() {
        let spec = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            count: 4,
            fill_deg: -90.0,
            rotate: RotateMode::Yes,
        };
        let steps = compute_polar_steps(&spec).unwrap();
        let angles: Vec<f64> = steps.iter().map(|s| s.angle_deg).collect();
        assert_eq!(angles, vec![0.0, -30.0, -60.0, -90.0]);

        let items = transform_fixture(&spec, &ASYMMETRIC_L).unwrap();
        // At -90° around +Z: (x, y) -> (y, -x)
        assert_v3_close(items[3][0], [0.0, -10.0, 0.0]);
        assert_v3_close(items[3][1], [0.0, -13.0, 0.0]);
        assert_v3_close(items[3][5], [2.0, -10.0, 0.0]);
    }

    #[test]
    fn rotate_yes_vs_rotate_no_distinguished_by_asymmetric_fixture() {
        let pivot = aabb_center(&ASYMMETRIC_L).unwrap();
        assert_v3_close(pivot, [11.5, 1.0, 0.0]);

        let yes_spec = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            count: 3,
            fill_deg: 180.0,
            rotate: RotateMode::Yes,
        };
        let no_spec = ArrayPolarSpec {
            rotate: RotateMode::No { pivot },
            ..yes_spec
        };

        let yes_items = transform_fixture(&yes_spec, &ASYMMETRIC_L).unwrap();
        let no_items = transform_fixture(&no_spec, &ASYMMETRIC_L).unwrap();

        // Index 0 is identical (identity transform)
        assert_eq!(yes_items[0], no_items[0]);

        // At 90° (index 1):
        // Rotate=No translates pivot (11.5, 1.0, 0.0) -> (-1.0, 11.5, 0.0), delta = (-12.5, 10.5, 0.0)
        // Edge P0->P1 stays (3, 0, 0) and P0->P5 stays (0, 2, 0).
        let delta_90 = [-12.5, 10.5, 0.0];
        for (idx, &orig) in ASYMMETRIC_L.iter().enumerate() {
            assert_v3_close(no_items[1][idx], v3_add(orig, delta_90));
        }
        assert_v3_close(v3_sub(no_items[1][1], no_items[1][0]), [3.0, 0.0, 0.0]);
        assert_v3_close(v3_sub(no_items[1][5], no_items[1][0]), [0.0, 2.0, 0.0]);

        // Rotate=Yes rotates edge vectors: P0->P1 becomes (0, 3, 0) and P0->P5 becomes (-2, 0, 0).
        assert_v3_close(v3_sub(yes_items[1][1], yes_items[1][0]), [0.0, 3.0, 0.0]);
        assert_v3_close(v3_sub(yes_items[1][5], yes_items[1][0]), [-2.0, 0.0, 0.0]);

        // At 180° (index 2):
        // Rotate=No translates pivot (11.5, 1.0, 0) -> (-11.5, -1.0, 0), delta = (-23.0, -2.0, 0)
        assert_v3_close(no_items[2][0], [-13.0, -2.0, 0.0]);
        assert_v3_close(no_items[2][1], [-10.0, -2.0, 0.0]);
        assert_v3_close(v3_sub(no_items[2][1], no_items[2][0]), [3.0, 0.0, 0.0]);
        // Rotate=Yes places P0 at (-10, 0, 0) and P1 at (-13, 0, 0)
        assert_v3_close(yes_items[2][0], [-10.0, 0.0, 0.0]);
        assert_v3_close(yes_items[2][1], [-13.0, 0.0, 0.0]);
    }

    #[test]
    fn cplane_axes_standard_and_tilted_non_origin_center() {
        // WORLD_FRONT: xaxis=(1,0,0), yaxis=(0,0,1) -> zaxis=(0,-1,0)
        let front_z = cplane_zaxis([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert_v3_close(front_z, [0.0, -1.0, 0.0]);

        // In Front CPlane, asymmetric L embedded in XZ plane (with y=2 offset out-of-plane)
        let front_fixture: Vec<[f64; 3]> =
            ASYMMETRIC_L.iter().map(|&[x, y, _]| [x, 2.0, y]).collect();
        let front_spec = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: front_z,
            count: 3,
            fill_deg: 180.0,
            rotate: RotateMode::Yes,
        };
        let front_items = transform_fixture(&front_spec, &front_fixture).unwrap();
        // +90° around (0,-1,0) maps +X -> +Z (`+yaxis_front`), keeping y=2 invariant.
        assert_v3_close(front_items[1][0], [0.0, 2.0, 10.0]);
        assert_v3_close(front_items[1][1], [0.0, 2.0, 13.0]);
        assert_v3_close(front_items[1][5], [-2.0, 2.0, 10.0]);
        // +180° maps (10, 2, 0) -> (-10, 2, 0)
        assert_v3_close(front_items[2][0], [-10.0, 2.0, 0.0]);

        // WORLD_RIGHT: xaxis=(0,1,0), yaxis=(0,0,1) -> zaxis=(1,0,0)
        let right_z = cplane_zaxis([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert_v3_close(right_z, [1.0, 0.0, 0.0]);
        let right_fixture: Vec<[f64; 3]> =
            ASYMMETRIC_L.iter().map(|&[x, y, _]| [4.0, x, y]).collect();
        let right_items = transform_fixture(
            &ArrayPolarSpec {
                center: [0.0, 0.0, 0.0],
                axis: right_z,
                count: 3,
                fill_deg: -180.0,
                rotate: RotateMode::Yes,
            },
            &right_fixture,
        )
        .unwrap();
        // -90° around +X maps +Y -> -Z, keeping x=4 invariant
        assert_v3_close(right_items[1][0], [4.0, 0.0, -10.0]);
        assert_v3_close(right_items[1][1], [4.0, 0.0, -13.0]);

        // Custom tilted CPlane with non-origin center and non-unit axis scaling
        let u = v3_normalize([1.0, 1.0, 0.0]).unwrap();
        let v = v3_normalize([-1.0, 1.0, 2.0]).unwrap();
        let w = cplane_zaxis(u, v).unwrap();
        let center = [3.0, -2.0, 5.0];
        let tilted_fixture: Vec<[f64; 3]> = ASYMMETRIC_L
            .iter()
            .enumerate()
            .map(|(i, &[lu, lv, _])| {
                let lw = 0.5 * ((i % 3) as f64); // non-planar 3D asymmetry
                [
                    center[0] + u[0] * lu + v[0] * lv + w[0] * lw,
                    center[1] + u[1] * lu + v[1] * lv + w[1] * lw,
                    center[2] + u[2] * lu + v[2] * lv + w[2] * lw,
                ]
            })
            .collect();

        // Unnormalized axis (3.5 * w) must yield identical steps to unit w.
        let tilted_yes = ArrayPolarSpec {
            center,
            axis: [w[0] * 3.5, w[1] * 3.5, w[2] * 3.5],
            count: 5,
            fill_deg: -120.0,
            rotate: RotateMode::Yes,
        };
        let steps = compute_polar_steps(&tilted_yes).unwrap();
        let rotated = transform_fixture(&tilted_yes, &tilted_fixture).unwrap();
        for (step, item) in steps.iter().zip(&rotated) {
            assert!((det3(&step.matrix) - 1.0).abs() <= EPS);
            for (k, &orig) in tilted_fixture.iter().enumerate() {
                // Axial height along w and radial distance from axis line are invariant.
                let h_orig = v3_dot(v3_sub(orig, center), w);
                let h_new = v3_dot(v3_sub(item[k], center), w);
                assert!((h_orig - h_new).abs() <= EPS);
                let r_orig = dist(
                    v3_sub(orig, center),
                    [w[0] * h_orig, w[1] * h_orig, w[2] * h_orig],
                );
                let r_new = dist(
                    v3_sub(item[k], center),
                    [w[0] * h_new, w[1] * h_new, w[2] * h_new],
                );
                assert!((r_orig - r_new).abs() <= EPS);
            }
            // Pairwise edge lengths preserved
            for k in 0..tilted_fixture.len() {
                let next = (k + 1) % tilted_fixture.len();
                assert!(
                    (dist(item[k], item[next]) - dist(tilted_fixture[k], tilted_fixture[next]))
                        .abs()
                        <= EPS
                );
            }
        }

        // Rotate=No on the same tilted CPlane preserves exact 3D edge vectors while orbiting pivot.
        let tilted_pivot = aabb_center(&tilted_fixture).unwrap();
        let tilted_no = ArrayPolarSpec {
            rotate: RotateMode::No {
                pivot: tilted_pivot,
            },
            ..tilted_yes
        };
        let translated = transform_fixture(&tilted_no, &tilted_fixture).unwrap();
        let pivot_steps = compute_polar_steps(&tilted_yes).unwrap();
        for (i, item) in translated.iter().enumerate() {
            for k in 0..tilted_fixture.len() {
                let next = (k + 1) % tilted_fixture.len();
                assert_v3_close(
                    v3_sub(item[next], item[k]),
                    v3_sub(tilted_fixture[next], tilted_fixture[k]),
                );
            }
            let expected_pivot = apply_matrix(&pivot_steps[i].matrix, tilted_pivot);
            assert_v3_close(aabb_center(item).unwrap(), expected_pivot);
        }
    }

    #[test]
    fn invalid_counts_zero_fill_nonfinite_and_degenerate_axes_are_refused() {
        let base = ArrayPolarSpec {
            center: [0.0, 0.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            count: 4,
            fill_deg: 180.0,
            rotate: RotateMode::Yes,
        };

        assert_eq!(
            compute_polar_steps(&ArrayPolarSpec { count: 0, ..base }),
            Err(ArrayPolarError::InvalidCount)
        );
        assert_eq!(
            compute_polar_steps(&ArrayPolarSpec { count: 1, ..base }),
            Err(ArrayPolarError::InvalidCount)
        );
        for zero_fill in [0.0, -0.0, 1.0e-13, -1.0e-13] {
            assert_eq!(
                compute_polar_steps(&ArrayPolarSpec {
                    fill_deg: zero_fill,
                    ..base
                }),
                Err(ArrayPolarError::ZeroFillAngle)
            );
        }
        for bad_fill in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                compute_polar_steps(&ArrayPolarSpec {
                    fill_deg: bad_fill,
                    ..base
                }),
                Err(ArrayPolarError::NonFiniteInput)
            );
        }
        assert_eq!(
            compute_polar_steps(&ArrayPolarSpec {
                center: [f64::NAN, 0.0, 0.0],
                ..base
            }),
            Err(ArrayPolarError::NonFiniteInput)
        );
        assert_eq!(
            compute_polar_steps(&ArrayPolarSpec {
                rotate: RotateMode::No {
                    pivot: [0.0, f64::INFINITY, 0.0]
                },
                ..base
            }),
            Err(ArrayPolarError::NonFiniteInput)
        );
        for bad_axis in [[0.0, 0.0, 0.0], [1.0e-13, 0.0, 0.0]] {
            assert_eq!(
                compute_polar_steps(&ArrayPolarSpec {
                    axis: bad_axis,
                    ..base
                }),
                Err(ArrayPolarError::DegenerateAxis)
            );
        }
        assert_eq!(
            cplane_zaxis([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            Err(ArrayPolarError::DegenerateAxis)
        );
        assert_eq!(aabb_center(&[]), Err(ArrayPolarError::EmptyPoints));
        assert_eq!(
            transform_fixture(&base, &[]),
            Err(ArrayPolarError::EmptyPoints)
        );
    }

    #[test]
    fn ffi_spec_vectors_two_pass_and_matrices() {
        let center = [0.0, 0.0, 0.0];
        let axis = [0.0, 0.0, 1.0];

        // Spec vectors: (5, 180) -> 0/45/90/135/180, (5, 90) -> 0/22.5/45/67.5/90,
        // (5, 360) -> 0/72/144/216/288, (5, -180) -> 0/-45/-90/-135/-180.
        let cases: &[(usize, f64, [f64; 5])] = &[
            (5, 180.0, [0.0, 45.0, 90.0, 135.0, 180.0]),
            (5, 90.0, [0.0, 22.5, 45.0, 67.5, 90.0]),
            (5, 360.0, [0.0, 72.0, 144.0, 216.0, 288.0]),
            (5, -180.0, [0.0, -45.0, -90.0, -135.0, -180.0]),
        ];

        for &(count, fill_deg, expected_angles) in cases {
            let mut step_out = f64::NAN;
            let rc_step = unsafe {
                narwhal_pure_core_array_polar_step_angle_deg_v1(count, fill_deg, &mut step_out)
            };
            assert_eq!(rc_step, ARRAY_POLAR_OK);
            assert!((step_out - expected_angles[1]).abs() <= EPS);

            // Pass 1: sizing query
            let mut req_len = 999usize;
            let rc_size = unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    count,
                    fill_deg,
                    1,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    &mut req_len,
                )
            };
            assert_eq!(rc_size, ARRAY_POLAR_OK);
            assert_eq!(req_len, count);

            // Pass 2: fill
            let mut angles = vec![f64::NAN; req_len];
            let mut mats = vec![f64::NAN; req_len * 16];
            let mut out_len = 0usize;
            let rc_fill = unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    count,
                    fill_deg,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    req_len,
                    &mut out_len,
                )
            };
            assert_eq!(rc_fill, ARRAY_POLAR_OK);
            assert_eq!(out_len, count);
            for (actual, expected) in angles.iter().zip(expected_angles.iter()) {
                assert!((actual - expected).abs() <= EPS);
            }

            // Verify every matrix matches compute_polar_steps bit-for-bit
            let expected_steps = compute_polar_steps(&ArrayPolarSpec {
                center,
                axis,
                count,
                fill_deg,
                rotate: RotateMode::Yes,
            })
            .unwrap();
            for (i, step) in expected_steps.iter().enumerate() {
                for r in 0..4 {
                    for c in 0..4 {
                        assert_eq!(mats[i * 16 + r * 4 + c], step.matrix[r][c]);
                    }
                }
            }
        }
    }

    #[test]
    fn ffi_safety_null_overlap_capacity_invalid_and_maybe_uninit() {
        use std::mem::MaybeUninit;

        let center = [1.0, 2.0, 3.0];
        let axis = [0.0, 0.0, 1.0];
        let pivot = [4.0, 5.0, 6.0];
        let mut angles = [77.0_f64; 5];
        let mut mats = [88.0_f64; 5 * 16];
        let mut out_len = 123usize;

        // 1. Null pointers (zero writes on error)
        assert_eq!(
            unsafe { narwhal_pure_core_array_polar_step_angle_deg_v1(5, 180.0, ptr::null_mut()) },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    ptr::null(),
                    axis.as_ptr(),
                    5,
                    180.0,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        assert_eq!(out_len, 123);
        assert_eq!(angles, [77.0; 5]);
        assert_eq!(mats, [88.0; 80]);

        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    ptr::null(),
                    5,
                    180.0,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    180.0,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    ptr::null_mut(),
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        // rotate == 0 requires non-null pivot
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    180.0,
                    0,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        // rotate > 1 refused
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    180.0,
                    2,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );

        // 2. Invalid count, zero fill, and capacity too small (zero writes on error)
        let mut sentinel_step = 42.0_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_step_angle_deg_v1(1, 180.0, &mut sentinel_step)
            },
            ARRAY_POLAR_ERR_INVALID_COUNT
        );
        assert_eq!(sentinel_step, 42.0);
        assert_eq!(
            unsafe { narwhal_pure_core_array_polar_step_angle_deg_v1(5, 0.0, &mut sentinel_step) },
            ARRAY_POLAR_ERR_ZERO_FILL
        );
        assert_eq!(sentinel_step, 42.0);

        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    0.0,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    5,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_ZERO_FILL
        );
        assert_eq!(out_len, 123);
        assert_eq!(angles, [77.0; 5]);

        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    180.0,
                    1,
                    ptr::null(),
                    angles.as_mut_ptr(),
                    mats.as_mut_ptr(),
                    4,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_CAPACITY
        );
        assert_eq!(out_len, 123);
        assert_eq!(angles, [77.0; 5]);
        assert_eq!(mats, [88.0; 80]);

        // 3. Overlap guards (input/output and output/output)
        let mut shared = [0.0_f64; 100];
        shared[0..3].copy_from_slice(&center);
        shared[3..6].copy_from_slice(&axis);
        shared[6..9].copy_from_slice(&pivot);
        // out_angles overlaps center
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    shared.as_ptr(),
                    shared.as_ptr().add(3),
                    3,
                    180.0,
                    1,
                    ptr::null(),
                    shared.as_mut_ptr().add(1),
                    mats.as_mut_ptr(),
                    3,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        // out_angles overlaps out_matrices
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    3,
                    180.0,
                    1,
                    ptr::null(),
                    shared.as_mut_ptr().add(10),
                    shared.as_mut_ptr().add(12),
                    3,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        // out_matrices overlaps pivot when rotate == 0
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    3,
                    180.0,
                    0,
                    shared.as_ptr().add(6),
                    angles.as_mut_ptr(),
                    shared.as_mut_ptr().add(6),
                    3,
                    &mut out_len,
                )
            },
            ARRAY_POLAR_ERR_INVALID_ARG
        );
        assert_eq!(out_len, 123);

        // 4. MaybeUninit outputs on both error and success paths
        let mut uninit_step = MaybeUninit::<f64>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_step_angle_deg_v1(5, 0.0, uninit_step.as_mut_ptr())
            },
            ARRAY_POLAR_ERR_ZERO_FILL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_step_angle_deg_v1(5, 180.0, uninit_step.as_mut_ptr())
            },
            ARRAY_POLAR_OK
        );
        assert!((unsafe { uninit_step.assume_init() } - 45.0).abs() <= EPS);

        let mut uninit_angles = MaybeUninit::<[f64; 5]>::uninit();
        let mut uninit_mats = MaybeUninit::<[f64; 5 * 16]>::uninit();
        let mut uninit_len = MaybeUninit::<usize>::uninit();
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    0.0,
                    1,
                    ptr::null(),
                    uninit_angles.as_mut_ptr().cast::<f64>(),
                    uninit_mats.as_mut_ptr().cast::<f64>(),
                    5,
                    uninit_len.as_mut_ptr(),
                )
            },
            ARRAY_POLAR_ERR_ZERO_FILL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_array_polar_compute_steps_v1(
                    center.as_ptr(),
                    axis.as_ptr(),
                    5,
                    90.0,
                    0,
                    pivot.as_ptr(),
                    uninit_angles.as_mut_ptr().cast::<f64>(),
                    uninit_mats.as_mut_ptr().cast::<f64>(),
                    5,
                    uninit_len.as_mut_ptr(),
                )
            },
            ARRAY_POLAR_OK
        );
        let init_len = unsafe { uninit_len.assume_init() };
        let init_angles = unsafe { uninit_angles.assume_init() };
        let init_mats = unsafe { uninit_mats.assume_init() };
        assert_eq!(init_len, 5);
        assert_eq!(init_angles, [0.0, 22.5, 45.0, 67.5, 90.0]);
        assert_eq!(init_mats[0], 1.0);
        assert_eq!(init_mats[15], 1.0);
    }
}
