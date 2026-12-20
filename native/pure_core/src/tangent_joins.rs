//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Shared pure-Rust tangent-join classification and split/merge planning for
//! `ExtrudeCrv`, `ExtrudeSrf`, and `Revolve`.
//!
//! `OURS:` Real corners (non-tangent kinks) split in BOTH `SplitAtTangents=Yes`
//! and `SplitAtTangents=No` modes, unchanged. Tangent-continuous joins (G1
//! within the document angle tolerance) split into separate faces when
//! `SplitAtTangents=Yes` and merge across the join when `SplitAtTangents=No`.

use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use crate::nurbs_trim::trimmed;
use crate::{checked_slice, raw_span_is_valid};
use std::mem::{size_of, MaybeUninit};

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_BAD_ANGLE: i32 = 2;
const ERR_INVALID: i32 = -1;

const TANGENT_JOINS_ABI_VERSION: u32 = 1;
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

/// Exact openNURBS-format NURBS curve data (`knots.len() == cv_count + order - 2`,
/// `cvs` stored as homogeneous `[x*w, y*w, z*w, w]`).
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsData {
    pub order: usize,
    pub rational: bool,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
}

const PARAM_JOIN_EPS: f64 = 1e-12;
const CLOSED_POINT_TOL: f64 = 1e-6;

fn pt_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn pt_norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn eval_one_sided_tangent(nurbs: &Nurbs<'_>, t: f64, side: i32) -> [f64; 3] {
    let [_, d1, d2] = nurbs.evaluate_from_side(t, 2, side);
    if d1.iter().all(|v| v.is_finite()) && pt_norm(d1) > MIN_TANGENT_NORM {
        return d1;
    }
    if d2.iter().all(|v| v.is_finite()) && pt_norm(d2) > MIN_TANGENT_NORM {
        return if side < 0 {
            [-d2[0], -d2[1], -d2[2]]
        } else {
            d2
        };
    }
    [0.0, 0.0, 0.0]
}

/// Evaluate the outgoing start tangent and incoming end tangent of a NURBS curve.
pub fn nurbs_end_tangents(curve: &NurbsData) -> Option<([f64; 3], [f64; 3])> {
    let nurbs = Nurbs::new(curve.order, &curve.knots, &curve.cvs, curve.rational)?;
    let (t0, t1) = nurbs.domain();
    if !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
        return None;
    }
    Some((
        eval_one_sided_tangent(&nurbs, t0, 2),
        eval_one_sided_tangent(&nurbs, t1, -2),
    ))
}

/// Return `Some((start, end))` when every control point of `curve` lies monotonically
/// along the straight chord `[start, end]` with non-zero length.
pub fn is_straight_nurbs(curve: &NurbsData, tol: f64) -> Option<([f64; 3], [f64; 3])> {
    if !tol.is_finite() || tol < 0.0 || curve.cvs.len() < 8 || !curve.cvs.len().is_multiple_of(4) {
        return None;
    }
    let mut pts = Vec::with_capacity(curve.cvs.len() / 4);
    for h in curve.cvs.chunks_exact(4) {
        let [hx, hy, hz, w] = *h else {
            return None;
        };
        if !hx.is_finite() || !hy.is_finite() || !hz.is_finite() || !w.is_finite() || w <= 0.0 {
            return None;
        }
        pts.push([hx / w, hy / w, hz / w]);
    }
    let start = *pts.first()?;
    let end = *pts.last()?;
    let chord = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
    let len = pt_norm(chord);
    if !len.is_finite() || len <= tol.max(MIN_TANGENT_NORM) {
        return None;
    }
    let dir = [chord[0] / len, chord[1] / len, chord[2] / len];
    let dist_tol = tol * len.max(1.0);
    let mut prev_proj = -f64::INFINITY;
    for p in &pts {
        let rel = [p[0] - start[0], p[1] - start[1], p[2] - start[2]];
        let proj = rel[0] * dir[0] + rel[1] * dir[1] + rel[2] * dir[2];
        if proj < -dist_tol || proj > len + dist_tol || proj + dist_tol < prev_proj {
            return None;
        }
        prev_proj = prev_proj.max(proj);
        let cx = rel[1] * dir[2] - rel[2] * dir[1];
        let cy = rel[2] * dir[0] - rel[0] * dir[2];
        let cz = rel[0] * dir[1] - rel[1] * dir[0];
        if pt_norm([cx, cy, cz]) > dist_tol {
            return None;
        }
    }
    Some((start, end))
}

