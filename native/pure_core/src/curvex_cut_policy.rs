//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Split / Trim cut-parameter policy (`intersect.py` retirement for Issue #308).
//!
//! Python retains `rhino3dm` SDK calls (`Curve.Trim`, `PolyCurve.Append`,
//! `Curve.Domain`, `PointAtStart`/`PointAtEnd`, `curve_curve` intersection hits,
//! and `nearest` closest-point queries); Rust owns all cut-parameter policy:
//!
//! * snapping crossings onto exact cutter-end parameters (`snap_to_cutter_ends`),
//! * overlap departure cut selection (`overlap_cut_params`),
//! * near-coincident parameter deduplication (`dedupe_params`),
//! * ignoring cuts at the curve's own ends and closed-curve seam opening (`plan_splits`),
//! * nearest-piece selection for Trim (`trim_select`).

use crate::{checked_slice, curvex, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_INPUT: i32 = -2;

pub const DEFAULT_OVERLAP_SAMPLES: usize = 120;
pub const MAX_CUT_PARAMS: usize = 262_144;

const SPAN_DEDUPE_REL: f64 = 1e-7;
const END_SNAP_REL: f64 = 1e-6;
const INTERIOR_END_EPS: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutPolicyError {
    InvalidInput,
}

impl CutPolicyError {
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INPUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SplitCutPlan {
    pub interior_cuts: Vec<f64>,
    pub rejoin_seam: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimSelection {
    pub drop_index: usize,
    pub kept_indices: Vec<usize>,
}

fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

fn validate_domain(t0: f64, t1: f64) -> Result<f64, CutPolicyError> {
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(CutPolicyError::InvalidInput);
    }
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Err(CutPolicyError::InvalidInput);
    }
    Ok(span)
}

fn validate_finite_slice(values: &[f64]) -> Result<(), CutPolicyError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(CutPolicyError::InvalidInput)
    }
}

