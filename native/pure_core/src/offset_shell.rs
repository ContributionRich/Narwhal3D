//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-Rust validation and signed-distance helpers for `OffsetSrf ThroughPoint`
//! and `Shell EditThickness`.
//!
//! Python owns only host geometry queries (`rhino3dm.NurbsSurface` closest-point
//! and normal evaluation, OCCT `from_recipe` replay) and command/Undo
//! orchestration. Signed normal projection, tolerance refusal, thickness
//! validation, and shell-recipe editability normalization live here.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

const OK: i32 = 0;
const ERR_SHORT_BUFFER: i32 = 1;
const ERR_ZERO_DISTANCE: i32 = 2;
const ERR_NOT_SHELL: i32 = 2;
const ERR_INVALID_RECIPE: i32 = 3;
const ERR_INVALID_THICKNESS: i32 = 4;
const ERR_UNSUPPORTED_CORNER: i32 = 5;
const ERR_INVALID: i32 = -1;
const ERR_DEGENERATE_NORMAL: i32 = -2;

/// Minimum acceptable surface-normal length before refusing as degenerate.
/// OURS: Matches the 1e-12 normalization floor used across Narwhal 3D geometry helpers.
pub const NORMAL_LEN_FLOOR: f64 = 1e-12;

/// OURS: Conservative admission cap for removed-face index arrays in a shell recipe.
pub const MAX_REMOVE_FACES: usize = 65_536;

/// Errors returned by [`through_point_distance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThroughPointError {
    InvalidInput,
    DegenerateNormal,
    ZeroDistance,
}

/// Errors returned by [`validate_shell_thickness`] and [`validate_shell_edit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEditError {
    InvalidInput,
    NotShell,
    InvalidRecipe,
    InvalidThickness,
}

/// Errors returned by [`offset_srf_distances`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetSrfPlanError {
    InvalidInput,
    ZeroDistance,
}

/// Execution plan for exact polysurface/solid `OffsetSrf`.
///
/// OURS: Offsetting a closed solid produces the offset closed solid
/// (`thickening = false`, `expect_closed = true`) rather than a hollow cavity
/// with an unreachable internal void. Offsetting an open polysurface with
/// `Solid=Yes` thickens it into an airtight closed solid (`thickening = true`,
/// `expect_closed = true`); `Solid=No` produces an offset open polysurface
/// (`thickening = false`, `expect_closed = false`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OffsetPolysurfacePlan {
    pub distance: f64,
    pub thickening: bool,
    pub expect_closed: bool,
}

/// Errors returned by [`plan_offset_polysurface`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetPolysurfaceError {
    InvalidInput,
    ZeroDistance,
    UnsupportedCorner,
}

/// Validate and plan an exact polysurface/solid `OffsetSrf` operation.
///
/// Refuses non-finite inputs, negative tolerances, distances within `tolerance`
/// of zero, and unimplemented corner styles (`!corner_sharp`, i.e., `Corner=Round`).
pub fn plan_offset_polysurface(
    distance: f64,
    solid: bool,
    corner_sharp: bool,
    is_closed_input: bool,
    tolerance: f64,
) -> Result<OffsetPolysurfacePlan, OffsetPolysurfaceError> {
    if !tolerance.is_finite() || tolerance < 0.0 || !distance.is_finite() {
        return Err(OffsetPolysurfaceError::InvalidInput);
    }
    if !corner_sharp {
        return Err(OffsetPolysurfaceError::UnsupportedCorner);
    }
    if distance.abs() <= tolerance {
        return Err(OffsetPolysurfaceError::ZeroDistance);
    }
    let thickening = !is_closed_input && solid;
    let expect_closed = is_closed_input || thickening;
    Ok(OffsetPolysurfacePlan {
        distance,
        thickening,
        expect_closed,
    })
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

/// Compute the signed offset distance from `foot` to `point` along the unit
/// direction of `normal`, refusing degenerate normals and distances within
/// `tolerance`.
///
/// The sign follows `normal` (positive on the `normal` side, negative on the
/// opposite side). Using the projection `(point - foot) . unit(normal)` rather
/// than Euclidean distance handles points whose closest foot lies on a surface
/// boundary edge.
pub fn through_point_distance(
    point: [f64; 3],
    foot: [f64; 3],
    normal: [f64; 3],
    tolerance: f64,
) -> Result<f64, ThroughPointError> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(ThroughPointError::InvalidInput);
    }
    if !point.iter().all(|v| v.is_finite())
        || !foot.iter().all(|v| v.is_finite())
        || !normal.iter().all(|v| v.is_finite())
    {
        return Err(ThroughPointError::InvalidInput);
    }
    let nx = normal[0];
    let ny = normal[1];
    let nz = normal[2];
    // Scale-safe Euclidean norm so large/small normals do not overflow/underflow.
    let max_n = nx.abs().max(ny.abs()).max(nz.abs());
    if max_n == 0.0 {
        return Err(ThroughPointError::DegenerateNormal);
    }
    let sx = nx / max_n;
    let sy = ny / max_n;
    let sz = nz / max_n;
    let n_len = max_n * (sx * sx + sy * sy + sz * sz).sqrt();
    if !n_len.is_finite() || n_len <= NORMAL_LEN_FLOOR {
        return Err(ThroughPointError::DegenerateNormal);
    }
    let ux = nx / n_len;
    let uy = ny / n_len;
    let uz = nz / n_len;

    let dx = point[0] - foot[0];
    let dy = point[1] - foot[1];
    let dz = point[2] - foot[2];
    let dist = dx * ux + dy * uy + dz * uz;
    if !dist.is_finite() {
        return Err(ThroughPointError::InvalidInput);
    }
    if dist.abs() <= tolerance {
        return Err(ThroughPointError::ZeroDistance);
    }
    Ok(dist)
}