fn is_clamped_nurbs(curve: &NurbsData) -> bool {
    if curve.order < 2 || !curve.cvs.len().is_multiple_of(4) {
        return false;
    }
    let count = curve.cvs.len() / 4;
    if count < curve.order || curve.knots.len() != count + curve.order - 2 {
        return false;
    }
    let degree = curve.order - 1;
    let Some(t0) = curve.knots.get(degree - 1).copied() else {
        return false;
    };
    let Some(t1) = curve.knots.get(count - 1).copied() else {
        return false;
    };
    let Some(head) = curve.knots.get(..degree) else {
        return false;
    };
    let Some(tail) = curve.knots.get(count - 1..) else {
        return false;
    };
    head.iter().all(|&k| (k - t0).abs() <= PARAM_JOIN_EPS)
        && tail.iter().all(|&k| (k - t1).abs() <= PARAM_JOIN_EPS)
}

fn concat_same_order_nurbs(a: &NurbsData, b: &NurbsData) -> Option<NurbsData> {
    if a.order != b.order || !is_clamped_nurbs(a) || !is_clamped_nurbs(b) {
        return None;
    }
    let degree = a.order - 1;
    let count_a = a.cvs.len() / 4;
    let a_t1 = *a.knots.get(count_a - 1)?;
    let b_t0 = *b.knots.get(degree - 1)?;
    let a_end_w = *a.cvs.last()?;
    let b_start_w = *b.cvs.get(3)?;
    if !a_end_w.is_finite() || !b_start_w.is_finite() || a_end_w <= 0.0 || b_start_w <= 0.0 {
        return None;
    }
    let w_scale = a_end_w / b_start_w;
    let shift = a_t1 - b_t0;
    let mut knots = Vec::with_capacity(a.knots.len() + b.knots.len() - degree);
    knots.extend_from_slice(&a.knots);
    for &k in b.knots.get(degree..)? {
        knots.push(k + shift);
    }
    let mut cvs = Vec::with_capacity(a.cvs.len() + b.cvs.len() - 4);
    cvs.extend_from_slice(&a.cvs);
    for &v in b.cvs.get(4..)? {
        cvs.push(v * w_scale);
    }
    Some(NurbsData {
        order: a.order,
        rational: a.rational || b.rational,
        knots,
        cvs,
    })
}

fn elevate_bezier_span_once(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
) -> Option<NurbsData> {
    let degree = order.checked_sub(1)?;
    if degree == 0 || cvs.len() != order * 4 || knots.len() != 2 * degree {
        return None;
    }
    let t0 = *knots.first()?;
    let t1 = *knots.last()?;
    let new_order = order + 1;
    let new_degree = degree + 1;
    let mut new_knots = Vec::with_capacity(2 * new_degree);
    new_knots.resize(new_degree, t0);
    new_knots.resize(2 * new_degree, t1);
    let mut new_cvs = Vec::with_capacity(new_order * 4);
    new_cvs.extend_from_slice(cvs.get(0..4)?);
    let denom = new_degree as f64;
    for i in 1..=degree {
        let alpha = i as f64 / denom;
        let beta = 1.0 - alpha;
        let prev = cvs.get((i - 1) * 4..i * 4)?;
        let curr = cvs.get(i * 4..(i + 1) * 4)?;
        for k in 0..4 {
            new_cvs.push(alpha * prev.get(k)? + beta * curr.get(k)?);
        }
    }
    new_cvs.extend_from_slice(cvs.get(degree * 4..order * 4)?);
    Some(NurbsData {
        order: new_order,
        rational,
        knots: new_knots,
        cvs: new_cvs,
    })
}

fn elevate_nurbs_to_order(curve: &NurbsData, target_order: usize) -> Option<NurbsData> {
    if curve.order > target_order {
        return None;
    }
    if curve.order == target_order {
        return Some(curve.clone());
    }
    let nurbs = Nurbs::new(curve.order, &curve.knots, &curve.cvs, curve.rational)?;
    let (t0, t1) = nurbs.domain();
    if !t0.is_finite() || !t1.is_finite() || t0 >= t1 {
        return None;
    }
    let mut breaks = vec![t0];
    let count = curve.cvs.len() / 4;
    for &k in curve.knots.get(curve.order - 1..count - 1)? {
        if k > *breaks.last()? + PARAM_JOIN_EPS && k < t1 - PARAM_JOIN_EPS {
            breaks.push(k);
        }
    }
    breaks.push(t1);
    let mut acc: Option<NurbsData> = None;
    for win in breaks.windows(2) {
        let [a, b] = *win else {
            return None;
        };
        let (sk, sc) = trimmed(curve.order, curve.rational, &curve.knots, &curve.cvs, a, b)?;
        let mut span = NurbsData {
            order: curve.order,
            rational: curve.rational,
            knots: sk,
            cvs: sc,
        };
        while span.order < target_order {
            span = elevate_bezier_span_once(span.order, span.rational, &span.knots, &span.cvs)?;
        }
        acc = Some(match acc {
            None => span,
            Some(prev) => concat_same_order_nurbs(&prev, &span)?,
        });
    }
    acc
}

