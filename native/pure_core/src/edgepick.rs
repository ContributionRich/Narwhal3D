//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Solid edge-pick evaluation, exact distance ranking, and ambiguity refusal
//! for `FilletEdge` and `ChamferEdge`.
//!
//! Serialized edge curves arrive from the kernel as Euclidean poles, optional
//! rational weights, and knot vectors (either openNURBS `n + p - 1` or full
//! clamped `n + p + 1`). Evaluation and shortest-distance search reuse
//! [`crate::nearest::Nurbs`] and [`crate::nearest::search`].
//!
//! Ambiguity is refused, never guessed: a point lying on multiple edges (e.g.
//! a solid vertex or seam) is refused by testing the runner-up distance against
//! [`ON_EDGE_TOLERANCE`] before the best distance, and a point whose runner-up
//! is closer than `best_d * ratio` is refused while reporting both competing
//! edge indices and distances.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::nearest::{self, Nurbs, MAX_ORDER};
use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const EDGEPICK_ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;

pub const ERR_INVALID_CURVE: i32 = 1;
pub const ERR_ZERO_WEIGHT: i32 = 2;

pub const PICK_ERR_NO_EDGES: i32 = 1;
pub const PICK_ERR_ON_MULTIPLE_EDGES: i32 = 2;
pub const PICK_ERR_AMBIGUOUS: i32 = 3;

/// Default ambiguity ratio: the runner-up edge must be at least 2x farther
/// than the nearest edge to count as an unambiguous pick.
pub const AMBIGUITY_RATIO: f64 = 2.0;

/// Distance at or below which a point is considered ON an edge.
///
/// Being on an edge is only unambiguous when the point lies on exactly ONE
/// edge; at a vertex it lies on two or more, which is refused.
pub const ON_EDGE_TOLERANCE: f64 = 1.0e-7;

/// Conservative ABI bounds.
pub const MAX_CURVES: usize = 100_000;
pub const MAX_POLES: usize = 1_000_000;
pub const MAX_SAMPLES: usize = 100_000;

/// Structured pick outcome written by [`narwhal_pure_core_edgepick_pick_v1`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePickOutcome {
    pub best_index: i64,
    pub second_index: i64,
    pub best_distance: f64,
    pub second_distance: f64,
    pub on_edge_count: u64,
}

/// Borrowed view of one serialized rational NURBS edge curve.
#[derive(Debug, Clone, Copy)]
pub struct EdgeCurveRef<'a> {
    pub index: i64,
    pub degree: usize,
    pub poles: &'a [f64],
    pub weights: Option<&'a [f64]>,
    pub knots: &'a [f64],
}

fn finite_vec3(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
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

struct PreparedNurbs<'a> {
    order: usize,
    open_knots: &'a [f64],
    cvs: Vec<f64>,
    rational: bool,
}

/// Validate a serialized edge curve and convert its Euclidean poles + weights
/// into openNURBS homogeneous CVs `(x*w, y*w, z*w, w)` and openNURBS knots.
fn prepare_nurbs_buffers<'a>(
    degree: usize,
    poles: &[f64],
    weights: Option<&[f64]>,
    knots: &'a [f64],
) -> Result<PreparedNurbs<'a>, i32> {
    let order = degree.checked_add(1).ok_or(ERR_INVALID_CURVE)?;
    if degree < 1 || order > MAX_ORDER || !poles.len().is_multiple_of(3) {
        return Err(ERR_INVALID_CURVE);
    }
    let pole_count = poles.len() / 3;
    if pole_count < order || pole_count > MAX_POLES {
        return Err(ERR_INVALID_CURVE);
    }
    if poles.iter().any(|v| !v.is_finite()) || knots.iter().any(|k| !k.is_finite()) {
        return Err(ERR_INVALID_CURVE);
    }
    if knots.windows(2).any(|w| w[1] < w[0]) {
        return Err(ERR_INVALID_CURVE);
    }
    let expected_open = pole_count
        .checked_add(degree)
        .and_then(|v| v.checked_sub(1))
        .ok_or(ERR_INVALID_CURVE)?;
    let expected_full = pole_count
        .checked_add(degree)
        .and_then(|v| v.checked_add(1))
        .ok_or(ERR_INVALID_CURVE)?;
    let open_knots = if knots.len() == expected_open {
        knots
    } else if knots.len() == expected_full {
        &knots[1..knots.len() - 1]
    } else {
        return Err(ERR_INVALID_CURVE);
    };
    let lo = open_knots[order - 2];
    let hi = open_knots[pole_count - 1];
    if hi <= lo {
        return Err(ERR_INVALID_CURVE);
    }

    let mut cvs = Vec::with_capacity(pole_count * 4);
    let mut rational = false;
    match weights {
        Some(ws) => {
            if ws.len() != pole_count {
                return Err(ERR_INVALID_CURVE);
            }
            for i in 0..pole_count {
                let w = ws[i];
                if !w.is_finite() || w <= 0.0 {
                    return Err(ERR_INVALID_CURVE);
                }
                if w != 1.0 {
                    rational = true;
                }
                let x = poles[i * 3] * w;
                let y = poles[i * 3 + 1] * w;
                let z = poles[i * 3 + 2] * w;
                if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                    return Err(ERR_INVALID_CURVE);
                }
                cvs.push(x);
                cvs.push(y);
                cvs.push(z);
                cvs.push(w);
            }
        }
        None => {
            for i in 0..pole_count {
                cvs.push(poles[i * 3]);
                cvs.push(poles[i * 3 + 1]);
                cvs.push(poles[i * 3 + 2]);
                cvs.push(1.0);
            }
        }
    }

    Ok(PreparedNurbs {
        order,
        open_knots,
        cvs,
        rational,
    })
}

/// Evaluate a serialized rational NURBS edge curve at parameter `t` (clamped
/// to the curve's parameter domain).
pub fn evaluate_curve(
    degree: usize,
    poles: &[f64],
    weights: Option<&[f64]>,
    knots: &[f64],
    t: f64,
) -> Result<[f64; 3], i32> {
    if !t.is_finite() {
        return Err(ERR_INVALID);
    }
    let prep = prepare_nurbs_buffers(degree, poles, weights, knots)?;
    let nurbs = Nurbs::new(prep.order, prep.open_knots, &prep.cvs, prep.rational)
        .ok_or(ERR_INVALID_CURVE)?;
    let (lo, hi) = nurbs.domain();
    let u = t.clamp(lo, hi);
    let pt = nurbs.point(u);
    if !finite_vec3(pt) {
        return Err(ERR_ZERO_WEIGHT);
    }
    Ok(pt)
}