fn validate_cutter_ends(ends: &[(f64, f64)]) -> Result<(), CutPolicyError> {
    for &(end_t, end_dist) in ends {
        if !end_t.is_finite() || !end_dist.is_finite() || end_dist < 0.0 {
            return Err(CutPolicyError::InvalidInput);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CutterLineKind {
    Line([f64; 3], [f64; 3]),
    Degenerate,
    NonLine,
}

fn classify_line_cutter(shape: &curvex::Shape) -> CutterLineKind {
    match shape {
        curvex::Shape::Line(l) => {
            if crate::offset::points_are_coincident(3, false, &l.from, &l.to) {
                CutterLineKind::Degenerate
            } else {
                CutterLineKind::Line(l.from, l.to)
            }
        }
        curvex::Shape::Polyline(p) => {
            if p.points.len() != 2 {
                return CutterLineKind::NonLine;
            }
            let (Some(&a), Some(&b)) = (p.points.first(), p.points.get(1)) else {
                return CutterLineKind::Degenerate;
            };
            if crate::offset::points_are_coincident(3, false, &a, &b) {
                CutterLineKind::Degenerate
            } else {
                CutterLineKind::Line(a, b)
            }
        }
        curvex::Shape::Nurbs(c) => {
            if c.order != 2 || c.cv_count != 2 {
                return CutterLineKind::NonLine;
            }
            let (Some(&x0), Some(&y0), Some(&z0), Some(&w0)) =
                (c.cvs.first(), c.cvs.get(1), c.cvs.get(2), c.cvs.get(3))
            else {
                return CutterLineKind::Degenerate;
            };
            let (Some(&x1), Some(&y1), Some(&z1), Some(&w1)) =
                (c.cvs.get(4), c.cvs.get(5), c.cvs.get(6), c.cvs.get(7))
            else {
                return CutterLineKind::Degenerate;
            };
            let (a, b) = if c.rational {
                if !w0.is_finite() || !w1.is_finite() || w0 <= 0.0 || w1 <= 0.0 {
                    return CutterLineKind::Degenerate;
                }
                ([x0 / w0, y0 / w0, z0 / w0], [x1 / w1, y1 / w1, z1 / w1])
            } else {
                ([x0, y0, z0], [x1, y1, z1])
            };
            if !a.iter().chain(&b).all(|v| v.is_finite())
                || crate::offset::points_are_coincident(3, false, &a, &b)
            {
                CutterLineKind::Degenerate
            } else {
                CutterLineKind::Line(a, b)
            }
        }
        curvex::Shape::Poly(p) => {
            if p.segments.len() == 1 {
                match p.segments.first() {
                    Some(seg) => classify_line_cutter(seg),
                    None => CutterLineKind::NonLine,
                }
            } else {
                CutterLineKind::NonLine
            }
        }
        curvex::Shape::Arc(_) => CutterLineKind::NonLine,
    }
}

fn extend_line_for_target_bbox(
    a: [f64; 3],
    b: [f64; 3],
    bb_lo: [f64; 3],
    bb_hi: [f64; 3],
    tol: f64,
) -> Result<curvex::Line, CutPolicyError> {
    if !a
        .iter()
        .chain(&b)
        .chain(&bb_lo)
        .chain(&bb_hi)
        .all(|v| v.is_finite())
        || !tol.is_finite()
        || tol < 0.0
    {
        return Err(CutPolicyError::InvalidInput);
    }
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let d_len = curvex::on_length3d(d[0], d[1], d[2]);
    let dd = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if !d_len.is_finite() || d_len <= 0.0 || !dd.is_finite() || dd <= 0.0 {
        return Err(CutPolicyError::InvalidInput);
    }
    let c = [
        0.5 * (bb_lo[0] + bb_hi[0]),
        0.5 * (bb_lo[1] + bb_hi[1]),
        0.5 * (bb_lo[2] + bb_hi[2]),
    ];
    let r = [
        0.5 * (bb_hi[0] - bb_lo[0]),
        0.5 * (bb_hi[1] - bb_lo[1]),
        0.5 * (bb_hi[2] - bb_lo[2]),
    ];
    let r_len = curvex::on_length3d(r[0], r[1], r[2]);
    if !r_len.is_finite() {
        return Err(CutPolicyError::InvalidInput);
    }
    let h = r_len + 2.0 * tol + 0.25 * r_len + 1e-3;
    let ca = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let s_c = (ca[0] * d[0] + ca[1] * d[1] + ca[2] * d[2]) / dd;
    let p_c = [a[0] + s_c * d[0], a[1] + s_c * d[1], a[2] + s_c * d[2]];
    let u = [d[0] / d_len, d[1] / d_len, d[2] / d_len];
    let from = [p_c[0] - h * u[0], p_c[1] - h * u[1], p_c[2] - h * u[2]];
    let to = [p_c[0] + h * u[0], p_c[1] + h * u[1], p_c[2] + h * u[2]];
    if !s_c.is_finite()
        || !p_c
            .iter()
            .chain(&u)
            .chain(&from)
            .chain(&to)
            .all(|v| v.is_finite())
        || crate::offset::points_are_coincident(3, false, &from, &to)
    {
        return Err(CutPolicyError::InvalidInput);
    }
    Ok(curvex::Line {
        from,
        to,
        t0: -h,
        t1: h,
    })
}

fn filter_extended_line_overlaps(
    target: &curvex::Shape,
    extended: &curvex::Line,
    tol: f64,
    hits: Vec<curvex::Hit>,
) -> Result<Vec<curvex::Hit>, CutPolicyError> {
    let Some(piece) = target.piece() else {
        return Err(CutPolicyError::InvalidInput);
    };
    let (t0, t1) = (piece.t0, piece.t1);
    let span = validate_domain(t0, t1)?;
    let samples = DEFAULT_OVERLAP_SAMPLES;
    let mut best_start = 0usize;
    let mut best_len = 0usize;
    let mut cur_start = 0usize;
    let mut cur_len = 0usize;
    for i in 0..=samples {
        let t = t0 + span * (i as f64) / (samples as f64);
        let p = piece.point(t);
        if curvex::point_line_dist(p, extended.from, extended.to) <= tol {
            if cur_len == 0 {
                cur_start = i;
            }
            cur_len += 1;
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_len = 0;
        }
    }
    if best_len < 3 {
        return Ok(hits);
    }
    let overlap_lo = t0 + span * (best_start as f64) / (samples as f64);
    let overlap_hi = t0 + span * ((best_start + best_len - 1) as f64) / (samples as f64);
    let point_hit_ts: Vec<f64> = hits.iter().map(|h| h.t_a).collect();
    let kept_ts = overlap_cut_params(
        t0,
        t1,
        tol,
        overlap_lo,
        overlap_hi,
        samples,
        &point_hit_ts,
        &[],
    )?;
    let mut out: Vec<curvex::Hit> = kept_ts
        .into_iter()
        .map(|t| curvex::Hit {
            point: piece.point(t),
            t_a: t,
            t_b: 0.0,
        })
        .collect();
    out.sort_by(|a, b| a.t_a.total_cmp(&b.t_a));
    Ok(out)
}

/// Compute intersection hits between `target` and `cutter`, optionally extending
/// line cutters (`A -> B`) to infinite lines `A + s * (B - A)`.
///
/// Returns `(hits, cutter_extended)`.
/// OURS: Non-line cutters (arcs, circles, curved NURBS, multi-segment polylines) are
/// never extended even when `extend_cutting_lines` is `true`, returning `false` for
/// `cutter_extended`. Degenerate zero-length line cutters return `InvalidInput`.
pub(crate) fn extend_line_cutter_hits(
    target: &curvex::Shape,
    cutter: &curvex::Shape,
    extend_cutting_lines: bool,
    tol: f64,
    max_depth: usize,
) -> Result<(Vec<curvex::Hit>, bool), CutPolicyError> {
    if !tol.is_finite() || tol < 0.0 || max_depth > curvex::MAX_DEPTH {
        return Err(CutPolicyError::InvalidInput);
    }
    if !extend_cutting_lines {
        let hits = curvex::point_hits(target, cutter, tol, max_depth)
            .ok_or(CutPolicyError::InvalidInput)?;
        return Ok((hits, false));
    }
    match classify_line_cutter(cutter) {
        CutterLineKind::Line(a, b) => {
            let (bb_lo, bb_hi) = target.bbox().ok_or(CutPolicyError::InvalidInput)?;
            let extended = extend_line_for_target_bbox(a, b, bb_lo, bb_hi, tol)?;
            let extended_shape = curvex::Shape::Line(extended.clone());
            let raw_hits = curvex::point_hits(target, &extended_shape, tol, max_depth)
                .ok_or(CutPolicyError::InvalidInput)?;
            let hits = filter_extended_line_overlaps(target, &extended, tol, raw_hits)?;
            Ok((hits, true))
        }
        CutterLineKind::Degenerate => Err(CutPolicyError::InvalidInput),
        CutterLineKind::NonLine => {
            let hits = curvex::point_hits(target, cutter, tol, max_depth)
                .ok_or(CutPolicyError::InvalidInput)?;
            Ok((hits, false))
        }
    }
}

/// Compute intersection hits between NURBS curves `target` and `cutter`, optionally
/// extending line cutters (`order == 2`, `cv_count == 2`, non-degenerate) to infinite lines.
///
/// Returns `(hits, cutter_extended)`.
/// OURS: Non-line cutters (degree >= 2 or more than 2 control points, such as arcs,
/// circles, curved NURBS, or multi-segment polylines) are never extended even when
/// `extend_cutting_lines` is `true`, returning `false` for `cutter_extended`. Degenerate
/// zero-length line cutters return `InvalidInput`.
pub fn extend_line_cutter_nurbs_hits(
    target: curvex::NurbsView<'_>,
    cutter: curvex::NurbsView<'_>,
    extend_cutting_lines: bool,
    tol: f64,
    max_depth: usize,
) -> Result<(Vec<curvex::CurveHit>, bool), CutPolicyError> {
    let target_shape = curvex::shape_from_view(target).ok_or(CutPolicyError::InvalidInput)?;
    let cutter_shape = curvex::shape_from_view(cutter).ok_or(CutPolicyError::InvalidInput)?;
    let (hits, extended) = extend_line_cutter_hits(
        &target_shape,
        &cutter_shape,
        extend_cutting_lines,
        tol,
        max_depth,
    )?;
    Ok((
        hits.into_iter()
            .map(|h| curvex::CurveHit {
                point: h.point,
                t_a: h.t_a,
                t_b: h.t_b,
            })
            .collect(),
        extended,
    ))
}

/// Compute Trim/Split intersection hits between encoded `target` and `cutter` curves,
/// optionally extending line cutters (`extend_cutting_lines != 0`) to infinite lines.
///
/// Each hit writes 5 `f64` values `[x, y, z, t_target, t_cutter]`.
/// Writes `*out_count` and `*out_cutter_extended` (`1` if a line cutter was extended,
/// `0` otherwise). When `capacity < *out_count`, returns `ERR_SHORT` with `*out_count` set.
///
/// # Safety
/// Input record spans must be readable for their lengths, `out_hits` writable for
/// `capacity * 5` `f64` values, `out_count` and `out_cutter_extended` writable, and all
/// output spans must be disjoint from input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_trim_extend_line_cutter_v1(
    target_record: *const u8,
    target_len: usize,
    cutter_record: *const u8,
    cutter_len: usize,
    extend_cutting_lines: u8,
    tol: f64,
    max_depth: usize,
    out_hits: *mut f64,
    capacity: usize,
    out_count: *mut usize,
    out_cutter_extended: *mut u8,
) -> i32 {
    let Some(out_values) = capacity.checked_mul(5) else {
        return ERR_ABI;
    };
    if out_values > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(target_record, target_len)
        || !raw_span_is_valid(cutter_record, cutter_len)
        || !raw_span_is_valid(out_hits.cast_const(), out_values)
        || out_count.is_null()
        || !raw_span_is_valid(out_count.cast_const(), 1)
        || out_cutter_extended.is_null()
        || !raw_span_is_valid(out_cutter_extended.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (
        Some(target_span),
        Some(cutter_span),
        Some(out_hits_span),
        Some(out_count_span),
        Some(out_ext_span),
    ) = (
        byte_span(target_record, target_len),
        byte_span(cutter_record, cutter_len),
        byte_span(out_hits.cast_const(), out_values),
        byte_span(out_count.cast_const(), 1),
        byte_span(out_cutter_extended.cast_const(), 1),
    )
    else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[target_span, cutter_span],
        &[out_hits_span, out_count_span, out_ext_span],
    ) {
        return ERR_ABI;
    }

    let extend_flag = match extend_cutting_lines {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };
    if !tol.is_finite() || tol < 0.0 || max_depth > curvex::MAX_DEPTH {
        return ERR_INPUT;
    }

    let Some(target_slice) = (unsafe { checked_slice(target_record, target_len) }) else {
        return ERR_ABI;
    };
    let Some(cutter_slice) = (unsafe { checked_slice(cutter_record, cutter_len) }) else {
        return ERR_ABI;
    };
    if target_slice.is_empty() || cutter_slice.is_empty() {
        return ERR_INPUT;
    }

    let Ok(target) = curvex::shape_from_record(target_slice) else {
        return ERR_INPUT;
    };
    let Ok(cutter) = curvex::shape_from_record(cutter_slice) else {
        return ERR_INPUT;
    };

    let (hits, extended) =
        match extend_line_cutter_hits(&target, &cutter, extend_flag, tol, max_depth) {
            Ok(res) => res,
            Err(err) => return err.code(),
        };

    let need = hits.len();
    unsafe {
        ptr::write(out_count, need);
        ptr::write(out_cutter_extended, u8::from(extended));
    }
    if capacity < need {
        return ERR_SHORT;
    }
    if need > 0 {
        let Some(needed_values) = need.checked_mul(5) else {
            return ERR_ABI;
        };
        let mut packed = Vec::with_capacity(needed_values);
        for hit in &hits {
            packed.extend_from_slice(&[hit.point[0], hit.point[1], hit.point[2], hit.t_a, hit.t_b]);
        }
        unsafe {
            ptr::copy_nonoverlapping(packed.as_ptr(), out_hits, needed_values);
        }
    }
    OK
}

/// Snap crossing parameters onto exact cutter-end parameters lying on `curve`.
///
/// Any cutter end whose distance to `curve` is `<= tol` is eligible. Each crossing
/// parameter `t` within `(t1 - t0) * 1e-6` of its nearest eligible cutter end snaps
/// to that exact end parameter; otherwise `t` is preserved unchanged.
pub fn snap_to_cutter_ends(
    t0: f64,
    t1: f64,
    tol: f64,
    params: &[f64],
    cutter_ends: &[(f64, f64)],
) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    if !tol.is_finite() || tol < 0.0 {
        return Err(CutPolicyError::InvalidInput);
    }
    validate_finite_slice(params)?;
    validate_cutter_ends(cutter_ends)?;

    if params.is_empty() {
        return Ok(Vec::new());
    }

    let near = span * END_SNAP_REL;
    let eligible_ends: Vec<f64> = cutter_ends
        .iter()
        .filter_map(|&(end_t, end_dist)| (end_dist <= tol).then_some(end_t))
        .collect();

    let mut out = Vec::with_capacity(params.len());
    for &t in params {
        let mut best: Option<(f64, f64)> = None;
        for &e in &eligible_ends {
            let d = (e - t).abs();
            if best.is_none_or(|(_, best_d)| d < best_d) {
                best = Some((e, d));
            }
        }
        match best {
            Some((q, d)) if d <= near => out.push(q),
            _ => out.push(t),
        }
    }
    Ok(out)
}

fn departure(
    tol: f64,
    window_lo: f64,
    window_hi: f64,
    solver_t: f64,
    cutter_ends: &[(f64, f64)],
) -> f64 {
    for &(end_t, end_dist) in cutter_ends {
        if end_dist <= tol && window_lo <= end_t && end_t <= window_hi {
            return end_t;
        }
    }
    solver_t
}

/// Compute cut parameters on `curve` for a partially overlapping `cutter`.
///
/// Retains every genuine crossing outside `[overlap_lo - h, overlap_hi + h]` where
/// `h = (t1 - t0) / overlap_samples`, discards point hits inside the overlap stretch,
/// and emits exact departure cuts at both ends (preferring a cutter end lying on
/// `curve` within `tol` inside the departure window, else the window's extremal
/// point-solver hit, else the sampled overlap endpoint).
#[allow(clippy::too_many_arguments)]
pub fn overlap_cut_params(
    t0: f64,
    t1: f64,
    tol: f64,
    overlap_lo: f64,
    overlap_hi: f64,
    overlap_samples: usize,
    point_hits: &[f64],
    cutter_ends: &[(f64, f64)],
) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    if !tol.is_finite()
        || tol < 0.0
        || !overlap_lo.is_finite()
        || !overlap_hi.is_finite()
        || overlap_lo > overlap_hi
        || overlap_samples == 0
    {
        return Err(CutPolicyError::InvalidInput);
    }
    validate_finite_slice(point_hits)?;
    validate_cutter_ends(cutter_ends)?;

    let h = span / (overlap_samples as f64);
    let mut keep = Vec::with_capacity(point_hits.len() + 2);
    let mut start_best: Option<f64> = None;
    let mut end_best: Option<f64> = None;

    for &t in point_hits {
        if t < overlap_lo - h || t > overlap_hi + h {
            keep.push(t);
        }
        if overlap_lo - h <= t && t <= overlap_lo {
            start_best = Some(match start_best {
                Some(prev) => py_min(prev, t),
                None => t,
            });
        }
        if overlap_hi <= t && t <= overlap_hi + h {
            end_best = Some(match end_best {
                Some(prev) => py_max(prev, t),
                None => t,
            });
        }
    }

    let start_solver = start_best.unwrap_or(overlap_lo);
    let end_solver = end_best.unwrap_or(overlap_hi);
    keep.push(departure(
        tol,
        overlap_lo - h,
        overlap_lo,
        start_solver,
        cutter_ends,
    ));
    keep.push(departure(
        tol,
        overlap_hi,
        overlap_hi + h,
        end_solver,
        cutter_ends,
    ));
    Ok(keep)
}