/// Merge two adjacent clamped NURBS curves `a` and `b` end-to-end into a single
/// clamped NURBS curve, degree-elevating the lower-order curve if needed.
pub fn merge_nurbs_pair(a: &NurbsData, b: &NurbsData) -> Option<NurbsData> {
    let target_order = a.order.max(b.order);
    let ea = elevate_nurbs_to_order(a, target_order)?;
    let eb = elevate_nurbs_to_order(b, target_order)?;
    concat_same_order_nurbs(&ea, &eb)
}

fn collect_knot_join_params(
    order: usize,
    knots: &[f64],
    count: usize,
    t_min: f64,
    t_max: f64,
) -> Vec<f64> {
    let degree = order.saturating_sub(1);
    let min_mult = degree.saturating_sub(1).max(1);
    let mut out = Vec::new();
    let Some(interior) = knots.get(order.saturating_sub(1)..count.saturating_sub(1)) else {
        return out;
    };
    let mut idx = 0;
    while idx < interior.len() {
        let Some(&u) = interior.get(idx) else {
            break;
        };
        let mut mult = 1_usize;
        while let Some(&next_u) = interior.get(idx + mult) {
            if (next_u - u).abs() <= PARAM_JOIN_EPS {
                mult += 1;
            } else {
                break;
            }
        }
        if mult >= min_mult
            && u > t_min + PARAM_JOIN_EPS
            && u < t_max - PARAM_JOIN_EPS
            && out.last().is_none_or(|&prev| u - prev > PARAM_JOIN_EPS)
        {
            out.push(u);
        }
        idx += mult;
    }
    out
}