/// Sample `segments + 1` points uniformly across the curve's parameter domain.
pub fn sample_curve(
    degree: usize,
    poles: &[f64],
    weights: Option<&[f64]>,
    knots: &[f64],
    segments: usize,
) -> Result<Vec<[f64; 3]>, i32> {
    if segments > MAX_SAMPLES {
        return Err(ERR_INVALID);
    }
    let prep = prepare_nurbs_buffers(degree, poles, weights, knots)?;
    let nurbs = Nurbs::new(prep.order, prep.open_knots, &prep.cvs, prep.rational)
        .ok_or(ERR_INVALID_CURVE)?;
    let (lo, hi) = nurbs.domain();
    if segments == 0 {
        let pt = nurbs.point(lo);
        if !finite_vec3(pt) {
            return Err(ERR_ZERO_WEIGHT);
        }
        return Ok(vec![pt]);
    }
    let mut out = Vec::with_capacity(segments + 1);
    let span = hi - lo;
    let denom = segments as f64;
    for i in 0..=segments {
        let u = if i == segments {
            hi
        } else {
            lo + span * (i as f64) / denom
        };
        let pt = nurbs.point(u);
        if !finite_vec3(pt) {
            return Err(ERR_ZERO_WEIGHT);
        }
        out.push(pt);
    }
    Ok(out)
}

/// Exact shortest distance from `point` to a serialized rational NURBS curve.
pub fn distance_to_curve(
    degree: usize,
    poles: &[f64],
    weights: Option<&[f64]>,
    knots: &[f64],
    point: [f64; 3],
) -> Result<f64, i32> {
    if !finite_vec3(point) {
        return Err(ERR_INVALID);
    }
    let prep = prepare_nurbs_buffers(degree, poles, weights, knots)?;
    let nurbs = Nurbs::new(prep.order, prep.open_knots, &prep.cvs, prep.rational)
        .ok_or(ERR_INVALID_CURVE)?;
    let closest = nearest::search(&nurbs, point, false);
    if !closest.distance.is_finite() {
        return Err(ERR_ZERO_WEIGHT);
    }
    Ok(closest.distance)
}

