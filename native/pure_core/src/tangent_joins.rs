//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Shared pure-Rust tangent-join classification and split/merge planning for
//! `ExtrudeCrv`, `ExtrudeSrf`, and `Revolve`.
//!
//! `OURS:` Real corners (non-tangent kinks) split in BOTH `SplitAtTangents=Yes`
//! and `SplitAtTangents=No` modes, unchanged. Tangent-continuous joins (G1
//! within the document angle tolerance) split into separate faces when
//! `SplitAtTangents=Yes` and merge across the join when `SplitAtTangents=No`.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::{size_of, MaybeUninit};

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_BAD_ANGLE: i32 = 2;
const ERR_INVALID: i32 = -1;

const TANGENT_JOINS_ABI_VERSION: u32 = 1;
use crate::detmath::DetMath;

const MIN_TANGENT_NORM: f64 = 1e-12;

/// Default G1 angle tolerance in radians (1 degree), matching `Revolve` and OCCT
/// extrusion kink breaks.
pub const DEFAULT_TANGENT_ANGLE_TOL_RAD: f64 = std::f64::consts::PI / 180.0;

/// Hard upper bound on join count accepted across the C ABI.
pub const MAX_TANGENT_JOINS: usize = 20_000;

/// Classification of one polycurve segment join from its outgoing and incoming
/// one-sided tangents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    /// G1-continuous join within the angle tolerance.
    Tangent,
    /// Non-tangent kink / corner (including cusps and degenerate tangents).
    Corner,
}

/// Pair of one-sided 3D tangents `(t_prev, t_next)` at a polycurve join.
pub type TangentPair = ([f64; 3], [f64; 3]);

/// Errors produced by tangent-join classification and split/merge planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TangentJoinError {
    /// Angle tolerance was non-finite or outside `[0, PI]` radians.
    InvalidAngleTolerance,
}

fn valid_angle_tolerance(angle_tol_rad: f64) -> Result<(), TangentJoinError> {
    if !angle_tol_rad.is_finite() || !(0.0..=std::f64::consts::PI).contains(&angle_tol_rad) {
        return Err(TangentJoinError::InvalidAngleTolerance);
    }
    Ok(())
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

/// Classify every join in `join_tangents` as [`JoinKind::Tangent`] or [`JoinKind::Corner`].
pub fn classify_joins(
    join_tangents: &[TangentPair],
    angle_tol_rad: f64,
) -> Result<Vec<JoinKind>, TangentJoinError> {
    valid_angle_tolerance(angle_tol_rad)?;
    Ok(join_tangents
        .iter()
        .map(|&(t_prev, t_next)| {
            if is_tangent_join(t_prev, t_next, angle_tol_rad) {
                JoinKind::Tangent
            } else {
                JoinKind::Corner
            }
        })
        .collect())
}

/// Decide for each polycurve segment join whether the two adjacent segments
/// should merge across the join (`true`) or remain separate split edges (`false`).
///
/// - When `split_at_tangents == true`: every join returns `false` (split at
///   tangent joins AND real corners).
/// - When `split_at_tangents == false`: [`JoinKind::Tangent`] returns `true`
///   (keep merged) and [`JoinKind::Corner`] returns `false` (`OURS:` real
///   corners split in both modes).
pub fn plan_tangent_merges(
    join_tangents: &[TangentPair],
    angle_tol_rad: f64,
    split_at_tangents: bool,
) -> Result<Vec<bool>, TangentJoinError> {
    valid_angle_tolerance(angle_tol_rad)?;
    if split_at_tangents {
        return Ok(vec![false; join_tangents.len()]);
    }
    Ok(join_tangents
        .iter()
        .map(|&(t_prev, t_next)| is_tangent_join(t_prev, t_next, angle_tol_rad))
        .collect())
}

/// Return the ascending 0-based join indices that must split into separate edges/faces.
///
/// - When `split_at_tangents == true`: splits at tangent joins AND real corners.
/// - When `split_at_tangents == false`: splits ONLY at real corners, keeping
///   tangent joins merged (`OURS`).
pub fn plan_tangent_splits(
    join_tangents: &[TangentPair],
    angle_tol_rad: f64,
    split_at_tangents: bool,
) -> Result<Vec<usize>, TangentJoinError> {
    let merges = plan_tangent_merges(join_tangents, angle_tol_rad, split_at_tangents)?;
    Ok(merges
        .into_iter()
        .enumerate()
        .filter_map(|(idx, merge)| (!merge).then_some(idx))
        .collect())
}

fn parse_tangent_pairs(tangents: *const f64, join_count: usize) -> Result<Vec<TangentPair>, i32> {
    let Some(tangent_floats) = join_count.checked_mul(6) else {
        return Err(ERR_INVALID);
    };
    let Some(raw_tangents) = (unsafe { checked_slice(tangents, tangent_floats) }) else {
        return Err(ERR_INVALID);
    };
    let mut pairs = Vec::with_capacity(join_count);
    for chunk in raw_tangents.chunks_exact(6) {
        let [tx0, ty0, tz0, tx1, ty1, tz1] = chunk else {
            return Err(ERR_INVALID);
        };
        pairs.push(([*tx0, *ty0, *tz0], [*tx1, *ty1, *tz1]));
    }
    Ok(pairs)
}

/// Return the ABI version for the shared tangent-join exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_tangent_joins_abi() -> u32 {
    TANGENT_JOINS_ABI_VERSION
}