/// Validate a shell wall thickness: must be finite, strictly positive, and
/// strictly greater than `tolerance` (which must be finite and `>= 0.0`).
pub fn validate_shell_thickness(thickness: f64, tolerance: f64) -> Result<f64, ShellEditError> {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return Err(ShellEditError::InvalidInput);
    }
    if !thickness.is_finite() || thickness <= 0.0 || thickness <= tolerance {
        return Err(ShellEditError::InvalidThickness);
    }
    Ok(thickness)
}

/// Validate and normalize parameters for `Shell EditThickness`.
///
/// OURS: Editing a shell replays its durable `"shell"` recipe with the new
/// thickness. The removed-face indices are validated as 1-based positive `u32`
/// values, deduplicated, and returned in ascending order so recipe replay is
/// deterministic.
pub fn validate_shell_edit(
    is_shell_recipe: bool,
    has_base_recipe: bool,
    remove_faces: &[i64],
    old_thickness: f64,
    new_thickness: f64,
) -> Result<(Vec<u32>, f64), ShellEditError> {
    if remove_faces.len() > MAX_REMOVE_FACES {
        return Err(ShellEditError::InvalidInput);
    }
    if !is_shell_recipe {
        return Err(ShellEditError::NotShell);
    }
    if !has_base_recipe || remove_faces.is_empty() {
        return Err(ShellEditError::InvalidRecipe);
    }
    if !old_thickness.is_finite() || old_thickness <= 0.0 {
        return Err(ShellEditError::InvalidRecipe);
    }
    if !new_thickness.is_finite() || new_thickness <= 0.0 {
        return Err(ShellEditError::InvalidThickness);
    }
    let mut normalized = Vec::with_capacity(remove_faces.len());
    for &raw in remove_faces {
        if raw <= 0 {
            return Err(ShellEditError::InvalidRecipe);
        }
        let Ok(face_id) = u32::try_from(raw) else {
            return Err(ShellEditError::InvalidRecipe);
        };
        normalized.push(face_id);
    }
    normalized.sort_unstable();
    normalized.dedup();
    Ok((normalized, new_thickness))
}

/// Compute the ordered signed offset distances for `OffsetSrf`.
///
/// When `both_sides` is `false`, returns `(1, [distance, 0.0])`.
/// When `both_sides` is `true`, returns `(2, [|distance|, -|distance|])` so
/// callers always execute the positive-side offset first and the opposite-side
/// offset second regardless of flip state.
///
/// Refuses non-finite inputs, negative tolerances, and `|distance| <= tolerance`.
pub fn offset_srf_distances(
    distance: f64,
    both_sides: bool,
    tolerance: f64,
) -> Result<(usize, [f64; 2]), OffsetSrfPlanError> {
    if !tolerance.is_finite() || tolerance < 0.0 || !distance.is_finite() {
        return Err(OffsetSrfPlanError::InvalidInput);
    }
    let mag = distance.abs();
    if mag <= tolerance {
        return Err(OffsetSrfPlanError::ZeroDistance);
    }
    if both_sides {
        Ok((2, [mag, -mag]))
    } else {
        Ok((1, [distance, 0.0]))
    }
}