/// Plan polyline vertices for `ExtrudeCrv` / `ExtrudeSrf` according to `split_at_tangents`.
///
/// - When `split_at_tangents == true`: keeps every vertex so collinear segments
///   remain separate edges/faces.
/// - When `split_at_tangents == false`: merges collinear interior vertices
///   (tangent joins) while keeping every non-collinear corner vertex.
pub fn plan_polyline_points_for_extrusion(
    points: &[[f64; 3]],
    angle_tol_rad: f64,
    split_at_tangents: bool,
) -> Result<Vec<[f64; 3]>, TangentJoinError> {
    valid_angle_tolerance(angle_tol_rad)?;
    if split_at_tangents || points.len() < 3 {
        return Ok(points.to_vec());
    }
    let Some(&first) = points.first() else {
        return Ok(points.to_vec());
    };
    let Some(&last) = points.last() else {
        return Ok(points.to_vec());
    };
    let is_closed =
        points.len() >= 4 && pt_dist(first, last) <= CLOSED_POINT_TOL * (1.0 + pt_norm(first));

    let mut clean: Vec<[f64; 3]> = Vec::with_capacity(points.len());
    for &p in points {
        if clean
            .last()
            .is_none_or(|&prev| pt_dist(prev, p) > MIN_TANGENT_NORM)
        {
            clean.push(p);
        }
    }
    if is_closed {
        if let (Some(&c0), Some(&cn)) = (clean.first(), clean.last()) {
            if pt_dist(c0, cn) <= CLOSED_POINT_TOL * (1.0 + pt_norm(c0)) {
                clean.pop();
            }
        }
        if clean.len() < 3 {
            return Ok(points.to_vec());
        }
        // Closed polygon vertices (without trailing repeat): clean[0..m]
        let m = clean.len();
        let mut dirs = Vec::with_capacity(m);
        for i in 0..m {
            let Some(&a) = clean.get(i) else {
                return Ok(points.to_vec());
            };
            let Some(&b) = clean.get((i + 1) % m) else {
                return Ok(points.to_vec());
            };
            dirs.push([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
        }
        let mut joins = Vec::with_capacity(m);
        for i in 0..m {
            let Some(&d0) = dirs.get(i) else {
                return Ok(points.to_vec());
            };
            let Some(&d1) = dirs.get((i + 1) % m) else {
                return Ok(points.to_vec());
            };
            joins.push((d0, d1));
        }
        let splits = plan_tangent_splits(&joins, angle_tol_rad, false)?;
        if splits.len() < 3 {
            return Ok(points.to_vec());
        }
        let mut kept: Vec<[f64; 3]> = splits
            .iter()
            .filter_map(|&idx| clean.get((idx + 1) % m).copied())
            .collect();
        if let Some(&k0) = kept.first() {
            kept.push(k0);
        }
        return Ok(kept);
    }

    if clean.len() < 3 {
        return Ok(points.to_vec());
    }
    let m = clean.len() - 1;
    let mut dirs = Vec::with_capacity(m);
    for w in clean.windows(2) {
        let [a, b] = *w else {
            return Ok(points.to_vec());
        };
        dirs.push([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
    }
    let joins: Vec<TangentPair> = dirs
        .windows(2)
        .filter_map(|w| match w {
            [a, b] => Some((*a, *b)),
            _ => None,
        })
        .collect();
    let splits = plan_tangent_splits(&joins, angle_tol_rad, false)?;
    let mut kept = Vec::with_capacity(splits.len() + 2);
    if let Some(&p0) = clean.first() {
        kept.push(p0);
    }
    for j in splits {
        if let Some(&p) = clean.get(j + 1) {
            kept.push(p);
        }
    }
    if let Some(&pn) = clean.last() {
        kept.push(pn);
    }
    Ok(kept)
}

/// Split or merge a NURBS curve (or flattened polycurve) at its segment joins
/// according to `split_at_tangents`.
///
/// `join_params` supplies explicit strictly-interior join parameters (for example,
/// `ON_PolyCurve` leaf boundaries). When `None`, candidate interior joins are
/// detected from interior knots of multiplicity `>= max(1, degree - 1)`.
///
/// Real corners split in both modes; tangent-continuous joins split only when
/// `split_at_tangents == true` and merge into contiguous sub-curves when `false`.
pub fn split_nurbs_for_extrusion(
    order: usize,
    rational: bool,
    knots: &[f64],
    cvs: &[f64],
    join_params: Option<&[f64]>,
    angle_tol_rad: f64,
    split_at_tangents: bool,
) -> Result<Vec<NurbsData>, TangentJoinError> {
    valid_angle_tolerance(angle_tol_rad)?;
    let whole = || NurbsData {
        order,
        rational,
        knots: knots.to_vec(),
        cvs: cvs.to_vec(),
    };
    let Some(nurbs) = Nurbs::new(order, knots, cvs, rational) else {
        return Ok(vec![whole()]);
    };
    let (t_min, t_max) = nurbs.domain();
    if !t_min.is_finite() || !t_max.is_finite() || t_min >= t_max {
        return Ok(vec![whole()]);
    }
    let count = cvs.len() / 4;
    let params: Vec<f64> = match join_params {
        Some(explicit) => {
            let mut v: Vec<f64> = explicit
                .iter()
                .copied()
                .filter(|&u| {
                    u.is_finite() && u > t_min + PARAM_JOIN_EPS && u < t_max - PARAM_JOIN_EPS
                })
                .collect();
            v.sort_by(f64::total_cmp);
            v.dedup_by(|a, b| (*a - *b).abs() <= PARAM_JOIN_EPS);
            v
        }
        None => collect_knot_join_params(order, knots, count, t_min, t_max),
    };
    if params.is_empty() {
        return Ok(vec![whole()]);
    }

    let p_start = nurbs.point(t_min);
    let p_end = nurbs.point(t_max);
    let is_closed = pt_dist(p_start, p_end) <= CLOSED_POINT_TOL * (1.0 + pt_norm(p_start));

    let mut join_tangents = Vec::with_capacity(params.len() + usize::from(is_closed));
    for &u in &params {
        join_tangents.push((
            eval_one_sided_tangent(&nurbs, u, -2),
            eval_one_sided_tangent(&nurbs, u, 2),
        ));
    }
    let interior_count = params.len();
    if is_closed {
        join_tangents.push((
            eval_one_sided_tangent(&nurbs, t_max, -2),
            eval_one_sided_tangent(&nurbs, t_min, 2),
        ));
    }

    let splits = plan_tangent_splits(&join_tangents, angle_tol_rad, split_at_tangents)?;
    if splits.is_empty() {
        return Ok(vec![whole()]);
    }

    let trim_piece = |a: f64, b: f64| -> Option<NurbsData> {
        let (sk, sc) = trimmed(order, rational, knots, cvs, a, b)?;
        Some(NurbsData {
            order,
            rational,
            knots: sk,
            cvs: sc,
        })
    };

    let wrap_seam = is_closed && !splits.contains(&interior_count);
    let mut interior_cuts: Vec<f64> = splits
        .iter()
        .filter_map(|&idx| {
            (idx < interior_count)
                .then(|| params.get(idx).copied())
                .flatten()
        })
        .collect();
    if interior_cuts.is_empty() {
        return Ok(vec![whole()]);
    }

    if !wrap_seam {
        let mut bounds = Vec::with_capacity(interior_cuts.len() + 2);
        bounds.push(t_min);
        bounds.append(&mut interior_cuts);
        bounds.push(t_max);
        let mut out = Vec::with_capacity(bounds.len() - 1);
        for w in bounds.windows(2) {
            let [a, b] = *w else {
                return Ok(vec![whole()]);
            };
            let Some(piece) = trim_piece(a, b) else {
                return Ok(vec![whole()]);
            };
            out.push(piece);
        }
        return Ok(out);
    }

    // Closed curve whose closing seam (t_max -> t_min) is tangent-continuous and stays
    // merged: middle runs come from interior_cuts[i..i+1], and the seam-wrapping run
    // concatenates [last_cut, t_max] + [t_min, first_cut].
    let Some(&first_cut) = interior_cuts.first() else {
        return Ok(vec![whole()]);
    };
    let Some(&last_cut) = interior_cuts.last() else {
        return Ok(vec![whole()]);
    };
    let mut out = Vec::with_capacity(interior_cuts.len());
    for w in interior_cuts.windows(2) {
        let [a, b] = *w else {
            return Ok(vec![whole()]);
        };
        let Some(piece) = trim_piece(a, b) else {
            return Ok(vec![whole()]);
        };
        out.push(piece);
    }
    let Some(tail) = trim_piece(last_cut, t_max) else {
        return Ok(vec![whole()]);
    };
    let Some(head) = trim_piece(t_min, first_cut) else {
        return Ok(vec![whole()]);
    };
    let Some(wrapped) = merge_nurbs_pair(&tail, &head) else {
        return Ok(vec![whole()]);
    };
    out.push(wrapped);
    Ok(out)
}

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

    fn line_plus_tangent_arc_nurbs() -> NurbsData {
        // Degree-2 rational NURBS joining:
        // - segment 0 [0, 1]: straight line (0,0,0) -> (5,0,0) elevated to degree 2
        // - segment 1 [1, 2]: quarter-circle arc (5,0,0) -> (10,5,0) centered at (5,5,0)
        let w_arc = std::f64::consts::FRAC_1_SQRT_2;
        let cvs = vec![
            0.0,
            0.0,
            0.0,
            1.0, // P0
            2.5,
            0.0,
            0.0,
            1.0, // P1 (line midpoint)
            5.0,
            0.0,
            0.0,
            1.0, // P2 (join, tangent +X)
            10.0 * w_arc,
            0.0,
            0.0,
            w_arc, // P3 (arc middle CV at (10,0,0))
            10.0,
            5.0,
            0.0,
            1.0, // P4 (arc end)
        ];
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0];
        NurbsData {
            order: 3,
            rational: true,
            knots,
            cvs,
        }
    }

    #[test]
    fn split_nurbs_splits_line_plus_arc_only_when_split_at_tangents_enabled() {
        let curve = line_plus_tangent_arc_nurbs();
        let merged = split_nurbs_for_extrusion(
            curve.order,
            curve.rational,
            &curve.knots,
            &curve.cvs,
            None,
            DEFAULT_TANGENT_ANGLE_TOL_RAD,
            false,
        )
        .unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0], curve);

        let split = split_nurbs_for_extrusion(
            curve.order,
            curve.rational,
            &curve.knots,
            &curve.cvs,
            None,
            DEFAULT_TANGENT_ANGLE_TOL_RAD,
            true,
        )
        .unwrap();
        assert_eq!(split.len(), 2);
        assert_eq!(
            is_straight_nurbs(&split[0], 1e-9),
            Some(([0.0, 0.0, 0.0], [5.0, 0.0, 0.0]))
        );
        assert!(is_straight_nurbs(&split[1], 1e-9).is_none());
        let arc_nurbs = Nurbs::new(
            split[1].order,
            &split[1].knots,
            &split[1].cvs,
            split[1].rational,
        )
        .unwrap();
        let (a0, a1) = arc_nurbs.domain();
        let mid = arc_nurbs.point(0.5 * (a0 + a1));
        let radial = ((mid[0] - 5.0).dpowi(2) + (mid[1] - 5.0).dpowi(2)).sqrt();
        assert!((radial - 5.0).abs() < 1e-9, "mid={mid:?}");
    }

    #[test]
    fn split_nurbs_wraps_tangent_seam_while_splitting_real_corner() {
        // Closed profile:
        // seg 0 [0,1]: (0,0)->(2,0) along +X
        // corner at (2,0) -> +Y (90 deg corner)
        // seg 1 [1,2]: (2,0)->(2,2) along +Y
        // corner at (2,2) -> -X (90 deg corner)
        // seg 2 [2,3]: (2,2)->(0,2) along -X
        // corner at (0,2) -> -Y (90 deg corner)
        // seg 3 [3,4]: (0,2)->(0,1) along -Y
        // tangent join at (0,1) -> -Y
        // seg 4 [4,5]: (0,1)->(0,0) along -Y
        // Note: closing seam at (0,0) is a 90 deg corner (-Y -> +X).
        // Let's also test a seam-wrapping closed profile: start at (1,0)->(2,0)->(2,2)->(0,2)->(0,0)->(1,0):
        let cvs = vec![
            1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0, 0.0, 2.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0,
        ];
        let knots = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        let no_split = split_nurbs_for_extrusion(
            2,
            false,
            &knots,
            &cvs,
            None,
            DEFAULT_TANGENT_ANGLE_TOL_RAD,
            false,
        )
        .unwrap();
        // 4 corners -> 4 sides (the tangent closing seam at (1,0) merges into one segment!)
        assert_eq!(no_split.len(), 4);
        assert_eq!(
            is_straight_nurbs(&no_split[3], 1e-9),
            Some(([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
        );

        let yes_split = split_nurbs_for_extrusion(
            2,
            false,
            &knots,
            &cvs,
            None,
            DEFAULT_TANGENT_ANGLE_TOL_RAD,
            true,
        )
        .unwrap();
        assert_eq!(yes_split.len(), 5);
    }

    #[test]
    fn merge_nurbs_pair_elevates_line_to_join_tangent_arc() {
        let line = NurbsData {
            order: 2,
            rational: false,
            knots: vec![0.0, 5.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0],
        };
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let arc = NurbsData {
            order: 3,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![
                5.0,
                0.0,
                0.0,
                1.0,
                10.0 * w,
                0.0,
                0.0,
                w,
                10.0,
                5.0,
                0.0,
                1.0,
            ],
        };
        let merged = merge_nurbs_pair(&line, &arc).unwrap();
        assert_eq!(merged.order, 3);
        assert!(merged.rational);
        let n = Nurbs::new(merged.order, &merged.knots, &merged.cvs, merged.rational).unwrap();
        assert_eq!(n.domain(), (0.0, 6.0));
        let mid_line = n.point(2.5);
        assert!((mid_line[0] - 2.5).abs() < 1e-9 && mid_line[1].abs() < 1e-9);
        let mid_arc = n.point(5.5);
        let r = ((mid_arc[0] - 5.0).dpowi(2) + (mid_arc[1] - 5.0).dpowi(2)).sqrt();
        assert!((r - 5.0).abs() < 1e-9);
    }

    #[test]
    fn plan_polyline_points_merges_collinear_only_when_split_at_tangents_false() {
        let open = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [5.0, 3.0, 0.0],
        ];
        assert_eq!(
            plan_polyline_points_for_extrusion(&open, DEFAULT_TANGENT_ANGLE_TOL_RAD, false),
            Ok(vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 3.0, 0.0]])
        );
        assert_eq!(
            plan_polyline_points_for_extrusion(&open, DEFAULT_TANGENT_ANGLE_TOL_RAD, true),
            Ok(open.to_vec())
        );

        let closed = [
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
        ];
        let closed_no =
            plan_polyline_points_for_extrusion(&closed, DEFAULT_TANGENT_ANGLE_TOL_RAD, false)
                .unwrap();
        assert_eq!(closed_no.len(), 5);
        assert_eq!(closed_no.first(), closed_no.last());
        assert_eq!(
            plan_polyline_points_for_extrusion(&closed, DEFAULT_TANGENT_ANGLE_TOL_RAD, true),
            Ok(closed.to_vec())
        );
    }
}