/// Sort `params` ascending and collapse cuts within `(t1 - t0) * 1e-7`.
pub fn dedupe_params(t0: f64, t1: f64, params: &[f64]) -> Result<Vec<f64>, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    validate_finite_slice(params)?;

    let span_tol = span * SPAN_DEDUPE_REL;
    let mut sorted = params.to_vec();
    sorted.sort_by(f64::total_cmp);

    let mut out = Vec::with_capacity(sorted.len());
    for t in sorted {
        if out.last().is_none_or(|&prev| t - prev > span_tol) {
            out.push(t);
        }
    }
    Ok(out)
}

/// Plan sorted, optionally deduplicated interior cut parameters and closed-curve
/// seam-rejoin behavior.
///
/// Cuts at the curve's own ends (`<= t0 + 1e-9` or `>= t1 - 1e-9`) are filtered out
/// of `interior_cuts`. For a closed curve (`closed = true`), `rejoin_seam` is `true`
/// when there is at least one interior cut and no cut lies within `(t1 - t0) * 1e-7`
/// of the seam (`t0` or `t1`).
pub fn plan_splits(
    t0: f64,
    t1: f64,
    closed: bool,
    dedupe: bool,
    params: &[f64],
) -> Result<SplitCutPlan, CutPolicyError> {
    let span = validate_domain(t0, t1)?;
    validate_finite_slice(params)?;

    let candidates = if dedupe {
        dedupe_params(t0, t1, params)?
    } else {
        let mut sorted = params.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted
    };

    if candidates.is_empty() {
        return Ok(SplitCutPlan {
            interior_cuts: Vec::new(),
            rejoin_seam: false,
        });
    }

    let seam_eps = span * SPAN_DEDUPE_REL;
    let at_seam = closed
        && candidates
            .iter()
            .any(|&t| (t - t0).abs() <= seam_eps || (t - t1).abs() <= seam_eps);

    let interior_cuts: Vec<f64> = candidates
        .into_iter()
        .filter(|&t| t > t0 + INTERIOR_END_EPS && t < t1 - INTERIOR_END_EPS)
        .collect();

    let rejoin_seam = closed && !at_seam && !interior_cuts.is_empty();
    Ok(SplitCutPlan {
        interior_cuts,
        rejoin_seam,
    })
}

/// Select the piece nearest the Trim pick (`drop_index`, preserving first on ties)
/// and return the remaining piece indices in order.
pub fn trim_select(distances: &[f64]) -> Result<TrimSelection, CutPolicyError> {
    if distances.is_empty() {
        return Err(CutPolicyError::InvalidInput);
    }
    for &d in distances {
        if !d.is_finite() || d < 0.0 {
            return Err(CutPolicyError::InvalidInput);
        }
    }

    let mut drop_index = 0usize;
    let mut best_dist = distances[0];
    for (i, &d) in distances.iter().enumerate().skip(1) {
        if d < best_dist {
            best_dist = d;
            drop_index = i;
        }
    }

    let kept_indices: Vec<usize> = (0..distances.len()).filter(|&i| i != drop_index).collect();
    Ok(TrimSelection {
        drop_index,
        kept_indices,
    })
}

fn byte_span<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn has_buffer_overlap(inputs: &[(usize, usize)], outputs: &[(usize, usize)]) -> bool {
    for &out_a in outputs {
        for &inp in inputs {
            if spans_overlap(inp, out_a) {
                return true;
            }
        }
    }
    for (i, &out_a) in outputs.iter().enumerate() {
        for &out_b in &outputs[i + 1..] {
            if spans_overlap(out_a, out_b) {
                return true;
            }
        }
    }
    false
}