/// Compute signed through-point offset distance across the C ABI boundary.
///
/// Returns:
/// - `0`: success; `*out_distance` receives the signed distance.
/// - `2`: point lies on the surface (`|distance| <= tolerance`); `out_distance` untouched.
/// - `-2`: degenerate/zero surface normal; `out_distance` untouched.
/// - `-1`: null/misaligned/overlapping pointers or non-finite inputs; `out_distance` untouched.
///
/// # Safety
/// `point`, `foot`, and `normal` must each reference 3 initialized `f64` values,
/// and `out_distance` must reference 1 writable `f64` disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_through_point_distance_v1(
    point: *const f64,
    foot: *const f64,
    normal: *const f64,
    tolerance: f64,
    out_distance: *mut f64,
) -> i32 {
    if out_distance.is_null() || !raw_span_is_valid(out_distance.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(pt) = (unsafe { checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(ft) = (unsafe { checked_slice(foot, 3) }) else {
        return ERR_INVALID;
    };
    let Some(nm) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };
    if ranges_overlap(point, 3, out_distance.cast_const(), 1)
        || ranges_overlap(foot, 3, out_distance.cast_const(), 1)
        || ranges_overlap(normal, 3, out_distance.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    match through_point_distance(
        [pt[0], pt[1], pt[2]],
        [ft[0], ft[1], ft[2]],
        [nm[0], nm[1], nm[2]],
        tolerance,
    ) {
        Ok(dist) => {
            unsafe {
                out_distance.write(dist);
            }
            OK
        }
        Err(ThroughPointError::ZeroDistance) => ERR_ZERO_DISTANCE,
        Err(ThroughPointError::DegenerateNormal) => ERR_DEGENERATE_NORMAL,
        Err(ThroughPointError::InvalidInput) => ERR_INVALID,
    }
}

/// Validate a shell thickness across the C ABI boundary.
///
/// Returns:
/// - `0`: success; `*out_thickness` receives the validated thickness.
/// - `4`: non-positive, non-finite, or `<= tolerance` thickness; `out_thickness` untouched.
/// - `-1`: null/misaligned output pointer or invalid tolerance; `out_thickness` untouched.
///
/// # Safety
/// `out_thickness` must reference 1 writable `f64`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_validate_shell_thickness_v1(
    thickness: f64,
    tolerance: f64,
    out_thickness: *mut f64,
) -> i32 {
    if out_thickness.is_null() || !raw_span_is_valid(out_thickness.cast_const(), 1) {
        return ERR_INVALID;
    }
    match validate_shell_thickness(thickness, tolerance) {
        Ok(valid) => {
            unsafe {
                out_thickness.write(valid);
            }
            OK
        }
        Err(ShellEditError::InvalidThickness) => ERR_INVALID_THICKNESS,
        Err(_) => ERR_INVALID,
    }
}

/// Validate and normalize a `Shell EditThickness` request across the C ABI boundary.
///
/// Returns:
/// - `0`: success; `*out_len` holds the deduplicated face count,
///   `out_remove[..*out_len]` holds the sorted 1-based face indices, and
///   `*out_thickness` holds the validated new thickness.
/// - `1`: `out_capacity` is smaller than the required count; `*out_len` receives
///   the required count, and `out_remove` / `out_thickness` are not written.
/// - `2`: object is not a shell (`is_shell_recipe == 0`); nothing written.
/// - `3`: shell recipe is incomplete or malformed; nothing written.
/// - `4`: `new_thickness` is non-positive or non-finite; nothing written.
/// - `-1`: null/misaligned/overlapping pointers or admission cap exceeded; nothing written.
///
/// # Safety
/// For non-empty spans, `remove_faces` must reference `remove_len` initialized
/// `i64` values, `out_remove` must reference `out_capacity` writable `u32` slots,
/// `out_len` must reference 1 writable `usize`, and `out_thickness` must reference
/// 1 writable `f64`. All output buffers must be disjoint from each other and from
/// `remove_faces`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_validate_shell_edit_v1(
    is_shell_recipe: u8,
    has_base_recipe: u8,
    remove_faces: *const i64,
    remove_len: usize,
    old_thickness: f64,
    new_thickness: f64,
    out_remove: *mut u32,
    out_capacity: usize,
    out_len: *mut usize,
    out_thickness: *mut f64,
) -> i32 {
    if remove_len > MAX_REMOVE_FACES || out_capacity > MAX_REMOVE_FACES {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if out_thickness.is_null() || !raw_span_is_valid(out_thickness.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(faces_slice) = (unsafe { checked_slice(remove_faces, remove_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_remove.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        remove_faces,
        remove_len,
        out_remove.cast_const(),
        out_capacity,
    ) || ranges_overlap(remove_faces, remove_len, out_len.cast_const(), 1)
        || ranges_overlap(remove_faces, remove_len, out_thickness.cast_const(), 1)
        || ranges_overlap(
            out_remove.cast_const(),
            out_capacity,
            out_len.cast_const(),
            1,
        )
        || ranges_overlap(
            out_remove.cast_const(),
            out_capacity,
            out_thickness.cast_const(),
            1,
        )
        || ranges_overlap(out_len.cast_const(), 1, out_thickness.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    let (normalized, valid_t) = match validate_shell_edit(
        is_shell_recipe != 0,
        has_base_recipe != 0,
        faces_slice,
        old_thickness,
        new_thickness,
    ) {
        Ok(pair) => pair,
        Err(ShellEditError::NotShell) => return ERR_NOT_SHELL,
        Err(ShellEditError::InvalidRecipe) => return ERR_INVALID_RECIPE,
        Err(ShellEditError::InvalidThickness) => return ERR_INVALID_THICKNESS,
        Err(ShellEditError::InvalidInput) => return ERR_INVALID,
    };

    let needed = normalized.len();
    unsafe {
        out_len.write(needed);
    }
    if out_capacity < needed {
        return ERR_SHORT_BUFFER;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(normalized.as_ptr(), out_remove, needed);
        out_thickness.write(valid_t);
    }
    OK
}

/// Plan signed offset distances for `OffsetSrf` (single-sided or `BothSides=Yes`)
/// across the C ABI boundary.
///
/// Returns:
/// - `0`: success; `*out_len` receives `1` or `2` and `out_distances[..*out_len]`
///   receives the ordered signed offset distances (`[+d, -d]` when `both_sides != 0`).
/// - `1`: `out_capacity` is smaller than the required count; `*out_len` receives
///   the required count and `out_distances` is untouched.
/// - `2`: `|distance| <= tolerance`; nothing written.
/// - `-1`: null/misaligned/overlapping pointers or non-finite inputs; nothing written.
///
/// # Safety
/// For non-zero `out_capacity`, `out_distances` must reference `out_capacity`
/// writable `f64` slots disjoint from `out_len`, and `out_len` must reference
/// 1 writable `usize`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_offset_srf_distances_v1(
    distance: f64,
    both_sides: u8,
    tolerance: f64,
    out_distances: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_distances.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_distances.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) {
        return ERR_INVALID;
    }
    let (count, vals) = match offset_srf_distances(distance, both_sides != 0, tolerance) {
        Ok(plan) => plan,
        Err(OffsetSrfPlanError::ZeroDistance) => return ERR_ZERO_DISTANCE,
        Err(OffsetSrfPlanError::InvalidInput) => return ERR_INVALID,
    };
    unsafe {
        out_len.write(count);
    }
    if out_capacity < count {
        return ERR_SHORT_BUFFER;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(vals.as_ptr(), out_distances, count);
    }
    OK
}

/// Plan an exact polysurface/solid `OffsetSrf` operation across the C ABI boundary.
///
/// Returns:
/// - `0`: success; `*out_distance`, `*out_thickening` (`0`/`1`), and
///   `*out_expect_closed` (`0`/`1`) receive the validated execution plan.
/// - `2`: distance is zero or within `tolerance`; outputs untouched.
/// - `5`: unsupported corner style (`corner_sharp == 0`); outputs untouched.
/// - `-1`: invalid boolean flags, non-finite inputs, negative tolerance, or
///   null/misaligned/overlapping output pointers; outputs untouched.
///
/// # Safety
/// `out_distance` must reference 1 writable `f64`, and `out_thickening` and
/// `out_expect_closed` must each reference 1 writable `u8`, all mutually disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_plan_offset_polysurface_v1(
    distance: f64,
    solid: u8,
    corner_sharp: u8,
    is_closed_input: u8,
    tolerance: f64,
    out_distance: *mut f64,
    out_thickening: *mut u8,
    out_expect_closed: *mut u8,
) -> i32 {
    if solid > 1 || corner_sharp > 1 || is_closed_input > 1 {
        return ERR_INVALID;
    }
    if out_distance.is_null() || !raw_span_is_valid(out_distance.cast_const(), 1) {
        return ERR_INVALID;
    }
    if out_thickening.is_null() || !raw_span_is_valid(out_thickening.cast_const(), 1) {
        return ERR_INVALID;
    }
    if out_expect_closed.is_null() || !raw_span_is_valid(out_expect_closed.cast_const(), 1) {
        return ERR_INVALID;
    }
    if ranges_overlap(out_distance.cast_const(), 1, out_thickening.cast_const(), 1)
        || ranges_overlap(
            out_distance.cast_const(),
            1,
            out_expect_closed.cast_const(),
            1,
        )
        || ranges_overlap(
            out_thickening.cast_const(),
            1,
            out_expect_closed.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }
    match plan_offset_polysurface(
        distance,
        solid != 0,
        corner_sharp != 0,
        is_closed_input != 0,
        tolerance,
    ) {
        Ok(plan) => {
            unsafe {
                out_distance.write(plan.distance);
                out_thickening.write(u8::from(plan.thickening));
                out_expect_closed.write(u8::from(plan.expect_closed));
            }
            OK
        }
        Err(OffsetPolysurfaceError::ZeroDistance) => ERR_ZERO_DISTANCE,
        Err(OffsetPolysurfaceError::UnsupportedCorner) => ERR_UNSUPPORTED_CORNER,
        Err(OffsetPolysurfaceError::InvalidInput) => ERR_INVALID,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn through_point_signed_projection_handles_positive_negative_and_off_edge() {
        // Point directly above XY plane at z=3 -> +3
        let d_pos = through_point_distance([1.0, 1.0, 3.0], [1.0, 1.0, 0.0], [0.0, 0.0, 5.0], 1e-6)
            .expect("positive normal side");
        assert!((d_pos - 3.0).abs() < 1e-12);

        // Point beyond surface edge at (9, 9, -1.5) with foot on corner (4, 4, 0):
        // signed normal projection is -1.5, NOT Euclidean distance (~7.23).
        let d_neg =
            through_point_distance([9.0, 9.0, -1.5], [4.0, 4.0, 0.0], [0.0, 0.0, 1.0], 1e-6)
                .expect("negative normal side off-edge");
        assert!((d_neg - (-1.5)).abs() < 1e-12);

        // Oblique unnormalized normal (1, 1, 0) -> unit (1/sqrt(2), 1/sqrt(2), 0)
        let d_obl =
            through_point_distance([3.0, 3.0, 7.0], [1.0, 1.0, 0.0], [10.0, 10.0, 0.0], 1e-6)
                .expect("oblique normal");
        let expected = 2.0 * 2.0_f64.sqrt();
        assert!((d_obl - expected).abs() < 1e-12);
    }

    #[test]
    fn through_point_rejects_on_surface_degenerate_normal_and_non_finite() {
        assert_eq!(
            through_point_distance([2.0, 2.0, 0.0], [2.0, 2.0, 0.0], [0.0, 0.0, 1.0], 1e-6),
            Err(ThroughPointError::ZeroDistance)
        );
        assert_eq!(
            through_point_distance([2.0, 2.0, 5e-7], [2.0, 2.0, 0.0], [0.0, 0.0, 1.0], 1e-6),
            Err(ThroughPointError::ZeroDistance)
        );
        assert_eq!(
            through_point_distance([2.0, 2.0, 3.0], [2.0, 2.0, 0.0], [0.0, 0.0, 0.0], 1e-6),
            Err(ThroughPointError::DegenerateNormal)
        );
        assert_eq!(
            through_point_distance([2.0, 2.0, 3.0], [2.0, 2.0, 0.0], [0.0, 0.0, 1e-15], 1e-6),
            Err(ThroughPointError::DegenerateNormal)
        );
        assert_eq!(
            through_point_distance([f64::NAN, 0.0, 1.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 1e-6),
            Err(ThroughPointError::InvalidInput)
        );
        assert_eq!(
            through_point_distance([0.0, 0.0, 1.0], [0.0, 0.0, 0.0], [0.0, 0.0, 1.0], -1e-6),
            Err(ThroughPointError::InvalidInput)
        );
    }

    // Ported from spike/test_offset_shell.py: a seeded sweep of tilted normals
    // with off-edge tangential offsets, checked against the independent
    // definition (point - foot) . unit(normal), plus the 7x-scaled normal case.
    #[test]
    fn through_point_matches_independent_signed_projection_sweep() {
        let d = through_point_distance(
            [
                1.5 - 2.25 * (2.0 / 7.0) - 9.0,
                -2.0 - 2.25 * (-3.0 / 7.0) - 6.0,
                0.75 - 2.25 * (6.0 / 7.0),
            ],
            [1.5, -2.0, 0.75],
            [14.0, -21.0, 42.0],
            1e-6,
        )
        .unwrap();
        assert!((d + 2.25).abs() < 1e-12);
        let d =
            through_point_distance([-2.5, 4.0, 1.25], [0.5, -1.0, 0.25], [0.0, -3.0, 4.0], 1e-9)
                .unwrap();
        assert!((d + 2.2).abs() < 1e-12);

        let mut seed = 20_261_208_u64;
        let mut next = |lo: f64, hi: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            lo + (hi - lo) * ((seed >> 11) as f64 / (1u64 << 53) as f64)
        };
        for _ in 0..30 {
            let foot = [next(-10.0, 10.0), next(-10.0, 10.0), next(-10.0, 10.0)];
            let n = [next(-5.0, 5.0), next(-5.0, 5.0), next(0.5, 5.0)];
            let signed = if next(0.0, 1.0) < 0.5 { -1.0 } else { 1.0 } * next(0.05, 8.0);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            let tang = [n[1], -n[0], 0.0];
            let p: [f64; 3] =
                std::array::from_fn(|i| foot[i] + signed * n[i] / len + 0.7 * tang[i]);
            let want =
                ((p[0] - foot[0]) * n[0] + (p[1] - foot[1]) * n[1] + (p[2] - foot[2]) * n[2]) / len;
            let got = through_point_distance(p, foot, n, 1e-6).unwrap();
            assert!((got - want).abs() < 1e-11 && (got - signed).abs() < 1e-9);
        }
    }

    #[test]
    fn thickness_and_edit_abi_reject_null_outputs_without_writing() {
        let mut t = -888.0_f64;
        unsafe {
            assert_eq!(
                narwhal_pure_core_validate_shell_thickness_v1(1.0, 0.0, std::ptr::null_mut()),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_validate_shell_thickness_v1(-1.0, 0.0, &mut t),
                ERR_INVALID_THICKNESS
            );
        }
        assert_eq!(t, -888.0);
        let remove = [5_i64, 2, 5, 1];
        let mut buf = [7_u32; 4];
        unsafe {
            assert_eq!(
                narwhal_pure_core_validate_shell_edit_v1(
                    1,
                    1,
                    remove.as_ptr(),
                    remove.len(),
                    1.0,
                    2.25,
                    buf.as_mut_ptr(),
                    4,
                    std::ptr::null_mut(),
                    &mut t,
                ),
                ERR_INVALID
            );
        }
        assert_eq!((buf, t), ([7; 4], -888.0));
    }

    #[test]
    fn shell_thickness_and_edit_validation_rules() {
        assert_eq!(validate_shell_thickness(1.5, 0.0), Ok(1.5));
        assert_eq!(
            validate_shell_thickness(0.0, 0.0),
            Err(ShellEditError::InvalidThickness)
        );
        assert_eq!(
            validate_shell_thickness(-0.5, 0.0),
            Err(ShellEditError::InvalidThickness)
        );
        assert_eq!(
            validate_shell_thickness(f64::INFINITY, 0.0),
            Err(ShellEditError::InvalidThickness)
        );
        assert_eq!(
            validate_shell_thickness(1e-7, 1e-6),
            Err(ShellEditError::InvalidThickness)
        );
        assert_eq!(
            validate_shell_thickness(1.0, -1e-6),
            Err(ShellEditError::InvalidInput)
        );

        let (faces, t) =
            validate_shell_edit(true, true, &[6, 2, 6, 1], 1.0, 2.5).expect("valid shell edit");
        assert_eq!(faces, vec![1, 2, 6]);
        assert_eq!(t, 2.5);

        assert_eq!(
            validate_shell_edit(false, true, &[1], 1.0, 2.0),
            Err(ShellEditError::NotShell)
        );
        assert_eq!(
            validate_shell_edit(true, false, &[1], 1.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[], 1.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[0], 1.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[-2], 1.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[i64::from(u32::MAX) + 1], 1.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[1], 0.0, 2.0),
            Err(ShellEditError::InvalidRecipe)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[1], 1.0, 0.0),
            Err(ShellEditError::InvalidThickness)
        );
        assert_eq!(
            validate_shell_edit(true, true, &[1], 1.0, -3.0),
            Err(ShellEditError::InvalidThickness)
        );
    }

    #[test]
    fn abi_contracts_preserve_sentinels_and_support_two_pass_short_buffer() {
        let pt = [1.0, 2.0, 4.0];
        let ft = [1.0, 2.0, 1.0];
        let nm = [0.0, 0.0, 2.0];
        let mut out_d = -999.0_f64;

        let rc = unsafe {
            narwhal_pure_core_through_point_distance_v1(
                pt.as_ptr(),
                ft.as_ptr(),
                nm.as_ptr(),
                1e-6,
                &mut out_d,
            )
        };
        assert_eq!(rc, OK);
        assert!((out_d - 3.0).abs() < 1e-12);

        // Zero distance leaves out_d untouched
        let mut sentinel_d = -777.0_f64;
        let rc_zero = unsafe {
            narwhal_pure_core_through_point_distance_v1(
                ft.as_ptr(),
                ft.as_ptr(),
                nm.as_ptr(),
                1e-6,
                &mut sentinel_d,
            )
        };
        assert_eq!(rc_zero, ERR_ZERO_DISTANCE);
        assert_eq!(sentinel_d, -777.0);

        // Overlapping input & output rejected without write
        let mut shared = [1.0, 2.0, 4.0];
        let rc_ov = unsafe {
            narwhal_pure_core_through_point_distance_v1(
                shared.as_ptr(),
                ft.as_ptr(),
                nm.as_ptr(),
                1e-6,
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov, ERR_INVALID);
        assert_eq!(shared, [1.0, 2.0, 4.0]);

        // Two-pass short buffer on validate_shell_edit
        let remove = [5_i64, 2, 5, 1];
        let mut out_buf = [0xA5A5_5A5A_u32; 4];
        let mut out_len = 0xDEAD_usize;
        let mut out_t = -555.0_f64;

        let rc_short = unsafe {
            narwhal_pure_core_validate_shell_edit_v1(
                1,
                1,
                remove.as_ptr(),
                remove.len(),
                1.0,
                2.25,
                out_buf.as_mut_ptr(),
                2,
                &mut out_len,
                &mut out_t,
            )
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(out_len, 3);
        assert_eq!(out_buf, [0xA5A5_5A5A; 4]);
        assert_eq!(out_t, -555.0);

        // Sufficient buffer succeeds and leaves trailing slot untouched
        let rc_ok = unsafe {
            narwhal_pure_core_validate_shell_edit_v1(
                1,
                1,
                remove.as_ptr(),
                remove.len(),
                1.0,
                2.25,
                out_buf.as_mut_ptr(),
                4,
                &mut out_len,
                &mut out_t,
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(out_len, 3);
        assert_eq!(out_buf, [1, 2, 5, 0xA5A5_5A5A]);
        assert_eq!(out_t, 2.25);

        // Non-shell refusal writes nothing
        let mut buf2 = [0xA5A5_5A5A_u32; 2];
        let mut len2 = 99_usize;
        let mut t2 = -123.0_f64;
        let rc_ns = unsafe {
            narwhal_pure_core_validate_shell_edit_v1(
                0,
                1,
                remove.as_ptr(),
                remove.len(),
                1.0,
                2.25,
                buf2.as_mut_ptr(),
                2,
                &mut len2,
                &mut t2,
            )
        };
        assert_eq!(rc_ns, ERR_NOT_SHELL);
        assert_eq!(len2, 99);
        assert_eq!(buf2, [0xA5A5_5A5A; 2]);
        assert_eq!(t2, -123.0);
    }

    #[test]
    fn abi_exports_work_with_maybe_uninit_outputs() {
        use std::mem::MaybeUninit;

        // Asymmetric tilted normal (2, -3, 6) has exact norm 7; tang = (3, 2, 0) is orthogonal
        // to normal (2*3 + (-3)*2 + 6*0 = 0), so foot + 3.5*unit_n + 4.0*tang projects to +3.5.
        let ft = [1.5_f64, -2.0, 0.75];
        let nm = [2.0_f64, -3.0, 6.0];
        let pt = [
            ft[0] + 3.5 * (2.0 / 7.0) + 4.0 * 3.0,
            ft[1] + 3.5 * (-3.0 / 7.0) + 4.0 * 2.0,
            ft[2] + 3.5 * (6.0 / 7.0),
        ];
        let mut out_d = MaybeUninit::<f64>::uninit();
        let rc_tp = unsafe {
            narwhal_pure_core_through_point_distance_v1(
                pt.as_ptr(),
                ft.as_ptr(),
                nm.as_ptr(),
                1e-6,
                out_d.as_mut_ptr(),
            )
        };
        assert_eq!(rc_tp, OK);
        let d = unsafe { out_d.assume_init() };
        assert!((d - 3.5).abs() < 1e-12);

        let mut out_th = MaybeUninit::<f64>::uninit();
        let rc_th = unsafe {
            narwhal_pure_core_validate_shell_thickness_v1(1.375, 1e-6, out_th.as_mut_ptr())
        };
        assert_eq!(rc_th, OK);
        assert_eq!(unsafe { out_th.assume_init() }, 1.375);

        let remove = [6_i64, 1, 6, 3];
        let mut out_buf = [MaybeUninit::<u32>::uninit(); 4];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut out_t = MaybeUninit::<f64>::uninit();
        let rc_se = unsafe {
            narwhal_pure_core_validate_shell_edit_v1(
                1,
                1,
                remove.as_ptr(),
                remove.len(),
                1.0,
                0.625,
                out_buf.as_mut_ptr().cast::<u32>(),
                out_buf.len(),
                out_len.as_mut_ptr(),
                out_t.as_mut_ptr(),
            )
        };
        assert_eq!(rc_se, OK);
        let count = unsafe { out_len.assume_init() };
        assert_eq!(count, 3);
        let faces: Vec<u32> = out_buf[..count]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        assert_eq!(faces, vec![1, 3, 6]);
        assert_eq!(unsafe { out_t.assume_init() }, 0.625);

        // offset_srf_distances_v1 with MaybeUninit outputs
        let mut out_dists = [MaybeUninit::<f64>::uninit(); 2];
        let mut out_dlen = MaybeUninit::<usize>::uninit();
        let rc_od = unsafe {
            narwhal_pure_core_offset_srf_distances_v1(
                -2.0,
                1,
                1e-6,
                out_dists.as_mut_ptr().cast::<f64>(),
                out_dists.len(),
                out_dlen.as_mut_ptr(),
            )
        };
        assert_eq!(rc_od, OK);
        let dcount = unsafe { out_dlen.assume_init() };
        assert_eq!(dcount, 2);
        let dists: Vec<f64> = out_dists[..dcount]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        assert_eq!(dists, vec![2.0, -2.0]);
    }

    #[test]
    fn offset_srf_distances_policy_and_abi_contracts() {
        assert_eq!(offset_srf_distances(2.0, false, 1e-6), Ok((1, [2.0, 0.0])));
        assert_eq!(
            offset_srf_distances(-2.5, false, 1e-6),
            Ok((1, [-2.5, 0.0]))
        );
        assert_eq!(offset_srf_distances(2.0, true, 1e-6), Ok((2, [2.0, -2.0])));
        assert_eq!(offset_srf_distances(-2.0, true, 1e-6), Ok((2, [2.0, -2.0])));
        assert_eq!(
            offset_srf_distances(0.0, true, 0.0),
            Err(OffsetSrfPlanError::ZeroDistance)
        );
        assert_eq!(
            offset_srf_distances(5e-7, true, 1e-6),
            Err(OffsetSrfPlanError::ZeroDistance)
        );
        assert_eq!(
            offset_srf_distances(f64::NAN, true, 1e-6),
            Err(OffsetSrfPlanError::InvalidInput)
        );
        assert_eq!(
            offset_srf_distances(f64::INFINITY, true, 1e-6),
            Err(OffsetSrfPlanError::InvalidInput)
        );
        assert_eq!(
            offset_srf_distances(2.0, true, -1e-6),
            Err(OffsetSrfPlanError::InvalidInput)
        );

        // Short buffer reports required count without touching out_distances.
        let mut buf = [-99.0_f64; 2];
        let mut len = 77_usize;
        let rc_short = unsafe {
            narwhal_pure_core_offset_srf_distances_v1(2.0, 1, 1e-6, buf.as_mut_ptr(), 1, &mut len)
        };
        assert_eq!(rc_short, ERR_SHORT_BUFFER);
        assert_eq!(len, 2);
        assert_eq!(buf, [-99.0, -99.0]);

        // Zero distance leaves both outputs untouched.
        let mut len2 = 55_usize;
        let rc_zero = unsafe {
            narwhal_pure_core_offset_srf_distances_v1(0.0, 1, 1e-6, buf.as_mut_ptr(), 2, &mut len2)
        };
        assert_eq!(rc_zero, ERR_ZERO_DISTANCE);
        assert_eq!(len2, 55);
        assert_eq!(buf, [-99.0, -99.0]);

        // Null out_len fails with ERR_INVALID.
        let rc_null = unsafe {
            narwhal_pure_core_offset_srf_distances_v1(
                2.0,
                1,
                1e-6,
                buf.as_mut_ptr(),
                2,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc_null, ERR_INVALID);
    }

    #[test]
    fn plan_offset_polysurface_handles_closed_solid_and_open_polysurface() {
        for solid in [false, true] {
            let plan = plan_offset_polysurface(1.0, solid, true, true, 1e-6)
                .expect("closed solid outward offset");
            assert_eq!(plan.distance, 1.0);
            assert!(!plan.thickening);
            assert!(plan.expect_closed);
        }
        let inward = plan_offset_polysurface(-0.5, true, true, true, 1e-6)
            .expect("closed solid inward offset");
        assert_eq!(inward.distance, -0.5);
        assert!(!inward.thickening);
        assert!(inward.expect_closed);

        let open_solid = plan_offset_polysurface(1.0, true, true, false, 1e-6)
            .expect("open polysurface thickened");
        assert!(open_solid.thickening);
        assert!(open_solid.expect_closed);

        let open_shell =
            plan_offset_polysurface(1.0, false, true, false, 1e-6).expect("open polysurface shell");
        assert!(!open_shell.thickening);
        assert!(!open_shell.expect_closed);
    }

    #[test]
    fn plan_offset_polysurface_refuses_zero_invalid_and_round_corner() {
        assert_eq!(
            plan_offset_polysurface(0.0, true, true, true, 1e-6),
            Err(OffsetPolysurfaceError::ZeroDistance)
        );
        assert_eq!(
            plan_offset_polysurface(5e-7, true, true, true, 1e-6),
            Err(OffsetPolysurfaceError::ZeroDistance)
        );
        assert_eq!(
            plan_offset_polysurface(1.0, true, false, true, 1e-6),
            Err(OffsetPolysurfaceError::UnsupportedCorner)
        );
        assert_eq!(
            plan_offset_polysurface(f64::NAN, true, true, true, 1e-6),
            Err(OffsetPolysurfaceError::InvalidInput)
        );
        assert_eq!(
            plan_offset_polysurface(1.0, true, true, true, -1e-6),
            Err(OffsetPolysurfaceError::InvalidInput)
        );
    }

    #[test]
    fn plan_offset_polysurface_c_abi_guards_outputs_and_flags() {
        let mut out_d = -99.0_f64;
        let mut out_th = 0xAA_u8;
        let mut out_cl = 0xBB_u8;
        let rc = unsafe {
            narwhal_pure_core_plan_offset_polysurface_v1(
                1.0,
                1,
                1,
                0,
                1e-6,
                &mut out_d,
                &mut out_th,
                &mut out_cl,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_d, 1.0);
        assert_eq!(out_th, 1);
        assert_eq!(out_cl, 1);

        out_d = -77.0;
        out_th = 0xCC;
        out_cl = 0xDD;
        let rc_round = unsafe {
            narwhal_pure_core_plan_offset_polysurface_v1(
                1.0,
                1,
                0,
                1,
                1e-6,
                &mut out_d,
                &mut out_th,
                &mut out_cl,
            )
        };
        assert_eq!(rc_round, ERR_UNSUPPORTED_CORNER);
        assert_eq!(out_d, -77.0);
        assert_eq!(out_th, 0xCC);
        assert_eq!(out_cl, 0xDD);

        let rc_flag = unsafe {
            narwhal_pure_core_plan_offset_polysurface_v1(
                1.0,
                2,
                1,
                1,
                1e-6,
                &mut out_d,
                &mut out_th,
                &mut out_cl,
            )
        };
        assert_eq!(rc_flag, ERR_INVALID);
        assert_eq!(out_d, -77.0);
        assert_eq!(out_th, 0xCC);
        assert_eq!(out_cl, 0xDD);

        let rc_overlap = unsafe {
            narwhal_pure_core_plan_offset_polysurface_v1(
                1.0,
                1,
                1,
                1,
                1e-6,
                &mut out_d,
                &mut out_th,
                &mut out_th,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
    }
}