/// Plan 0-based split join indices for `ExtrudeCrv` / `ExtrudeSrf` across the C ABI.
///
/// `tangents` holds `join_count * 6` `f64` values: for each join `j`,
/// `[t_prev_x, t_prev_y, t_prev_z, t_next_x, t_next_y, t_next_z]`.
///
/// Returns:
/// - `0`: success; `*out_len` is `splits.len()` and `out_splits[0..*out_len]`
///   receives the ascending 0-based join indices that split.
/// - `1`: `out_capacity < splits.len()`; `*out_len` receives `splits.len()` and
///   `out_splits` is untouched.
/// - `2`: invalid `angle_tol_rad` (non-finite or outside `[0, PI]`); neither
///   `out_splits` nor `out_len` is written.
/// - `-1`: malformed ABI input (null/misaligned/overlapping buffers, flag > 1,
///   or count/capacity > `MAX_TANGENT_JOINS`); neither `out_splits` nor
///   `out_len` is written.
///
/// # Safety
/// For non-zero `join_count`, `tangents` must reference `join_count * 6`
/// readable `f64` values. `out_len` must reference one writable `usize`,
/// `out_splits` must reference `out_capacity` writable `u32` slots (or be null
/// when `out_capacity == 0`), and `tangents`, `out_splits`, and `out_len` must
/// not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plan_tangent_splits_v1(
    tangents: *const f64,
    join_count: usize,
    angle_tol_rad: f64,
    split_at_tangents: u8,
    out_splits: *mut u32,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if split_at_tangents > 1 || join_count > MAX_TANGENT_JOINS || out_capacity > MAX_TANGENT_JOINS {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_splits.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    let Some(tangent_floats) = join_count.checked_mul(6) else {
        return ERR_INVALID;
    };
    if ranges_overlap(
        out_splits.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) || ranges_overlap(
        tangents,
        tangent_floats,
        out_splits.cast_const(),
        out_capacity,
    ) || ranges_overlap(tangents, tangent_floats, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let pairs = match parse_tangent_pairs(tangents, join_count) {
        Ok(pairs) => pairs,
        Err(code) => return code,
    };
    let splits = match plan_tangent_splits(&pairs, angle_tol_rad, split_at_tangents != 0) {
        Ok(indices) => indices,
        Err(TangentJoinError::InvalidAngleTolerance) => return ERR_BAD_ANGLE,
    };

    let mut encoded = Vec::with_capacity(splits.len());
    for idx in splits {
        let Ok(v) = u32::try_from(idx) else {
            return ERR_INVALID;
        };
        encoded.push(v);
    }

    unsafe {
        out_len.write(encoded.len());
    }
    if out_capacity < encoded.len() {
        return ERR_SHORT;
    }
    for (pos, idx) in encoded.iter().enumerate() {
        unsafe {
            out_splits.add(pos).write(*idx);
        }
    }
    OK
}

/// Classify polycurve joins across the C ABI (`1` = tangent, `0` = corner).
///
/// Returns:
/// - `0`: success; `*out_len` is `join_count` and `out_kinds[0..join_count]`
///   receives `1` (`JoinKind::Tangent`) or `0` (`JoinKind::Corner`).
/// - `1`: `out_capacity < join_count`; `*out_len` receives `join_count` and
///   `out_kinds` is untouched.
/// - `2`: invalid `angle_tol_rad`; neither `out_kinds` nor `out_len` is written.
/// - `-1`: malformed ABI input; neither `out_kinds` nor `out_len` is written.
///
/// # Safety
/// For non-zero `join_count`, `tangents` must reference `join_count * 6`
/// readable `f64` values. `out_len` must reference one writable `usize`,
/// `out_kinds` must reference `out_capacity` writable `u8` slots (or be null
/// when `out_capacity == 0`), and `tangents`, `out_kinds`, and `out_len` must
/// not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_classify_tangent_joins_v1(
    tangents: *const f64,
    join_count: usize,
    angle_tol_rad: f64,
    out_kinds: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if join_count > MAX_TANGENT_JOINS || out_capacity > MAX_TANGENT_JOINS {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_kinds.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    let Some(tangent_floats) = join_count.checked_mul(6) else {
        return ERR_INVALID;
    };
    if ranges_overlap(
        out_kinds.cast_const(),
        out_capacity,
        out_len.cast_const(),
        1,
    ) || ranges_overlap(
        tangents,
        tangent_floats,
        out_kinds.cast_const(),
        out_capacity,
    ) || ranges_overlap(tangents, tangent_floats, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let pairs = match parse_tangent_pairs(tangents, join_count) {
        Ok(pairs) => pairs,
        Err(code) => return code,
    };
    let kinds = match classify_joins(&pairs, angle_tol_rad) {
        Ok(kinds) => kinds,
        Err(TangentJoinError::InvalidAngleTolerance) => return ERR_BAD_ANGLE,
    };

    unsafe {
        out_len.write(kinds.len());
    }
    if out_capacity < kinds.len() {
        return ERR_SHORT;
    }
    for (idx, kind) in kinds.iter().enumerate() {
        let code = match kind {
            JoinKind::Tangent => 1_u8,
            JoinKind::Corner => 0_u8,
        };
        unsafe {
            out_kinds.add(idx).write(code);
        }
    }
    OK
}

// Allow direct uninitialized-buffer verification via `MaybeUninit`.
#[allow(dead_code)]
fn _maybe_uninit_marker(_: MaybeUninit<u32>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_joins_distinguishes_tangent_from_corners() {
        let tol = DEFAULT_TANGENT_ANGLE_TOL_RAD;
        let joins = [
            ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),  // exact tangent
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),  // 90 deg corner
            ([0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]), // 90 deg corner
            ([1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]), // 180 deg cusp
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),  // degenerate
        ];
        assert_eq!(
            classify_joins(&joins, tol),
            Ok(vec![
                JoinKind::Tangent,
                JoinKind::Corner,
                JoinKind::Corner,
                JoinKind::Corner,
                JoinKind::Corner,
            ])
        );
    }

    #[test]
    fn plan_splits_keeps_corners_in_both_modes_and_splits_tangents_only_when_enabled() {
        let tol = DEFAULT_TANGENT_ANGLE_TOL_RAD;
        let joins = [
            ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), // 0: tangent join
            ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]), // 1: 90 deg corner
            ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), // 2: tangent join
        ];
        assert_eq!(plan_tangent_splits(&joins, tol, false), Ok(vec![1]));
        assert_eq!(plan_tangent_splits(&joins, tol, true), Ok(vec![0, 1, 2]));
    }
}