/// Snap crossing parameters onto exact cutter-end parameters across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_snap_ends_v1(
    t0: f64,
    t1: f64,
    tol: f64,
    params: *const f64,
    params_len: usize,
    end_ts: *const f64,
    end_dists: *const f64,
    ends_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if params_len > MAX_CUT_PARAMS || ends_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(params, params_len)
        || !raw_span_is_valid(end_ts, ends_len)
        || !raw_span_is_valid(end_dists, ends_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (
        Some(params_span),
        Some(end_ts_span),
        Some(end_dists_span),
        Some(out_params_span),
        Some(out_len_span),
    ) = (
        byte_span(params, params_len),
        byte_span(end_ts, ends_len),
        byte_span(end_dists, ends_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
    )
    else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[params_span, end_ts_span, end_dists_span],
        &[out_params_span, out_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(params_slice) = (unsafe { checked_slice(params, params_len) }) else {
        return ERR_ABI;
    };
    let Some(end_ts_slice) = (unsafe { checked_slice(end_ts, ends_len) }) else {
        return ERR_ABI;
    };
    let Some(end_dists_slice) = (unsafe { checked_slice(end_dists, ends_len) }) else {
        return ERR_ABI;
    };

    let ends: Vec<(f64, f64)> = end_ts_slice
        .iter()
        .copied()
        .zip(end_dists_slice.iter().copied())
        .collect();
    let snapped = match snap_to_cutter_ends(t0, t1, tol, params_slice, &ends) {
        Ok(v) => v,
        Err(err) => return err.code(),
    };

    let need = snapped.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    if need > 0 {
        unsafe {
            ptr::copy_nonoverlapping(snapped.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Compute overlap cut parameters (crossings outside the overlap plus both
/// departure cuts) across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_overlap_cuts_v1(
    t0: f64,
    t1: f64,
    tol: f64,
    overlap_lo: f64,
    overlap_hi: f64,
    overlap_samples: usize,
    point_hits: *const f64,
    hits_len: usize,
    end_ts: *const f64,
    end_dists: *const f64,
    ends_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if hits_len > MAX_CUT_PARAMS || ends_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(point_hits, hits_len)
        || !raw_span_is_valid(end_ts, ends_len)
        || !raw_span_is_valid(end_dists, ends_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (
        Some(hits_span),
        Some(end_ts_span),
        Some(end_dists_span),
        Some(out_params_span),
        Some(out_len_span),
    ) = (
        byte_span(point_hits, hits_len),
        byte_span(end_ts, ends_len),
        byte_span(end_dists, ends_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
    )
    else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[hits_span, end_ts_span, end_dists_span],
        &[out_params_span, out_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(hits_slice) = (unsafe { checked_slice(point_hits, hits_len) }) else {
        return ERR_ABI;
    };
    let Some(end_ts_slice) = (unsafe { checked_slice(end_ts, ends_len) }) else {
        return ERR_ABI;
    };
    let Some(end_dists_slice) = (unsafe { checked_slice(end_dists, ends_len) }) else {
        return ERR_ABI;
    };

    let ends: Vec<(f64, f64)> = end_ts_slice
        .iter()
        .copied()
        .zip(end_dists_slice.iter().copied())
        .collect();
    let cuts = match overlap_cut_params(
        t0,
        t1,
        tol,
        overlap_lo,
        overlap_hi,
        overlap_samples,
        hits_slice,
        &ends,
    ) {
        Ok(v) => v,
        Err(err) => return err.code(),
    };

    let need = cuts.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    if need > 0 {
        unsafe {
            ptr::copy_nonoverlapping(cuts.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Plan sorted, optionally deduplicated interior cut parameters and closed-curve
/// seam-rejoin behavior across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_plan_splits_v1(
    t0: f64,
    t1: f64,
    closed: u8,
    dedupe: u8,
    params: *const f64,
    params_len: usize,
    out_params: *mut f64,
    out_capacity: usize,
    out_len: *mut usize,
    out_rejoin_seam: *mut u8,
) -> i32 {
    if params_len > MAX_CUT_PARAMS || out_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(params, params_len)
        || !raw_span_is_valid(out_params.cast_const(), out_capacity)
        || out_len.is_null()
        || !raw_span_is_valid(out_len.cast_const(), 1)
        || out_rejoin_seam.is_null()
        || !raw_span_is_valid(out_rejoin_seam.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (Some(params_span), Some(out_params_span), Some(out_len_span), Some(out_rejoin_span)) = (
        byte_span(params, params_len),
        byte_span(out_params.cast_const(), out_capacity),
        byte_span(out_len.cast_const(), 1),
        byte_span(out_rejoin_seam.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[params_span],
        &[out_params_span, out_len_span, out_rejoin_span],
    ) {
        return ERR_ABI;
    }

    let is_closed = match closed {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };
    let should_dedupe = match dedupe {
        0 => false,
        1 => true,
        _ => return ERR_INPUT,
    };

    let Some(params_slice) = (unsafe { checked_slice(params, params_len) }) else {
        return ERR_ABI;
    };

    let plan = match plan_splits(t0, t1, is_closed, should_dedupe, params_slice) {
        Ok(p) => p,
        Err(err) => return err.code(),
    };

    let need = plan.interior_cuts.len();
    unsafe {
        ptr::write(out_len, need);
    }
    if out_capacity < need {
        return ERR_SHORT;
    }
    unsafe {
        ptr::write(out_rejoin_seam, u8::from(plan.rejoin_seam));
        if need > 0 {
            ptr::copy_nonoverlapping(plan.interior_cuts.as_ptr(), out_params, need);
        }
    }
    OK
}

/// Select the piece nearest the Trim pick and write the remaining piece indices
/// across the C ABI.
///
/// # Safety
/// Non-empty input buffers must be readable and initialized for their counts, output buffers
/// must be writable and aligned for their capacities, and all output spans must be disjoint
/// from all input spans and from one another.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_trim_select_v1(
    distances: *const f64,
    count: usize,
    out_drop_index: *mut usize,
    out_kept_indices: *mut usize,
    out_kept_capacity: usize,
    out_kept_len: *mut usize,
) -> i32 {
    if count > MAX_CUT_PARAMS || out_kept_capacity > MAX_CUT_PARAMS {
        return ERR_ABI;
    }
    if !raw_span_is_valid(distances, count)
        || out_drop_index.is_null()
        || !raw_span_is_valid(out_drop_index.cast_const(), 1)
        || !raw_span_is_valid(out_kept_indices.cast_const(), out_kept_capacity)
        || out_kept_len.is_null()
        || !raw_span_is_valid(out_kept_len.cast_const(), 1)
    {
        return ERR_ABI;
    }

    let (Some(dist_span), Some(out_drop_span), Some(out_kept_span), Some(out_kept_len_span)) = (
        byte_span(distances, count),
        byte_span(out_drop_index.cast_const(), 1),
        byte_span(out_kept_indices.cast_const(), out_kept_capacity),
        byte_span(out_kept_len.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };

    if has_buffer_overlap(
        &[dist_span],
        &[out_drop_span, out_kept_span, out_kept_len_span],
    ) {
        return ERR_ABI;
    }

    let Some(dist_slice) = (unsafe { checked_slice(distances, count) }) else {
        return ERR_ABI;
    };

    let sel = match trim_select(dist_slice) {
        Ok(s) => s,
        Err(err) => return err.code(),
    };

    let need = sel.kept_indices.len();
    unsafe {
        ptr::write(out_kept_len, need);
    }
    if out_kept_capacity < need {
        return ERR_SHORT;
    }
    unsafe {
        ptr::write(out_drop_index, sel.drop_index);
        if need > 0 {
            ptr::copy_nonoverlapping(sel.kept_indices.as_ptr(), out_kept_indices, need);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{PI, TAU};
    use std::mem::MaybeUninit;

    #[test]
    fn report_146_c_shaped_cutter_touching_corner_snaps_to_exact_6() {
        // Measured report #146 case: a C-shaped cutter touching a rectangle's corner at t = 6.0
        // on domain [0, 8] produced a grazing solver hit at t = 6.000000108 (6.5e-7 along edge).
        // Cutter-end snapping snaps it to exact t = 6.0, leaving hits beyond 1e-6 * span alone.
        let params = [2.5, 6.000000108, 7.25];
        let ends = [(6.0, 0.0), (5.0, 0.0)];
        let snapped = snap_to_cutter_ends(0.0, 8.0, 1e-6, &params, &ends).expect("snap");
        assert_eq!(snapped[0], 2.5);
        assert_eq!(snapped[1], 6.0);
        assert_eq!(snapped[2], 7.25);

        // A hit farther than (t1 - t0) * 1e-6 from the cutter end is not snapped.
        let far = [6.0 + 9e-6];
        assert_eq!(
            snap_to_cutter_ends(0.0, 8.0, 1e-6, &far, &ends).expect("far"),
            vec![6.0 + 9e-6]
        );

        // A cutter end farther than tol from the curve is not eligible for snapping.
        let off_ends = [(6.0, 2e-6)];
        assert_eq!(
            snap_to_cutter_ends(0.0, 8.0, 1e-6, &[6.000000108], &off_ends).expect("off"),
            vec![6.000000108]
        );
    }

    #[test]
    fn partial_collinear_overlap_produces_both_departure_cuts() {
        // Report #128 fixture: circle [0, TAU] overlapped by arc [0.2, 1.0].
        // `_detect_overlap` samples fall inside the overlap, so `lo` is within one sample
        // step `h` after 0.2 and `hi` is within `h` before 1.0.
        // Cutter ends sit on the circle at t = 0.2 and t = 1.0; noisy point hits inside
        // the overlap are dropped, while an external crossing at t = 3.5 is kept.
        let h = TAU / (DEFAULT_OVERLAP_SAMPLES as f64);
        let lo = 0.2 + 0.3 * h;
        let hi = 1.0 - 0.3 * h;
        let point_hits = [0.5 * (lo + hi), 3.5];
        let ends = [(0.2, 1e-15), (1.0, 1e-15)];
        let cuts = overlap_cut_params(
            0.0,
            TAU,
            1e-6,
            lo,
            hi,
            DEFAULT_OVERLAP_SAMPLES,
            &point_hits,
            &ends,
        )
        .expect("overlap cuts");
        assert_eq!(cuts, vec![3.5, 0.2, 1.0]);

        // Without cutter ends inside the departure windows, extremal solver hits inside
        // [lo - h, lo] and [hi, hi + h] are chosen, or lo/hi if none fall in the window.
        let solver_hits = [lo - 0.5 * h, lo - 0.1 * h, 0.5 * (lo + hi), hi + 0.4 * h];
        let fallback_cuts = overlap_cut_params(
            0.0,
            TAU,
            1e-6,
            lo,
            hi,
            DEFAULT_OVERLAP_SAMPLES,
            &solver_hits,
            &[],
        )
        .expect("fallback cuts");
        assert_eq!(fallback_cuts, vec![lo - 0.5 * h, hi + 0.4 * h]);

        let sampled_only =
            overlap_cut_params(0.0, TAU, 1e-6, lo, hi, DEFAULT_OVERLAP_SAMPLES, &[], &[])
                .expect("sampled");
        assert_eq!(sampled_only, vec![lo, hi]);
    }

    #[test]
    fn cuts_closer_than_trim_tolerance_collapse() {
        // Domain [0, 10] -> span_tol = 1e-6.
        // 3.0 and 3.0 + 5e-7 collapse to 3.0; 3.0 + 2e-6 survives.
        let raw = [7.0, 3.0 + 5e-7, 3.0, 3.0 + 2e-6];
        let plan = plan_splits(0.0, 10.0, false, true, &raw).expect("dedupe plan");
        assert!(!plan.rejoin_seam);
        assert_eq!(plan.interior_cuts, vec![3.0, 3.0 + 2e-6, 7.0]);
    }

    #[test]
    fn cuts_at_curves_own_ends_are_ignored() {
        let plan = plan_splits(
            2.0,
            10.0,
            false,
            true,
            &[1.9, 2.0, 2.0 + 5e-10, 5.0, 10.0 - 5e-10, 10.0, 10.5],
        )
        .expect("ends filtered");
        assert_eq!(plan.interior_cuts, vec![5.0]);
        assert!(!plan.rejoin_seam);

        // Non-dedupe mode (split_curve_at) keeps near-coincident interior cuts (e.g. #146
        // 4.0 + 8.85e-8 on [0, 8]) while still ignoring ends within 1e-9.
        let raw_plan = plan_splits(
            0.0,
            8.0,
            false,
            false,
            &[0.0, 5e-10, 4.0 + 8.85e-8, 5.5, 8.0],
        )
        .expect("raw plan");
        assert_eq!(raw_plan.interior_cuts, vec![4.0 + 8.85e-8, 5.5]);
    }

    #[test]
    fn closed_curve_opening_and_seam_cut_rule() {
        // Closed circle [0, TAU] with one interior cut opens across the seam.
        let one_cut = plan_splits(0.0, TAU, true, true, &[PI]).expect("one cut");
        assert_eq!(one_cut.interior_cuts, vec![PI]);
        assert!(one_cut.rejoin_seam);

        // Closed circle cut at t = 0 and t = PI (diameter through the seam):
        // must NOT rejoin the seam pieces, otherwise it closes back into 1 piece.
        let seam_cut = plan_splits(0.0, TAU, true, true, &[0.0, PI]).expect("seam cut");
        assert_eq!(seam_cut.interior_cuts, vec![PI]);
        assert!(!seam_cut.rejoin_seam);

        // Cut at t = TAU - 1e-8 (within span_tol = TAU * 1e-7 of seam, but > 1e-9 from TAU):
        // treated as at-seam so rejoin_seam stays false.
        let near_seam = plan_splits(0.0, TAU, true, true, &[TAU - 1e-8, 2.0]).expect("near seam");
        assert_eq!(near_seam.interior_cuts, vec![2.0, TAU - 1e-8]);
        assert!(!near_seam.rejoin_seam);

        // Only a cut at the seam -> no interior cuts, no rejoin.
        let only_seam = plan_splits(0.0, TAU, true, true, &[0.0]).expect("only seam");
        assert!(only_seam.interior_cuts.is_empty());
        assert!(!only_seam.rejoin_seam);
    }

    #[test]
    fn trim_select_picks_nearest_piece_and_preserves_order() {
        let sel = trim_select(&[2.5, 0.01, 1.2, 0.01]).expect("trim select");
        assert_eq!(sel.drop_index, 1);
        assert_eq!(sel.kept_indices, vec![0, 2, 3]);

        let single = trim_select(&[0.5]).expect("single piece");
        assert_eq!(single.drop_index, 0);
        assert!(single.kept_indices.is_empty());

        assert_eq!(trim_select(&[]), Err(CutPolicyError::InvalidInput));
        assert_eq!(trim_select(&[-0.1, 1.0]), Err(CutPolicyError::InvalidInput));
        assert_eq!(
            trim_select(&[1.0, f64::NAN]),
            Err(CutPolicyError::InvalidInput)
        );
    }

    #[test]
    fn ffi_maybe_uninit_short_ok_and_error_isolation() {
        // 1. snap_ends_v1 with MaybeUninit
        let params = [1.0, 6.000000108, 7.0];
        let end_ts = [6.0];
        let end_dists = [0.0];
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 1];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_cut_policy_snap_ends_v1(
                0.0,
                8.0,
                1e-6,
                params.as_ptr(),
                params.len(),
                end_ts.as_ptr(),
                end_dists.as_ptr(),
                1,
                short_buf.as_mut_ptr().cast::<f64>(),
                1,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 3);

        let mut ok_buf = [MaybeUninit::<f64>::uninit(); 3];
        let rc_ok = unsafe {
            narwhal_pure_core_cut_policy_snap_ends_v1(
                0.0,
                8.0,
                1e-6,
                params.as_ptr(),
                params.len(),
                end_ts.as_ptr(),
                end_dists.as_ptr(),
                1,
                ok_buf.as_mut_ptr().cast::<f64>(),
                3,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { ok_buf[0].assume_init() }, 1.0);
        assert_eq!(unsafe { ok_buf[1].assume_init() }, 6.0);
        assert_eq!(unsafe { ok_buf[2].assume_init() }, 7.0);

        // 2. overlap_cuts_v1 with MaybeUninit
        let ov_hits = [3.5];
        let ov_end_ts = [0.2, 1.0];
        let ov_end_dists = [0.0, 0.0];
        let mut ov_out = [MaybeUninit::<f64>::uninit(); 3];
        let mut ov_len = MaybeUninit::<usize>::uninit();
        let rc_ov = unsafe {
            narwhal_pure_core_cut_policy_overlap_cuts_v1(
                0.0,
                TAU,
                1e-6,
                0.21,
                0.99,
                120,
                ov_hits.as_ptr(),
                1,
                ov_end_ts.as_ptr(),
                ov_end_dists.as_ptr(),
                2,
                ov_out.as_mut_ptr().cast::<f64>(),
                3,
                ov_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov, OK);
        assert_eq!(unsafe { ov_len.assume_init() }, 3);
        assert_eq!(unsafe { ov_out[0].assume_init() }, 3.5);
        assert_eq!(unsafe { ov_out[1].assume_init() }, 0.2);
        assert_eq!(unsafe { ov_out[2].assume_init() }, 1.0);

        // 3. plan_splits_v1 with MaybeUninit (short does not write out_rejoin_seam)
        let split_in = [0.0, 2.0, 4.0];
        let mut split_out = [MaybeUninit::<f64>::uninit(); 1];
        let mut split_len = MaybeUninit::<usize>::uninit();
        let mut rejoin_sentinel = 0xAAu8;
        let rc_split_short = unsafe {
            narwhal_pure_core_cut_policy_plan_splits_v1(
                0.0,
                TAU,
                1,
                1,
                split_in.as_ptr(),
                split_in.len(),
                split_out.as_mut_ptr().cast::<f64>(),
                1,
                split_len.as_mut_ptr(),
                &mut rejoin_sentinel,
            )
        };
        assert_eq!(rc_split_short, ERR_SHORT);
        assert_eq!(unsafe { split_len.assume_init() }, 2);
        assert_eq!(rejoin_sentinel, 0xAAu8);

        let mut split_ok = [MaybeUninit::<f64>::uninit(); 2];
        let mut rejoin_out = MaybeUninit::<u8>::uninit();
        let rc_split_ok = unsafe {
            narwhal_pure_core_cut_policy_plan_splits_v1(
                0.0,
                TAU,
                1,
                1,
                split_in.as_ptr(),
                split_in.len(),
                split_ok.as_mut_ptr().cast::<f64>(),
                2,
                split_len.as_mut_ptr(),
                rejoin_out.as_mut_ptr(),
            )
        };
        assert_eq!(rc_split_ok, OK);
        assert_eq!(unsafe { split_len.assume_init() }, 2);
        assert_eq!(unsafe { rejoin_out.assume_init() }, 0);
        assert_eq!(unsafe { split_ok[0].assume_init() }, 2.0);
        assert_eq!(unsafe { split_ok[1].assume_init() }, 4.0);

        // 4. trim_select_v1 with MaybeUninit
        let dists = [3.0, 0.25, 1.5];
        let mut drop_out = MaybeUninit::<usize>::uninit();
        let mut kept_out = [MaybeUninit::<usize>::uninit(); 2];
        let mut kept_len = MaybeUninit::<usize>::uninit();
        let rc_trim = unsafe {
            narwhal_pure_core_cut_policy_trim_select_v1(
                dists.as_ptr(),
                dists.len(),
                drop_out.as_mut_ptr(),
                kept_out.as_mut_ptr().cast::<usize>(),
                2,
                kept_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_trim, OK);
        assert_eq!(unsafe { drop_out.assume_init() }, 1);
        assert_eq!(unsafe { kept_len.assume_init() }, 2);
        assert_eq!(unsafe { kept_out[0].assume_init() }, 0);
        assert_eq!(unsafe { kept_out[1].assume_init() }, 2);
    }

    #[test]
    fn ffi_rejects_null_overlaps_and_invalid_inputs_without_writing() {
        let mut shared = [1.0, 2.0, 3.0];
        let mut out_len = 777usize;
        let mut rejoin = 0x55u8;
        let mut out_buf = [f64::from_bits(0xDEAD_BEEF_DEAD_BEEFu64); 3];

        unsafe {
            // Input/output overlap in plan_splits_v1
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    0.0,
                    10.0,
                    0,
                    1,
                    shared.as_ptr(),
                    3,
                    shared.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_ABI
            );
            // Output/output overlap in trim_select_v1
            let mut drop_idx = 999usize;
            let mut kept_buf = [888usize; 2];
            assert_eq!(
                narwhal_pure_core_cut_policy_trim_select_v1(
                    shared.as_ptr(),
                    3,
                    &mut drop_idx,
                    kept_buf.as_mut_ptr(),
                    2,
                    &raw mut drop_idx,
                ),
                ERR_ABI
            );
            assert_eq!(drop_idx, 999);
            assert_eq!(kept_buf, [888, 888]);

            // Null out_len
            assert_eq!(
                narwhal_pure_core_cut_policy_snap_ends_v1(
                    0.0,
                    10.0,
                    1e-6,
                    shared.as_ptr(),
                    3,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    out_buf.as_mut_ptr(),
                    3,
                    std::ptr::null_mut(),
                ),
                ERR_ABI
            );

            // Huge count rejected before dereference
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    0.0,
                    10.0,
                    0,
                    1,
                    std::ptr::null(),
                    MAX_CUT_PARAMS + 1,
                    out_buf.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_ABI
            );

            // Semantic invalid domain leaves outputs untouched
            assert_eq!(
                narwhal_pure_core_cut_policy_plan_splits_v1(
                    10.0,
                    10.0,
                    0,
                    1,
                    shared.as_ptr(),
                    3,
                    out_buf.as_mut_ptr(),
                    3,
                    &mut out_len,
                    &mut rejoin,
                ),
                ERR_INPUT
            );
        }
        assert_eq!(out_len, 777);
        assert_eq!(rejoin, 0x55u8);
        assert_eq!(out_buf[0].to_bits(), 0xDEAD_BEEF_DEAD_BEEFu64);
    }

    fn arc_semicircle_record() -> Vec<u8> {
        // `ArcCurve.CreateFromArc(Arc((0,0,0), (1,1,0), (2,0,0))).Encode()`, rhino3dm 8.35.0.
        let hex = "fa7f02003101000000000000fbff020014000000000000002abe33cfb409d411bffb0010830122f0961cce81fcff0200f90000000000000010000000000000f03f00000000000000000000000000000080000000000000f0bf000000000000000000000000000000000000000000000000000000000000f03f000000000000000000000000000000000000000000000000000000000000f0bf00000000000000000000000000000000000000000000f0bf0000000000000080000000000000f03f000000000000000000000000000000000000000000000000ffffffffffffef3f000000000000f03f00000000000000000000000000000040075c143326a6a13c00000000000000000000000000000000182d4454fb2109400000000000000000182d4454fb21094003000000a34137b9ff7f02800000000000000000";
        (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    fn call_extend_abi(
        target_rec: &[u8],
        cutter_rec: &[u8],
        extend: u8,
        tol: f64,
        max_depth: usize,
        out: &mut [f64],
    ) -> (i32, usize, u8) {
        let mut count = 99usize;
        let mut extended = 0x55u8;
        let cap = out.len() / 5;
        let code = unsafe {
            narwhal_pure_core_trim_extend_line_cutter_v1(
                target_rec.as_ptr(),
                target_rec.len(),
                cutter_rec.as_ptr(),
                cutter_rec.len(),
                extend,
                tol,
                max_depth,
                out.as_mut_ptr(),
                cap,
                &mut count,
                &mut extended,
            )
        };
        (code, count, extended)
    }

    #[test]
    fn issue_455_extend_cutting_lines_acceptance_and_types() {
        use crate::nurbs_record::{line_record, nurbs_record, polycurve_record};

        let target = line_record(&[-5.0, 5.0, 0.0, 5.0, 5.0, 0.0], (0.0, 1.0));
        let cutter_line = line_record(&[0.0, -1.0, 0.0, 0.0, 1.0, 0.0], (0.0, 1.0));
        let cutter_nurbs_line = nurbs_record(2, &[0.0, 1.0], &[[0.0, -1.0, 0.0], [0.0, 1.0, 0.0]]);
        let cutter_poly2 =
            curvex::polyline_record(&[[0.0, -1.0, 0.0], [0.0, 1.0, 0.0]], &[0.0, 1.0]);
        let cutter_polycurve1 = polycurve_record(&[0.0, 1.0], std::slice::from_ref(&cutter_line));

        let mut out = [0.0f64; 20];

        // ExtendCuttingLines=No: no intersection, unchanged.
        let (code_no, cnt_no, ext_no) =
            call_extend_abi(&target, &cutter_line, 0, 1e-6, 40, &mut out);
        assert_eq!((code_no, cnt_no, ext_no), (OK, 0, 0));

        // ExtendCuttingLines=Yes across LineCurve, degree-1 NURBS, 2-pt Polyline, 1-seg PolyCurve.
        for (label, cutter_rec) in [
            ("LineCurve", &cutter_line),
            ("degree-1 NurbsCurve", &cutter_nurbs_line),
            ("2-pt PolylineCurve", &cutter_poly2),
            ("1-seg PolyCurve", &cutter_polycurve1),
        ] {
            let (code, cnt, ext) = call_extend_abi(&target, cutter_rec, 1, 1e-6, 40, &mut out);
            assert_eq!((code, cnt, ext), (OK, 1, 1), "{label}");
            assert!((out[0] - 0.0).abs() <= 1e-12, "{label}: x={}", out[0]);
            assert!((out[1] - 5.0).abs() <= 1e-12, "{label}: y={}", out[1]);
            assert!((out[2] - 0.0).abs() <= 1e-12, "{label}: z={}", out[2]);
            assert!((out[3] - 0.5).abs() <= 1e-12, "{label}: t_a={}", out[3]);
            // Verify Trim selection at pick (3, 5, 0) removes x > 0 and keeps (-5,5,0)->(0,5,0).
            let plan = plan_splits(0.0, 1.0, false, true, &[out[3]]).expect("plan");
            assert_eq!(plan.interior_cuts.len(), 1);
            let cut_t = plan.interior_cuts[0];
            // Distances from pick (3, 5, 0) to left piece [-5, 0] (dist 3.0) and right piece [0, 5] (dist 0.0).
            let sel = trim_select(&[3.0, 0.0]).expect("trim_select");
            assert_eq!(sel.drop_index, 1);
            assert_eq!(sel.kept_indices, vec![0]);
            let kept_end_x = -5.0 + cut_t * 10.0;
            assert!((kept_end_x - 0.0).abs() <= 1e-12);
        }
    }

    #[test]
    fn issue_455_non_line_cutters_are_not_extended() {
        use crate::nurbs_record::{line_record, nurbs_record, polycurve_record};

        let arc = arc_semicircle_record();
        // Target at y = -0.5: only a full circle (extending the upper arc) would cross y = -0.5.
        let target_below = line_record(&[-5.0, -0.5, 0.0, 5.0, -0.5, 0.0], (0.0, 1.0));
        let mut out = [0.0f64; 20];
        let (code, cnt, ext) = call_extend_abi(&target_below, &arc, 1, 1e-6, 40, &mut out);
        assert_eq!((code, cnt, ext), (OK, 0, 0));

        // Target at y = 0.5 crosses the upper semicircle directly (unextended hits still work).
        let target_cross = line_record(&[-5.0, 0.5, 0.0, 5.0, 0.5, 0.0], (0.0, 1.0));
        let (code_c, cnt_c, ext_c) = call_extend_abi(&target_cross, &arc, 1, 1e-6, 40, &mut out);
        assert_eq!((code_c, cnt_c, ext_c), (OK, 2, 0));

        // Curved cubic NURBS cutter is not extended.
        let curved_nurbs = nurbs_record(
            4,
            &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            &[
                [0.0, -2.0, 0.0],
                [0.5, -1.0, 0.0],
                [-0.5, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
        );
        let target_top = line_record(&[-5.0, 5.0, 0.0, 5.0, 5.0, 0.0], (0.0, 1.0));
        let (code_n, cnt_n, ext_n) =
            call_extend_abi(&target_top, &curved_nurbs, 1, 1e-6, 40, &mut out);
        assert_eq!((code_n, cnt_n, ext_n), (OK, 0, 0));

        // Multi-segment polyline cutter is not extended.
        let multi_poly = curvex::polyline_record(
            &[[0.0, -2.0, 0.0], [0.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            &[0.0, 1.0, 2.0],
        );
        let (code_p, cnt_p, ext_p) =
            call_extend_abi(&target_top, &multi_poly, 1, 1e-6, 40, &mut out);
        assert_eq!((code_p, cnt_p, ext_p), (OK, 0, 0));

        // Multi-segment PolyCurve cutter is not extended.
        let seg1 = line_record(&[0.0, -2.0, 0.0, 0.0, 0.0, 0.0], (0.0, 1.0));
        let seg2 = line_record(&[0.0, 0.0, 0.0, 1.0, 1.0, 0.0], (0.0, 1.0));
        let multi_pc = polycurve_record(&[0.0, 1.0, 2.0], &[seg1, seg2]);
        let (code_pc, cnt_pc, ext_pc) =
            call_extend_abi(&target_top, &multi_pc, 1, 1e-6, 40, &mut out);
        assert_eq!((code_pc, cnt_pc, ext_pc), (OK, 0, 0));
    }

    #[test]
    fn issue_455_arc_nurbs_targets_parallel_skew_and_degenerate() {
        use crate::nurbs_record::{line_record, nurbs_record};

        // Line cutter extended against an ArcCurve target: hits apex (1, 1, 0).
        let arc = arc_semicircle_record();
        let cutter = line_record(&[1.0, -5.0, 0.0, 1.0, -2.0, 0.0], (0.0, 1.0));
        let mut out = [0.0f64; 20];
        let (code_a, cnt_a, ext_a) = call_extend_abi(&arc, &cutter, 1, 1e-6, 40, &mut out);
        assert_eq!((code_a, cnt_a, ext_a), (OK, 1, 1));
        assert!((out[0] - 1.0).abs() <= 1e-12);
        assert!((out[1] - 1.0).abs() <= 1e-12);
        assert!((out[2] - 0.0).abs() <= 1e-12);

        // Line cutter extended against a curved cubic NURBS target: crosses at x = 0, y = 4.75.
        let cubic = nurbs_record(
            4,
            &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            &[
                [-4.0, 4.0, 0.0],
                [-1.0, 5.0, 0.0],
                [1.0, 5.0, 0.0],
                [4.0, 4.0, 0.0],
            ],
        );
        let vertical = line_record(&[0.0, -2.0, 0.0, 0.0, 0.0, 0.0], (0.0, 1.0));
        let (code_c, cnt_c, ext_c) = call_extend_abi(&cubic, &vertical, 1, 1e-6, 40, &mut out);
        assert_eq!((code_c, cnt_c, ext_c), (OK, 1, 1));
        assert!((out[0] - 0.0).abs() <= 1e-12);
        assert!((out[1] - 4.75).abs() <= 1e-12);

        // Parallel non-intersecting lines -> 0 hits.
        let target_h = line_record(&[-5.0, 5.0, 0.0, 5.0, 5.0, 0.0], (0.0, 1.0));
        let parallel = line_record(&[0.0, 0.0, 0.0, 5.0, 0.0, 0.0], (0.0, 1.0));
        let (code_par, cnt_par, ext_par) =
            call_extend_abi(&target_h, &parallel, 1, 1e-6, 40, &mut out);
        assert_eq!((code_par, cnt_par, ext_par), (OK, 0, 1));

        // Skew 3D non-intersecting lines -> 0 hits.
        let skew = line_record(&[0.0, -1.0, 1.0, 0.0, 1.0, 1.0], (0.0, 1.0));
        let (code_sk, cnt_sk, ext_sk) = call_extend_abi(&target_h, &skew, 1, 1e-6, 40, &mut out);
        assert_eq!((code_sk, cnt_sk, ext_sk), (OK, 0, 1));

        // Degenerate zero-length cutters (LineCurve and 2-CV NURBS and 2-pt Polyline) -> ERR_INPUT.
        let degen_line = line_record(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0], (0.0, 1.0));
        let degen_nurbs = nurbs_record(2, &[0.0, 1.0], &[[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]);
        let degen_poly = curvex::polyline_record(&[[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]], &[0.0, 1.0]);
        for degen in [&degen_line, &degen_nurbs, &degen_poly] {
            let mut count = 77usize;
            let mut ext = 0x55u8;
            let mut buf = [f64::from_bits(0xDEAD_BEEF_DEAD_BEEF); 5];
            let code = unsafe {
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target_h.as_ptr(),
                    target_h.len(),
                    degen.as_ptr(),
                    degen.len(),
                    1,
                    1e-6,
                    40,
                    buf.as_mut_ptr(),
                    1,
                    &mut count,
                    &mut ext,
                )
            };
            assert_eq!(code, ERR_INPUT);
            assert_eq!(count, 77);
            assert_eq!(ext, 0x55u8);
            assert_eq!(buf[0].to_bits(), 0xDEAD_BEEF_DEAD_BEEF);
        }
    }

    #[test]
    fn issue_455_extend_ffi_short_capacity_and_error_isolation() {
        use crate::nurbs_record::line_record;

        let arc = arc_semicircle_record();
        let target = line_record(&[-5.0, 0.5, 0.0, 5.0, 0.5, 0.0], (0.0, 1.0));
        let mut out_short = [f64::from_bits(0xCAFE_BABE_CAFE_BABE); 5];
        let (code_s, cnt_s, ext_s) = call_extend_abi(&target, &arc, 1, 1e-6, 40, &mut out_short);
        assert_eq!((code_s, cnt_s, ext_s), (ERR_SHORT, 2, 0));
        assert_eq!(out_short[0].to_bits(), 0xCAFE_BABE_CAFE_BABE);

        // Invalid extend flag, NaN tol, depth > MAX_DEPTH, null pointers, buffer overlap -> no writes.
        let cutter = line_record(&[0.0, -1.0, 0.0, 0.0, 1.0, 0.0], (0.0, 1.0));
        let mut count = 88usize;
        let mut ext = 0x33u8;
        let mut buf = [f64::from_bits(0x1234_5678_9ABC_DEF0); 10];
        unsafe {
            assert_eq!(
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target.as_ptr(),
                    target.len(),
                    cutter.as_ptr(),
                    cutter.len(),
                    2,
                    1e-6,
                    40,
                    buf.as_mut_ptr(),
                    2,
                    &mut count,
                    &mut ext,
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target.as_ptr(),
                    target.len(),
                    cutter.as_ptr(),
                    cutter.len(),
                    1,
                    f64::NAN,
                    40,
                    buf.as_mut_ptr(),
                    2,
                    &mut count,
                    &mut ext,
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target.as_ptr(),
                    target.len(),
                    cutter.as_ptr(),
                    cutter.len(),
                    1,
                    1e-6,
                    curvex::MAX_DEPTH + 1,
                    buf.as_mut_ptr(),
                    2,
                    &mut count,
                    &mut ext,
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target.as_ptr(),
                    target.len(),
                    cutter.as_ptr(),
                    cutter.len(),
                    1,
                    1e-6,
                    40,
                    buf.as_mut_ptr(),
                    2,
                    std::ptr::null_mut(),
                    &mut ext,
                ),
                ERR_ABI
            );
            // Output alias between out_count and out_cutter_extended -> ERR_ABI
            assert_eq!(
                narwhal_pure_core_trim_extend_line_cutter_v1(
                    target.as_ptr(),
                    target.len(),
                    cutter.as_ptr(),
                    cutter.len(),
                    1,
                    1e-6,
                    40,
                    buf.as_mut_ptr(),
                    2,
                    &mut count,
                    (&raw mut count).cast::<u8>(),
                ),
                ERR_ABI
            );
        }
        assert_eq!(count, 88);
        assert_eq!(ext, 0x33u8);
        assert_eq!(buf[0].to_bits(), 0x1234_5678_9ABC_DEF0);
    }

    #[test]
    fn issue_455_far_cutter_and_collinear_overlap_departure_filtering() {
        use crate::nurbs_record::line_record;

        // Large-coordinate cutter far from origin still intersects target at (0, 5, 0).
        let target = line_record(&[-5.0, 5.0, 0.0, 5.0, 5.0, 0.0], (0.0, 1.0));
        let far_cutter = line_record(&[0.0, 1e18, 0.0, 0.0, 2e18, 0.0], (0.0, 1.0));
        let mut out = [0.0f64; 20];
        let (code, cnt, ext) = call_extend_abi(&target, &far_cutter, 1, 1e-6, 40, &mut out);
        assert_eq!((code, cnt, ext), (OK, 1, 1));
        assert!((out[0] - 0.0).abs() <= 1e-12);
        assert!((out[1] - 5.0).abs() <= 1e-12);

        // Polyline with two collinear horizontal segments overlapping an extended cutter:
        // only departure cuts at t = 1.0 and t = 3.0 are emitted, not interior break t = 2.0.
        let u_shape = curvex::polyline_record(
            &[
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 1.0, 0.0],
            ],
            &[0.0, 1.0, 2.0, 3.0, 4.0],
        );
        let overlap_cutter = line_record(&[-1.0, 0.0, 0.0, 3.0, 0.0, 0.0], (0.0, 1.0));
        let (code_o, cnt_o, ext_o) =
            call_extend_abi(&u_shape, &overlap_cutter, 1, 1e-6, 40, &mut out);
        assert_eq!((code_o, cnt_o, ext_o), (OK, 2, 1));
        assert!((out[3] - 1.0).abs() <= 1e-12, "t0={}", out[3]);
        assert!((out[8] - 3.0).abs() <= 1e-12, "t1={}", out[8]);
    }

    #[test]
    fn issue_455_nurbs_view_extend_and_uninit_ffi() {
        use crate::nurbs_record::line_record;
        use std::mem::MaybeUninit;

        let target_cvs = [-5.0, 5.0, 0.0, 1.0, 5.0, 5.0, 0.0, 1.0];
        let target_view = curvex::NurbsView {
            order: 2,
            knots: &[0.0, 10.0],
            cvs: &target_cvs,
            rational: false,
        };
        // Non-rational 2-CV line cutter extends to hit (0, 5, 0) at t_a = 5.0.
        let cutter_cvs = [0.0, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
        let cutter_view = curvex::NurbsView {
            order: 2,
            knots: &[0.0, 2.0],
            cvs: &cutter_cvs,
            rational: false,
        };
        let (hits_off, ext_off) =
            extend_line_cutter_nurbs_hits(target_view, cutter_view, false, 1e-6, 40)
                .expect("valid views");
        assert!((hits_off.len(), ext_off) == (0, false));

        let (hits_on, ext_on) =
            extend_line_cutter_nurbs_hits(target_view, cutter_view, true, 1e-6, 40)
                .expect("valid views");
        assert!(ext_on);
        assert_eq!(hits_on.len(), 1);
        assert!((hits_on[0].point[0] - 0.0).abs() <= 1e-12);
        assert!((hits_on[0].point[1] - 5.0).abs() <= 1e-12);
        assert!((hits_on[0].t_a - 5.0).abs() <= 1e-12);

        // Multi-segment polyline (order=2, 3 CVs) is non-line and not extended.
        let poly_cvs = [0.0, -2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0];
        let poly_view = curvex::NurbsView {
            order: 2,
            knots: &[0.0, 2.0, 3.0],
            cvs: &poly_cvs,
            rational: false,
        };
        let (hits_poly, ext_poly) =
            extend_line_cutter_nurbs_hits(target_view, poly_view, true, 1e-6, 40)
                .expect("valid poly view");
        assert!((hits_poly.len(), ext_poly) == (0, false));

        // Degenerate zero-length line returns InvalidInput.
        let degen_cvs = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let degen_view = curvex::NurbsView {
            order: 2,
            knots: &[0.0, 1.0],
            cvs: &degen_cvs,
            rational: false,
        };
        assert_eq!(
            extend_line_cutter_nurbs_hits(target_view, degen_view, true, 1e-6, 40),
            Err(CutPolicyError::InvalidInput)
        );

        // MaybeUninit caller buffer test for narwhal_pure_core_trim_extend_line_cutter_v1.
        let target_rec = line_record(&[-5.0, 5.0, 0.0, 5.0, 5.0, 0.0], (0.0, 1.0));
        let cutter_rec = line_record(&[0.0, -1.0, 0.0, 0.0, 1.0, 0.0], (0.0, 1.0));
        let mut uninit_hits: [MaybeUninit<f64>; 5] = [MaybeUninit::uninit(); 5];
        let mut count = MaybeUninit::<usize>::uninit();
        let mut ext = MaybeUninit::<u8>::uninit();
        let code = unsafe {
            narwhal_pure_core_trim_extend_line_cutter_v1(
                target_rec.as_ptr(),
                target_rec.len(),
                cutter_rec.as_ptr(),
                cutter_rec.len(),
                1,
                1e-6,
                40,
                uninit_hits.as_mut_ptr().cast::<f64>(),
                1,
                count.as_mut_ptr(),
                ext.as_mut_ptr(),
            )
        };
        assert_eq!(code, OK);
        let (count_val, ext_val) = unsafe { (count.assume_init(), ext.assume_init()) };
        assert_eq!((count_val, ext_val), (1, 1));
        let vals = unsafe {
            [
                uninit_hits[0].assume_init(),
                uninit_hits[1].assume_init(),
                uninit_hits[2].assume_init(),
                uninit_hits[3].assume_init(),
            ]
        };
        assert!((vals[0] - 0.0).abs() <= 1e-12);
        assert!((vals[1] - 5.0).abs() <= 1e-12);
        assert!((vals[2] - 0.0).abs() <= 1e-12);
        assert!((vals[3] - 0.5).abs() <= 1e-12);
    }
}