/// Rank all valid curves by `(distance, edge_index)` ascending.
/// Invalid individual curves are skipped, matching `narwhal3d.edgepick.ranked`.
pub fn rank_curves(curves: &[EdgeCurveRef<'_>], point: [f64; 3]) -> Result<Vec<(f64, i64)>, i32> {
    if !finite_vec3(point) || curves.len() > MAX_CURVES {
        return Err(ERR_INVALID);
    }
    let mut out = Vec::with_capacity(curves.len());
    for curve in curves {
        if let Ok(d) =
            distance_to_curve(curve.degree, curve.poles, curve.weights, curve.knots, point)
        {
            out.push((d, curve.index));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(out)
}

/// Decide the picked edge from an already-sorted `(distance, edge_index)` list.
///
/// Returns `Ok(outcome)` when unambiguous, or `Err((code, maybe_outcome))` on
/// refusal (`PICK_ERR_NO_EDGES`, `PICK_ERR_ON_MULTIPLE_EDGES`, `PICK_ERR_AMBIGUOUS`)
/// or invalid `ratio` (`ERR_INVALID`).
pub fn pick_from_ranked(
    ranked: &[(f64, i64)],
    ratio: f64,
) -> Result<EdgePickOutcome, (i32, Option<EdgePickOutcome>)> {
    if !ratio.is_finite() || ratio < 1.0 {
        return Err((ERR_INVALID, None));
    }
    if ranked.is_empty() {
        return Err((PICK_ERR_NO_EDGES, None));
    }
    let (best_d, best_i) = ranked[0];
    if ranked.len() == 1 {
        return Ok(EdgePickOutcome {
            best_index: best_i,
            second_index: 0,
            best_distance: best_d,
            second_distance: 0.0,
            on_edge_count: u64::from(best_d <= ON_EDGE_TOLERANCE),
        });
    }
    let (second_d, second_i) = ranked[1];
    let on_edge_count = ranked
        .iter()
        .filter(|(d, _)| *d <= ON_EDGE_TOLERANCE)
        .count() as u64;
    // Test `second_d` BEFORE `best_d`: at a vertex the point lies on 2+ edges
    // at once so `best_d <= ON_EDGE_TOLERANCE` is also true, and testing
    // `best_d` first would wave a vertex pick straight through as unambiguous.
    if second_d <= ON_EDGE_TOLERANCE {
        return Err((
            PICK_ERR_ON_MULTIPLE_EDGES,
            Some(EdgePickOutcome {
                best_index: best_i,
                second_index: second_i,
                best_distance: best_d,
                second_distance: second_d,
                on_edge_count,
            }),
        ));
    }
    if best_d > ON_EDGE_TOLERANCE && second_d < best_d * ratio {
        return Err((
            PICK_ERR_AMBIGUOUS,
            Some(EdgePickOutcome {
                best_index: best_i,
                second_index: second_i,
                best_distance: best_d,
                second_distance: second_d,
                on_edge_count,
            }),
        ));
    }
    Ok(EdgePickOutcome {
        best_index: best_i,
        second_index: second_i,
        best_distance: best_d,
        second_distance: second_d,
        on_edge_count,
    })
}

/// Rank `curves` against `point` and apply the on-edge and `ratio` ambiguity rules.
pub fn pick_edge(
    curves: &[EdgeCurveRef<'_>],
    point: [f64; 3],
    ratio: f64,
) -> Result<EdgePickOutcome, (i32, Option<EdgePickOutcome>)> {
    if !ratio.is_finite() || ratio < 1.0 {
        return Err((ERR_INVALID, None));
    }
    let ranked = rank_curves(curves, point).map_err(|code| (code, None))?;
    pick_from_ranked(&ranked, ratio)
}

/// Unpack flat SoA curve arrays passed across the C ABI.
#[allow(clippy::too_many_arguments)]
unsafe fn unpack_curve_batch<'a>(
    curve_count: usize,
    edge_indices: *const i64,
    degrees: *const usize,
    pole_offsets: *const usize,
    poles: *const f64,
    weights: *const f64,
    weight_count: usize,
    knot_offsets: *const usize,
    knots: *const f64,
) -> Option<(Vec<EdgeCurveRef<'a>>, usize, usize)> {
    if curve_count > MAX_CURVES {
        return None;
    }
    if curve_count == 0 {
        return Some((Vec::new(), 0, 0));
    }
    let indices = unsafe { checked_slice(edge_indices, curve_count) }?;
    let degs = unsafe { checked_slice(degrees, curve_count) }?;
    let p_offs = unsafe { checked_slice(pole_offsets, curve_count + 1) }?;
    let k_offs = unsafe { checked_slice(knot_offsets, curve_count + 1) }?;
    if p_offs[0] != 0 || k_offs[0] != 0 {
        return None;
    }
    if p_offs.windows(2).any(|w| w[1] < w[0]) || k_offs.windows(2).any(|w| w[1] < w[0]) {
        return None;
    }
    let total_poles = p_offs[curve_count];
    let total_knots = k_offs[curve_count];
    if total_poles > MAX_POLES {
        return None;
    }
    let total_pole_coords = total_poles.checked_mul(3)?;
    let poles_slice = unsafe { checked_slice(poles, total_pole_coords) }?;
    let knots_slice = unsafe { checked_slice(knots, total_knots) }?;
    let weights_slice = if weight_count == 0 {
        if !weights.is_null() {
            return None;
        }
        None
    } else if weight_count == total_poles {
        Some(unsafe { checked_slice(weights, total_poles) }?)
    } else {
        return None;
    };

    let mut out = Vec::with_capacity(curve_count);
    for i in 0..curve_count {
        let p0 = p_offs[i];
        let p1 = p_offs[i + 1];
        let k0 = k_offs[i];
        let k1 = k_offs[i + 1];
        out.push(EdgeCurveRef {
            index: indices[i],
            degree: degs[i],
            poles: &poles_slice[p0 * 3..p1 * 3],
            weights: weights_slice.map(|ws| &ws[p0..p1]),
            knots: &knots_slice[k0..k1],
        });
    }
    Some((out, total_pole_coords, total_knots))
}

/// Stable ABI version for solid edge-picking exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_edgepick_abi() -> u32 {
    EDGEPICK_ABI_VERSION
}

/// Evaluate one serialized rational NURBS edge curve at parameter `t`.
///
/// Returns `0` on success (writing 3 `f64` values to `out_point`), a positive
/// `ERR_*` code on curve error, or `-1` on invalid ABI input/overlap.
/// On any non-zero return code `out_point` is never written.
///
/// # Safety
/// `poles` must reference `pole_count * 3` readable `f64` values, `weights`
/// must be null when `weight_count == 0` or reference `pole_count` readable
/// `f64` values, `knots` must reference `knot_count` readable `f64` values,
/// and `out_point` must reference 3 writable `f64` slots disjoint from all
/// input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_edgepick_evaluate_v1(
    degree: usize,
    poles: *const f64,
    pole_count: usize,
    weights: *const f64,
    weight_count: usize,
    knots: *const f64,
    knot_count: usize,
    t: f64,
    out_point: *mut f64,
) -> i32 {
    if out_point.is_null() || !raw_span_is_valid(out_point.cast_const(), 3) {
        return ERR_INVALID;
    }
    let Some(pole_coords) = pole_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if ranges_overlap(poles, pole_coords, out_point.cast_const(), 3)
        || ranges_overlap(weights, weight_count, out_point.cast_const(), 3)
        || ranges_overlap(knots, knot_count, out_point.cast_const(), 3)
    {
        return ERR_INVALID;
    }
    let Some(poles_slice) = (unsafe { checked_slice(poles, pole_coords) }) else {
        return ERR_INVALID;
    };
    let weights_slice = if weight_count == 0 {
        if !weights.is_null() {
            return ERR_INVALID;
        }
        None
    } else {
        match unsafe { checked_slice(weights, weight_count) } {
            Some(ws) => Some(ws),
            None => return ERR_INVALID,
        }
    };
    let Some(knots_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_INVALID;
    };

    match evaluate_curve(degree, poles_slice, weights_slice, knots_slice, t) {
        Ok(pt) => {
            unsafe {
                std::ptr::copy_nonoverlapping(pt.as_ptr(), out_point, 3);
            }
            OK
        }
        Err(code) => code,
    }
}

/// Sample `segments + 1` points uniformly along a serialized rational NURBS edge curve.
///
/// Returns `0` on success (writing `(segments + 1) * 3` `f64` values to `out_points`
/// and `segments + 1` to `out_written`), a positive `ERR_*` code on curve error,
/// or `-1` on invalid ABI input/capacity/overlap. On any non-zero return code
/// neither `out_points` nor `out_written` is written.
///
/// # Safety
/// Input pointers must reference readable buffers of the specified lengths,
/// `out_points` must reference `out_capacity` writable `f64` slots, `out_written`
/// must reference 1 writable `usize`, and all output buffers must be mutually
/// disjoint and disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_edgepick_sample_v1(
    degree: usize,
    poles: *const f64,
    pole_count: usize,
    weights: *const f64,
    weight_count: usize,
    knots: *const f64,
    knot_count: usize,
    segments: usize,
    out_points: *mut f64,
    out_capacity: usize,
    out_written: *mut usize,
) -> i32 {
    if segments > MAX_SAMPLES
        || out_points.is_null()
        || out_written.is_null()
        || !raw_span_is_valid(out_points.cast_const(), out_capacity)
        || !raw_span_is_valid(out_written.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(needed_pts) = segments.checked_add(1) else {
        return ERR_INVALID;
    };
    let Some(needed_f64) = needed_pts.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_capacity < needed_f64 {
        return ERR_INVALID;
    }
    let Some(pole_coords) = pole_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if ranges_overlap(
        out_points.cast_const(),
        out_capacity,
        out_written.cast_const(),
        1,
    ) || ranges_overlap(poles, pole_coords, out_points.cast_const(), out_capacity)
        || ranges_overlap(weights, weight_count, out_points.cast_const(), out_capacity)
        || ranges_overlap(knots, knot_count, out_points.cast_const(), out_capacity)
        || ranges_overlap(poles, pole_coords, out_written.cast_const(), 1)
        || ranges_overlap(weights, weight_count, out_written.cast_const(), 1)
        || ranges_overlap(knots, knot_count, out_written.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(poles_slice) = (unsafe { checked_slice(poles, pole_coords) }) else {
        return ERR_INVALID;
    };
    let weights_slice = if weight_count == 0 {
        if !weights.is_null() {
            return ERR_INVALID;
        }
        None
    } else {
        match unsafe { checked_slice(weights, weight_count) } {
            Some(ws) => Some(ws),
            None => return ERR_INVALID,
        }
    };
    let Some(knots_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_INVALID;
    };

    match sample_curve(degree, poles_slice, weights_slice, knots_slice, segments) {
        Ok(pts) => {
            for (i, pt) in pts.iter().enumerate() {
                unsafe {
                    std::ptr::copy_nonoverlapping(pt.as_ptr(), out_points.add(i * 3), 3);
                }
            }
            unsafe {
                std::ptr::write(out_written, pts.len());
            }
            OK
        }
        Err(code) => code,
    }
}

/// Exact shortest distance from `point` to one serialized rational NURBS edge curve.
///
/// Returns `0` on success (writing 1 `f64` to `out_distance`), a positive
/// `ERR_*` code on curve error, or `-1` on invalid ABI input/overlap.
/// On any non-zero return code `out_distance` is never written.
///
/// # Safety
/// `point` must reference 3 readable `f64` values, curve input pointers must
/// reference valid readable buffers, and `out_distance` must reference 1
/// writable `f64` slot disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_edgepick_distance_v1(
    degree: usize,
    poles: *const f64,
    pole_count: usize,
    weights: *const f64,
    weight_count: usize,
    knots: *const f64,
    knot_count: usize,
    point: *const f64,
    out_distance: *mut f64,
) -> i32 {
    if point.is_null() || out_distance.is_null() || !raw_span_is_valid(out_distance.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(pole_coords) = pole_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if ranges_overlap(poles, pole_coords, out_distance.cast_const(), 1)
        || ranges_overlap(weights, weight_count, out_distance.cast_const(), 1)
        || ranges_overlap(knots, knot_count, out_distance.cast_const(), 1)
        || ranges_overlap(point, 3, out_distance.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(pt_slice) = (unsafe { checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some(poles_slice) = (unsafe { checked_slice(poles, pole_coords) }) else {
        return ERR_INVALID;
    };
    let weights_slice = if weight_count == 0 {
        if !weights.is_null() {
            return ERR_INVALID;
        }
        None
    } else {
        match unsafe { checked_slice(weights, weight_count) } {
            Some(ws) => Some(ws),
            None => return ERR_INVALID,
        }
    };
    let Some(knots_slice) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_INVALID;
    };

    match distance_to_curve(
        degree,
        poles_slice,
        weights_slice,
        knots_slice,
        [pt_slice[0], pt_slice[1], pt_slice[2]],
    ) {
        Ok(d) => {
            unsafe {
                std::ptr::write(out_distance, d);
            }
            OK
        }
        Err(code) => code,
    }
}

/// Rank a batch of serialized rational NURBS edge curves nearest-first against `point`.
///
/// Invalid individual curves are skipped. Returns `0` on success (writing `count`
/// entries to `out_distances` and `out_indices`, and `count` to `out_count`), or
/// `-1` on invalid ABI input/capacity/overlap. On `-1`, no output buffer is written.
///
/// # Safety
/// All input arrays must be valid for their declared lengths, `out_distances` and
/// `out_indices` must each have `out_capacity >= curve_count` writable slots
/// (or be non-null when `curve_count > 0`), `out_count` must reference 1 writable
/// `usize`, and all output buffers must be mutually disjoint and disjoint from
/// all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_edgepick_rank_v1(
    curve_count: usize,
    edge_indices: *const i64,
    degrees: *const usize,
    pole_offsets: *const usize,
    poles: *const f64,
    weights: *const f64,
    weight_count: usize,
    knot_offsets: *const usize,
    knots: *const f64,
    point: *const f64,
    out_distances: *mut f64,
    out_indices: *mut i64,
    out_capacity: usize,
    out_count: *mut usize,
) -> i32 {
    if point.is_null()
        || out_count.is_null()
        || !raw_span_is_valid(out_count.cast_const(), 1)
        || out_capacity < curve_count
        || (curve_count > 0 && (out_distances.is_null() || out_indices.is_null()))
        || !raw_span_is_valid(out_distances.cast_const(), out_capacity)
        || !raw_span_is_valid(out_indices.cast_const(), out_capacity)
    {
        return ERR_INVALID;
    }
    if ranges_overlap(
        out_distances.cast_const(),
        out_capacity,
        out_indices.cast_const(),
        out_capacity,
    ) || ranges_overlap(
        out_distances.cast_const(),
        out_capacity,
        out_count.cast_const(),
        1,
    ) || ranges_overlap(
        out_indices.cast_const(),
        out_capacity,
        out_count.cast_const(),
        1,
    ) {
        return ERR_INVALID;
    }
    let Some(pt_slice) = (unsafe { checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some((curves, total_pole_coords, total_knots)) = (unsafe {
        unpack_curve_batch(
            curve_count,
            edge_indices,
            degrees,
            pole_offsets,
            poles,
            weights,
            weight_count,
            knot_offsets,
            knots,
        )
    }) else {
        return ERR_INVALID;
    };

    let offset_len = if curve_count == 0 { 0 } else { curve_count + 1 };
    let overlaps_out = |out_ptr: *const u8, out_bytes: usize| -> bool {
        ranges_overlap(edge_indices, curve_count, out_ptr, out_bytes)
            || ranges_overlap(degrees, curve_count, out_ptr, out_bytes)
            || ranges_overlap(pole_offsets, offset_len, out_ptr, out_bytes)
            || ranges_overlap(poles, total_pole_coords, out_ptr, out_bytes)
            || ranges_overlap(weights, weight_count, out_ptr, out_bytes)
            || ranges_overlap(knot_offsets, offset_len, out_ptr, out_bytes)
            || ranges_overlap(knots, total_knots, out_ptr, out_bytes)
            || ranges_overlap(point, 3, out_ptr, out_bytes)
    };
    let Some(dist_bytes) = out_capacity.checked_mul(size_of::<f64>()) else {
        return ERR_INVALID;
    };
    let Some(idx_bytes) = out_capacity.checked_mul(size_of::<i64>()) else {
        return ERR_INVALID;
    };
    if overlaps_out(out_distances.cast(), dist_bytes)
        || overlaps_out(out_indices.cast(), idx_bytes)
        || overlaps_out(out_count.cast(), size_of::<usize>())
    {
        return ERR_INVALID;
    }

    let Ok(ranked) = rank_curves(&curves, [pt_slice[0], pt_slice[1], pt_slice[2]]) else {
        return ERR_INVALID;
    };
    for (i, &(d, idx)) in ranked.iter().enumerate() {
        unsafe {
            std::ptr::write(out_distances.add(i), d);
            std::ptr::write(out_indices.add(i), idx);
        }
    }
    unsafe {
        std::ptr::write(out_count, ranked.len());
    }
    OK
}

/// Rank a batch of serialized rational NURBS edge curves against `point` and
/// apply on-edge and `ratio` ambiguity refusal rules.
///
/// Return codes:
/// - `0` (`OK`): unambiguous pick; `out_outcome` is written.
/// - `1` (`PICK_ERR_NO_EDGES`): no valid edges; `out_outcome` is NOT written.
/// - `2` (`PICK_ERR_ON_MULTIPLE_EDGES`): point lies on 2+ edges within
///   `ON_EDGE_TOLERANCE`; `out_outcome` is written with competing edges/distances.
/// - `3` (`PICK_ERR_AMBIGUOUS`): runner-up is within `best_d * ratio`;
///   `out_outcome` is written with competing edges/distances.
/// - `-1` (`ERR_INVALID`): invalid ABI input/overlap/ratio; `out_outcome` is NOT written.
///
/// # Safety
/// All input pointers must reference readable buffers of the specified lengths,
/// and `out_outcome` must reference 1 writable `EdgePickOutcome` disjoint from
/// all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_edgepick_pick_v1(
    curve_count: usize,
    edge_indices: *const i64,
    degrees: *const usize,
    pole_offsets: *const usize,
    poles: *const f64,
    weights: *const f64,
    weight_count: usize,
    knot_offsets: *const usize,
    knots: *const f64,
    point: *const f64,
    ratio: f64,
    out_outcome: *mut EdgePickOutcome,
) -> i32 {
    if point.is_null()
        || out_outcome.is_null()
        || !raw_span_is_valid(out_outcome.cast_const(), 1)
        || !ratio.is_finite()
        || ratio < 1.0
    {
        return ERR_INVALID;
    }
    let Some(pt_slice) = (unsafe { checked_slice(point, 3) }) else {
        return ERR_INVALID;
    };
    let Some((curves, total_pole_coords, total_knots)) = (unsafe {
        unpack_curve_batch(
            curve_count,
            edge_indices,
            degrees,
            pole_offsets,
            poles,
            weights,
            weight_count,
            knot_offsets,
            knots,
        )
    }) else {
        return ERR_INVALID;
    };

    let offset_len = if curve_count == 0 { 0 } else { curve_count + 1 };
    if ranges_overlap(edge_indices, curve_count, out_outcome.cast_const(), 1)
        || ranges_overlap(degrees, curve_count, out_outcome.cast_const(), 1)
        || ranges_overlap(pole_offsets, offset_len, out_outcome.cast_const(), 1)
        || ranges_overlap(poles, total_pole_coords, out_outcome.cast_const(), 1)
        || ranges_overlap(weights, weight_count, out_outcome.cast_const(), 1)
        || ranges_overlap(knot_offsets, offset_len, out_outcome.cast_const(), 1)
        || ranges_overlap(knots, total_knots, out_outcome.cast_const(), 1)
        || ranges_overlap(point, 3, out_outcome.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    match pick_edge(&curves, [pt_slice[0], pt_slice[1], pt_slice[2]], ratio) {
        Ok(outcome) => {
            unsafe {
                std::ptr::write(out_outcome, outcome);
            }
            OK
        }
        Err((code, maybe_outcome)) => {
            if let Some(outcome) = maybe_outcome {
                unsafe {
                    std::ptr::write(out_outcome, outcome);
                }
            }
            code
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    /// Helper owning flat arrays for a batch of edge curves in tests.
    struct TestBatch {
        indices: Vec<i64>,
        degrees: Vec<usize>,
        pole_offsets: Vec<usize>,
        poles: Vec<f64>,
        weights: Vec<f64>,
        knot_offsets: Vec<usize>,
        knots: Vec<f64>,
    }

    impl TestBatch {
        fn new() -> Self {
            Self {
                indices: Vec::new(),
                degrees: Vec::new(),
                pole_offsets: vec![0],
                poles: Vec::new(),
                weights: Vec::new(),
                knot_offsets: vec![0],
                knots: Vec::new(),
            }
        }

        fn push_line(&mut self, index: i64, a: [f64; 3], b: [f64; 3]) {
            self.indices.push(index);
            self.degrees.push(1);
            self.poles.extend_from_slice(&a);
            self.poles.extend_from_slice(&b);
            self.weights.extend_from_slice(&[1.0, 1.0]);
            self.knots.extend_from_slice(&[0.0, 1.0]);
            self.pole_offsets.push(self.poles.len() / 3);
            self.knot_offsets.push(self.knots.len());
        }

        fn push_nurbs(
            &mut self,
            index: i64,
            degree: usize,
            poles: &[[f64; 3]],
            weights: &[f64],
            knots: &[f64],
        ) {
            self.indices.push(index);
            self.degrees.push(degree);
            for p in poles {
                self.poles.extend_from_slice(p);
            }
            self.weights.extend_from_slice(weights);
            self.knots.extend_from_slice(knots);
            self.pole_offsets.push(self.poles.len() / 3);
            self.knot_offsets.push(self.knots.len());
        }

        fn refs(&self) -> Vec<EdgeCurveRef<'_>> {
            (0..self.indices.len())
                .map(|i| {
                    let p0 = self.pole_offsets[i];
                    let p1 = self.pole_offsets[i + 1];
                    let k0 = self.knot_offsets[i];
                    let k1 = self.knot_offsets[i + 1];
                    EdgeCurveRef {
                        index: self.indices[i],
                        degree: self.degrees[i],
                        poles: &self.poles[p0 * 3..p1 * 3],
                        weights: Some(&self.weights[p0..p1]),
                        knots: &self.knots[k0..k1],
                    }
                })
                .collect()
        }
    }

    /// 12 edges of an axis-aligned 10x10x10 box `[0, 10]^3`, indexed 1..=12.
    fn unit_box_edges() -> TestBatch {
        let mut b = TestBatch::new();
        // Bottom 4 edges (z = 0): indices 1..=4
        b.push_line(1, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        b.push_line(2, [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]);
        b.push_line(3, [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]);
        b.push_line(4, [0.0, 10.0, 0.0], [0.0, 0.0, 0.0]);
        // Top 4 edges (z = 10): indices 5..=8
        b.push_line(5, [0.0, 0.0, 10.0], [10.0, 0.0, 10.0]);
        b.push_line(6, [10.0, 0.0, 10.0], [10.0, 10.0, 10.0]);
        b.push_line(7, [10.0, 10.0, 10.0], [0.0, 10.0, 10.0]);
        b.push_line(8, [0.0, 10.0, 10.0], [0.0, 0.0, 10.0]);
        // Vertical 4 edges: indices 9..=12
        b.push_line(9, [0.0, 0.0, 0.0], [0.0, 0.0, 10.0]);
        b.push_line(10, [10.0, 0.0, 0.0], [10.0, 0.0, 10.0]);
        b.push_line(11, [10.0, 10.0, 0.0], [10.0, 10.0, 10.0]);
        b.push_line(12, [0.0, 10.0, 0.0], [0.0, 10.0, 10.0]);
        b
    }

    /// Exact rational degree-2 9-pole full circle of radius `r` at height `z`.
    fn rational_circle(r: f64, z: f64) -> (Vec<[f64; 3]>, Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let poles = vec![
            [r, 0.0, z],
            [r, r, z],
            [0.0, r, z],
            [-r, r, z],
            [-r, 0.0, z],
            [-r, -r, z],
            [0.0, -r, z],
            [r, -r, z],
            [r, 0.0, z],
        ];
        let weights = vec![1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0];
        let knots = vec![0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0];
        (poles, weights, knots)
    }

    #[test]
    fn box_vertex_pick_is_refused_naming_competing_edges_and_distances() {
        let batch = unit_box_edges();
        let refs = batch.refs();
        // Corner (0, 0, 0) lies on 3 edges: 1, 4, and 9.
        let err = pick_edge(&refs, [0.0, 0.0, 0.0], AMBIGUITY_RATIO).unwrap_err();
        assert_eq!(err.0, PICK_ERR_ON_MULTIPLE_EDGES);
        let outcome = err.1.expect("vertex refusal must carry competing outcome");
        assert_eq!(outcome.on_edge_count, 3);
        assert_eq!(outcome.best_index, 1);
        assert_eq!(outcome.second_index, 4);
        assert!(outcome.best_distance <= ON_EDGE_TOLERANCE);
        assert!(outcome.second_distance <= ON_EDGE_TOLERANCE);
    }

    #[test]
    fn pick_near_edge_midpoint_picks_that_exact_edge() {
        let batch = unit_box_edges();
        let refs = batch.refs();
        // Near midpoint of edge 5: (5, 0, 10) -> pick at (5, 0.1, 10.1)
        let outcome = pick_edge(&refs, [5.0, 0.1, 10.1], AMBIGUITY_RATIO).unwrap();
        assert_eq!(outcome.best_index, 5);
        assert!((outcome.best_distance - 0.1_f64.dhypot(0.1)).abs() < 1e-12);
        // Directly on midpoint of edge 11: (10, 10, 5)
        let exact = pick_edge(&refs, [10.0, 10.0, 5.0], AMBIGUITY_RATIO).unwrap();
        assert_eq!(exact.best_index, 11);
        assert!(exact.best_distance <= ON_EDGE_TOLERANCE);
        assert_eq!(exact.on_edge_count, 1);
    }

    #[test]
    fn nearly_equidistant_edges_inside_ambiguity_ratio_are_refused() {
        let batch = unit_box_edges();
        let refs = batch.refs();
        // Point (1.0, 1.2, 0.0): distance to edge 1 (y=0) is 1.2, distance to edge 4 (x=0) is 1.0.
        // Ratio is 1.2 / 1.0 = 1.2 < AMBIGUITY_RATIO (2.0) -> must be refused.
        let err = pick_edge(&refs, [1.0, 1.2, 0.0], AMBIGUITY_RATIO).unwrap_err();
        assert_eq!(err.0, PICK_ERR_AMBIGUOUS);
        let outcome = err.1.expect("ambiguity refusal must carry outcome");
        assert_eq!(outcome.best_index, 4);
        assert_eq!(outcome.second_index, 1);
        assert!((outcome.best_distance - 1.0).abs() < 1e-12);
        assert!((outcome.second_distance - 1.2).abs() < 1e-12);
    }

    #[test]
    fn rational_cylinder_circle_edge_evaluated_and_picked_accurately() {
        let mut batch = TestBatch::new();
        let (bot_p, bot_w, bot_k) = rational_circle(5.0, 0.0);
        let (top_p, top_w, top_k) = rational_circle(5.0, 10.0);
        batch.push_nurbs(1, 2, &bot_p, &bot_w, &bot_k);
        batch.push_nurbs(2, 2, &top_p, &top_w, &top_k);
        batch.push_line(3, [5.0, 0.0, 0.0], [5.0, 0.0, 10.0]); // seam

        // Evaluate top circle at t = 0.125 (45 degrees): must lie on exact circle of radius 5.
        let flat_top: Vec<f64> = top_p.iter().flat_map(|p| *p).collect();
        let p45 = evaluate_curve(2, &flat_top, Some(&top_w), &top_k, 0.125).unwrap();
        let r_err = (p45[0].dhypot(p45[1]) - 5.0).abs();
        assert!(r_err < 1e-12, "rational circle radius error {r_err}");
        assert!((p45[2] - 10.0).abs() < 1e-12);

        // Pick near the top circle at 135 degrees (far from seam at 0 degrees).
        let target = [
            -5.0 * std::f64::consts::FRAC_1_SQRT_2,
            5.0 * std::f64::consts::FRAC_1_SQRT_2,
            9.9,
        ];
        let refs = batch.refs();
        let outcome = pick_edge(&refs, target, AMBIGUITY_RATIO).unwrap();
        assert_eq!(outcome.best_index, 2);
        assert!((outcome.best_distance - 0.1).abs() < 1e-12);

        // Full clamped knots (n + p + 1) also evaluate identically.
        let mut full_k = Vec::with_capacity(top_k.len() + 2);
        full_k.push(top_k[0]);
        full_k.extend_from_slice(&top_k);
        full_k.push(*top_k.last().unwrap());
        let p45_full = evaluate_curve(2, &flat_top, Some(&top_w), &full_k, 0.125).unwrap();
        for i in 0..3 {
            assert!((p45_full[i] - p45[i]).abs() < 1e-14);
        }
    }

    #[test]
    fn ffi_abi_version_matches_constant() {
        assert_eq!(narwhal_pure_core_edgepick_abi(), EDGEPICK_ABI_VERSION);
    }

    #[test]
    fn ffi_evaluate_v1_maybe_uninit_overlap_and_invalid_args() {
        let poles = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 0.0, 0.0];
        let weights = [1.0, 1.0, 1.0];
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]; // full clamped

        // MaybeUninit output buffer
        let mut out = MaybeUninit::<[f64; 3]>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_evaluate_v1(
                2,
                poles.as_ptr(),
                3,
                weights.as_ptr(),
                3,
                knots.as_ptr(),
                knots.len(),
                1.0,
                out.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(code, OK);
        let pt = unsafe { out.assume_init() };
        assert_eq!(pt, [3.0, 0.0, 0.0]);

        // Unweighted (null weights, weight_count == 0)
        let mut out2 = MaybeUninit::<[f64; 3]>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_evaluate_v1(
                2,
                poles.as_ptr(),
                3,
                std::ptr::null(),
                0,
                knots.as_ptr(),
                knots.len(),
                0.0,
                out2.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(code, OK);
        assert_eq!(unsafe { out2.assume_init() }, [0.0, 0.0, 0.0]);

        // Overlap: out_point overlaps poles
        let mut shared = poles;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_evaluate_v1(
                    2,
                    shared.as_ptr(),
                    3,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    0.5,
                    shared.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );

        // Null output, non-null weights with weight_count == 0, NaN t
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_evaluate_v1(
                    2,
                    poles.as_ptr(),
                    3,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    0.5,
                    std::ptr::null_mut(),
                )
            },
            ERR_INVALID
        );
        let mut sentinel = [-999.0_f64; 3];
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_evaluate_v1(
                    2,
                    poles.as_ptr(),
                    3,
                    weights.as_ptr(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    0.5,
                    sentinel.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(sentinel, [-999.0; 3]);
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_evaluate_v1(
                    2,
                    poles.as_ptr(),
                    3,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    f64::NAN,
                    sentinel.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(sentinel, [-999.0; 3]);
    }

    #[test]
    fn ffi_sample_v1_maybe_uninit_overlap_capacity_and_invalid_args() {
        let poles = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let knots = [0.0, 1.0];

        // MaybeUninit output buffers
        let mut out_pts = MaybeUninit::<[f64; 9]>::uninit();
        let mut out_written = MaybeUninit::<usize>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_sample_v1(
                1,
                poles.as_ptr(),
                2,
                std::ptr::null(),
                0,
                knots.as_ptr(),
                knots.len(),
                2,
                out_pts.as_mut_ptr().cast::<f64>(),
                9,
                out_written.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        assert_eq!(unsafe { out_written.assume_init() }, 3);
        let pts = unsafe { out_pts.assume_init() };
        assert_eq!(pts, [0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 10.0, 0.0, 0.0]);

        // Insufficient capacity must not touch outputs
        let mut sentinel_pts = [-777.0_f64; 6];
        let mut sentinel_written = 999usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_sample_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    2,
                    sentinel_pts.as_mut_ptr(),
                    6,
                    &mut sentinel_written,
                )
            },
            ERR_INVALID
        );
        assert_eq!(sentinel_pts, [-777.0; 6]);
        assert_eq!(sentinel_written, 999);

        // Overlap: out_points overlaps out_written
        let mut raw = [0u64; 16];
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_sample_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    2,
                    raw.as_mut_ptr().cast::<f64>(),
                    9,
                    raw.as_mut_ptr().cast::<usize>(),
                )
            },
            ERR_INVALID
        );

        // Overlap: out_points overlaps poles
        let mut shared_poles = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut written = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_sample_v1(
                    1,
                    shared_poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    2,
                    shared_poles.as_mut_ptr(),
                    9,
                    &mut written,
                )
            },
            ERR_INVALID
        );

        // Null outputs
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_sample_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    2,
                    std::ptr::null_mut(),
                    9,
                    &mut written,
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_sample_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    2,
                    sentinel_pts.as_mut_ptr(),
                    6,
                    std::ptr::null_mut(),
                )
            },
            ERR_INVALID
        );
    }

    #[test]
    fn ffi_distance_v1_maybe_uninit_overlap_and_invalid_args() {
        let poles = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let knots = [0.0, 1.0];
        let point = [5.0, 3.0, 4.0];

        // MaybeUninit output
        let mut out_d = MaybeUninit::<f64>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_distance_v1(
                1,
                poles.as_ptr(),
                2,
                std::ptr::null(),
                0,
                knots.as_ptr(),
                knots.len(),
                point.as_ptr(),
                out_d.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        assert!((unsafe { out_d.assume_init() } - 5.0).abs() < 1e-12);

        // Overlap: out_distance overlaps point
        let mut shared_pt = point;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_distance_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    shared_pt.as_ptr(),
                    shared_pt.as_mut_ptr(),
                )
            },
            ERR_INVALID
        );

        // Null point or null out_distance
        let mut sentinel = -555.0_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_distance_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    std::ptr::null(),
                    &mut sentinel,
                )
            },
            ERR_INVALID
        );
        assert_eq!(sentinel, -555.0);
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_distance_v1(
                    1,
                    poles.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    knots.as_ptr(),
                    knots.len(),
                    point.as_ptr(),
                    std::ptr::null_mut(),
                )
            },
            ERR_INVALID
        );
    }

    #[test]
    fn ffi_rank_v1_maybe_uninit_overlap_capacity_and_invalid_args() {
        let batch = unit_box_edges();
        let n = batch.indices.len();
        let point = [5.0, 0.2, 10.0];

        // MaybeUninit output buffers
        let mut out_d = MaybeUninit::<[f64; 12]>::uninit();
        let mut out_i = MaybeUninit::<[i64; 12]>::uninit();
        let mut out_count = MaybeUninit::<usize>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_rank_v1(
                n,
                batch.indices.as_ptr(),
                batch.degrees.as_ptr(),
                batch.pole_offsets.as_ptr(),
                batch.poles.as_ptr(),
                batch.weights.as_ptr(),
                batch.weights.len(),
                batch.knot_offsets.as_ptr(),
                batch.knots.as_ptr(),
                point.as_ptr(),
                out_d.as_mut_ptr().cast::<f64>(),
                out_i.as_mut_ptr().cast::<i64>(),
                n,
                out_count.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        assert_eq!(unsafe { out_count.assume_init() }, 12);
        let ds = unsafe { out_d.assume_init() };
        let idxs = unsafe { out_i.assume_init() };
        assert_eq!(idxs[0], 5);
        assert!((ds[0] - 0.2).abs() < 1e-12);

        // Insufficient capacity must not write outputs
        let mut sent_d = [-1.0_f64; 4];
        let mut sent_i = [-1_i64; 4];
        let mut sent_c = 777usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_rank_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    point.as_ptr(),
                    sent_d.as_mut_ptr(),
                    sent_i.as_mut_ptr(),
                    4,
                    &mut sent_c,
                )
            },
            ERR_INVALID
        );
        assert_eq!(sent_d, [-1.0; 4]);
        assert_eq!(sent_i, [-1; 4]);
        assert_eq!(sent_c, 777);

        // Overlap: out_distances overlaps out_indices
        let mut overlap_buf = [0u64; 12];
        let mut count = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_rank_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    point.as_ptr(),
                    overlap_buf.as_mut_ptr().cast::<f64>(),
                    overlap_buf.as_mut_ptr().cast::<i64>(),
                    n,
                    &mut count,
                )
            },
            ERR_INVALID
        );

        // Overlap: out_distances overlaps point
        let mut pt_buf = [5.0, 0.2, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut idxs_buf = [0i64; 12];
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_rank_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    pt_buf.as_ptr(),
                    pt_buf.as_mut_ptr(),
                    idxs_buf.as_mut_ptr(),
                    n,
                    &mut count,
                )
            },
            ERR_INVALID
        );

        // Null out_count
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_rank_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    point.as_ptr(),
                    overlap_buf.as_mut_ptr().cast::<f64>(),
                    idxs_buf.as_mut_ptr(),
                    n,
                    std::ptr::null_mut(),
                )
            },
            ERR_INVALID
        );
    }

    #[test]
    fn ffi_pick_v1_maybe_uninit_overlap_and_invalid_args() {
        let batch = unit_box_edges();
        let n = batch.indices.len();
        let point = [5.0, 0.1, 10.1];

        // MaybeUninit outcome on success
        let mut out = MaybeUninit::<EdgePickOutcome>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_pick_v1(
                n,
                batch.indices.as_ptr(),
                batch.degrees.as_ptr(),
                batch.pole_offsets.as_ptr(),
                batch.poles.as_ptr(),
                batch.weights.as_ptr(),
                batch.weights.len(),
                batch.knot_offsets.as_ptr(),
                batch.knots.as_ptr(),
                point.as_ptr(),
                AMBIGUITY_RATIO,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        let outcome = unsafe { out.assume_init() };
        assert_eq!(outcome.best_index, 5);

        // MaybeUninit outcome on vertex refusal
        let corner = [0.0, 0.0, 0.0];
        let mut out_vertex = MaybeUninit::<EdgePickOutcome>::uninit();
        let code = unsafe {
            narwhal_pure_core_edgepick_pick_v1(
                n,
                batch.indices.as_ptr(),
                batch.degrees.as_ptr(),
                batch.pole_offsets.as_ptr(),
                batch.poles.as_ptr(),
                batch.weights.as_ptr(),
                batch.weights.len(),
                batch.knot_offsets.as_ptr(),
                batch.knots.as_ptr(),
                corner.as_ptr(),
                AMBIGUITY_RATIO,
                out_vertex.as_mut_ptr(),
            )
        };
        assert_eq!(code, PICK_ERR_ON_MULTIPLE_EDGES);
        let v_out = unsafe { out_vertex.assume_init() };
        assert_eq!(v_out.on_edge_count, 3);
        assert_eq!(v_out.best_index, 1);
        assert_eq!(v_out.second_index, 4);

        // Empty batch returns PICK_ERR_NO_EDGES without touching out_outcome
        let sentinel = EdgePickOutcome {
            best_index: -42,
            second_index: -43,
            best_distance: -1.0,
            second_distance: -2.0,
            on_edge_count: 99,
        };
        let mut preserved = sentinel;
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_pick_v1(
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    point.as_ptr(),
                    AMBIGUITY_RATIO,
                    &mut preserved,
                )
            },
            PICK_ERR_NO_EDGES
        );
        assert_eq!(preserved, sentinel);

        // Overlap: out_outcome overlaps point
        let mut shared = [0u64; 8];
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_pick_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    shared.as_ptr().cast::<f64>(),
                    AMBIGUITY_RATIO,
                    shared.as_mut_ptr().cast::<EdgePickOutcome>(),
                )
            },
            ERR_INVALID
        );

        // Null outcome or invalid ratio (< 1.0 or NaN)
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_pick_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    point.as_ptr(),
                    AMBIGUITY_RATIO,
                    std::ptr::null_mut(),
                )
            },
            ERR_INVALID
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_edgepick_pick_v1(
                    n,
                    batch.indices.as_ptr(),
                    batch.degrees.as_ptr(),
                    batch.pole_offsets.as_ptr(),
                    batch.poles.as_ptr(),
                    batch.weights.as_ptr(),
                    batch.weights.len(),
                    batch.knot_offsets.as_ptr(),
                    batch.knots.as_ptr(),
                    point.as_ptr(),
                    0.5,
                    &mut preserved,
                )
            },
            ERR_INVALID
        );
        assert_eq!(preserved, sentinel);
    }
}
