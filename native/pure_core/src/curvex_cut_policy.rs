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
//! * nearest-piece selection for Trim (`trim_select`),
//! * which samples of one curve can lie on another, and the stretch of them that makes an
//!   overlap rather than a touch (`overlap_candidates`, `overlap_run`; Issue #306).

use crate::{checked_slice, curvex, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_INPUT: i32 = -2;

pub const DEFAULT_OVERLAP_SAMPLES: usize = 120;
pub const MAX_CUT_PARAMS: usize = 262_144;
/// Consecutive samples that must lie on the other curve before it is an overlap: a crossing
/// or a tangency touches it at one isolated parameter.
pub const OVERLAP_MIN_RUN: usize = 3;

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

/// Indices of the `points` that can lie within `tol` of a curve whose bounding box is
/// `lo`..`hi`.
///
/// The box contains the whole curve, so a point more than `tol` outside it along any axis is
/// more than `tol` from the curve and needs no closest-point search. A point exactly `tol`
/// outside is kept, and so is one that cannot be compared (NaN): the search answers those.
#[must_use]
pub fn overlap_candidates(points: &[[f64; 3]], lo: [f64; 3], hi: [f64; 3], tol: f64) -> Vec<usize> {
    let beyond = |p: &[f64; 3]| (0..3).any(|k| p[k] < lo[k] - tol || p[k] > hi[k] + tol);
    (0..points.len()).filter(|&i| !beyond(&points[i])).collect()
}

/// The parameters where one curve starts and stops lying on another, or `None` when it only
/// touches it.
///
/// The curve on `t0`..`t1` was sampled at `samples + 1` even steps. `near` holds ascending
/// sample indices and `distances` how far each is from the other curve; every other sample
/// is off it. The longest run of consecutive samples within `tol` wins, the first of equals,
/// and it must hold [`OVERLAP_MIN_RUN`] samples. Both ends are sample parameters, so each is
/// within one step of the true end.
pub fn overlap_run(
    t0: f64,
    t1: f64,
    tol: f64,
    samples: usize,
    near: &[usize],
    distances: &[f64],
) -> Result<Option<(f64, f64)>, CutPolicyError> {
    if samples == 0
        || near.len() != distances.len()
        || near.windows(2).any(|w| w[0] >= w[1])
        || near.last().is_some_and(|&i| i > samples)
    {
        return Err(CutPolicyError::InvalidInput);
    }
    let (mut best, mut current) = ((0, 0), (0, 0)); // (first sample, length)
    for (&i, _) in near.iter().zip(distances).filter(|(_, &d)| d <= tol) {
        current = if current.1 > 0 && current.0 + current.1 == i {
            (current.0, current.1 + 1)
        } else {
            (i, 1)
        };
        if current.1 > best.1 {
            best = current;
        }
    }
    let at = |i: usize| t0 + (t1 - t0) * i as f64 / samples as f64;
    Ok((best.1 >= OVERLAP_MIN_RUN).then(|| (at(best.0), at(best.0 + best.1 - 1))))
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

/// Write the indices of the points that can lie on a curve, given its bounding box
/// (`min` then `max`), across the C ABI. See [`overlap_candidates`].
///
/// # Safety
/// `points` must be readable for `3 * count` values and `bbox` for 6; `out_indices` must be
/// writable for `count` values and `out_len` for one. The outputs must be disjoint from the
/// inputs and from each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_overlap_candidates_v1(
    points: *const f64,
    count: usize,
    bbox: *const f64,
    tol: f64,
    out_indices: *mut usize,
    out_len: *mut usize,
) -> i32 {
    if count > MAX_CUT_PARAMS
        || !raw_span_is_valid(points, 3 * count)
        || !raw_span_is_valid(bbox, 6)
        || !raw_span_is_valid(out_indices.cast_const(), count)
        || !raw_span_is_valid(out_len.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(points_span), Some(box_span), Some(out_span), Some(len_span)) = (
        byte_span(points, 3 * count),
        byte_span(bbox, 6),
        byte_span(out_indices.cast_const(), count),
        byte_span(out_len.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };
    if has_buffer_overlap(&[points_span, box_span], &[out_span, len_span]) {
        return ERR_ABI;
    }
    let (Some(flat), Some(b)) = (unsafe { checked_slice(points, 3 * count) }, unsafe {
        checked_slice(bbox, 6)
    }) else {
        return ERR_ABI;
    };
    let points: Vec<[f64; 3]> = flat.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    let near = overlap_candidates(&points, [b[0], b[1], b[2]], [b[3], b[4], b[5]], tol);
    unsafe {
        if !near.is_empty() {
            ptr::copy_nonoverlapping(near.as_ptr(), out_indices, near.len());
        }
        ptr::write(out_len, near.len());
    }
    OK
}

/// Write the overlap's start and end parameters, or only `out_found = 0`, across the C ABI.
/// See [`overlap_run`].
///
/// # Safety
/// `near` and `distances` must be readable for `count` values; `out_ends` must be writable
/// for two values and `out_found` for one. The outputs must be disjoint from the inputs and
/// from each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_cut_policy_overlap_run_v1(
    t0: f64,
    t1: f64,
    tol: f64,
    samples: usize,
    near: *const usize,
    distances: *const f64,
    count: usize,
    out_ends: *mut f64,
    out_found: *mut u8,
) -> i32 {
    if count > MAX_CUT_PARAMS
        || !raw_span_is_valid(near, count)
        || !raw_span_is_valid(distances, count)
        || !raw_span_is_valid(out_ends.cast_const(), 2)
        || !raw_span_is_valid(out_found.cast_const(), 1)
    {
        return ERR_ABI;
    }
    let (Some(near_span), Some(dist_span), Some(ends_span), Some(found_span)) = (
        byte_span(near, count),
        byte_span(distances, count),
        byte_span(out_ends.cast_const(), 2),
        byte_span(out_found.cast_const(), 1),
    ) else {
        return ERR_ABI;
    };
    if has_buffer_overlap(&[near_span, dist_span], &[ends_span, found_span]) {
        return ERR_ABI;
    }
    let (Some(near), Some(distances)) = (unsafe { checked_slice(near, count) }, unsafe {
        checked_slice(distances, count)
    }) else {
        return ERR_ABI;
    };
    let run = match overlap_run(t0, t1, tol, samples, near, distances) {
        Ok(run) => run,
        Err(err) => return err.code(),
    };
    unsafe {
        if let Some((start, end)) = run {
            ptr::write(out_ends, start);
            ptr::write(out_ends.add(1), end);
        }
        ptr::write(out_found, u8::from(run.is_some()));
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

    // Expected values below are worked out by hand from the rule, not taken from any output.

    #[test]
    fn overlap_candidates_keep_points_up_to_the_tolerance_outside_the_box() {
        let (lo, hi) = ([0.0; 3], [1.0; 3]);
        // tol = 1/8 and both limits, -1/8 and 9/8, are exact doubles.
        for axis in 0..3 {
            for (limit, outside) in [
                (-0.125, (-0.125f64).next_down()),
                (1.125, 1.125f64.next_up()),
            ] {
                let mut at = [0.5; 3];
                at[axis] = limit;
                let mut past = at;
                past[axis] = outside;
                assert_eq!(overlap_candidates(&[past, at, past], lo, hi, 0.125), [1]);
            }
        }
        // A curve that lies in the plane z = 0 has a flat box. A second curve that touches it
        // from 1e-7 above is inside a 1e-6 tolerance and must still be searched.
        let flat = [1.0, 1.0, 0.0];
        assert_eq!(overlap_candidates(&[[0.5, 0.5, 1e-7]], lo, flat, 1e-6), [0]);
        assert!(overlap_candidates(&[[0.5, 0.5, 1e-7]], lo, flat, 0.0).is_empty());
        assert_eq!(overlap_candidates(&[[f64::NAN; 3]], lo, hi, 0.125), [0]);
        assert!(overlap_candidates(&[], lo, hi, 0.125).is_empty());
    }

    #[test]
    fn overlap_run_needs_three_samples_in_a_row_on_the_curve() {
        // The domain 2..12 in 10 steps puts sample i at 2 + i.
        let run = |near: &[usize], d: &[f64]| overlap_run(2.0, 12.0, 0.5, 10, near, d).unwrap();
        assert_eq!(run(&[4, 5, 6], &[0.0; 3]), Some((6.0, 8.0)));
        assert_eq!(run(&[4, 5], &[0.0; 2]), None); // a touch
        assert_eq!(run(&[1, 2, 4, 5], &[0.0; 4]), None); // sample 3 is off the curve
        assert_eq!(run(&[], &[]), None);
        // On the curve at exactly the tolerance, off it one step beyond, and off it when the
        // distance is not a number.
        assert_eq!(run(&[4, 5, 6], &[0.5; 3]), Some((6.0, 8.0)));
        assert_eq!(run(&[4, 5, 6], &[0.0, 0.5f64.next_up(), 0.0]), None);
        assert_eq!(run(&[4, 5, 6], &[0.0, f64::NAN, 0.0]), None);
        // Both curve ends count, and a curve on the other all along gives its whole domain.
        let all: Vec<usize> = (0..=10).collect();
        assert_eq!(run(&all, &[0.0; 11]), Some((2.0, 12.0)));
    }

    #[test]
    fn overlap_run_takes_the_longest_run_and_the_first_of_equals() {
        let run =
            |near: &[usize]| overlap_run(0.0, 10.0, 0.5, 10, near, &vec![0.0; near.len()]).unwrap();
        assert_eq!(run(&[0, 1, 2, 5, 6, 7, 8]), Some((5.0, 8.0)));
        assert_eq!(run(&[0, 1, 2, 3, 6, 7, 8]), Some((0.0, 3.0)));
        assert_eq!(run(&[1, 2, 3, 6, 7, 8]), Some((1.0, 3.0)));
    }

    #[test]
    fn overlap_run_refuses_samples_that_are_not_ascending_or_in_range() {
        for (samples, near, d) in [
            (0, &[][..], &[][..]),
            (10, &[1, 2], &[0.0]),
            (10, &[2, 1], &[0.0; 2]),
            (10, &[2, 2], &[0.0; 2]),
            (10, &[11], &[0.0]),
        ] {
            let got = overlap_run(0.0, 1.0, 0.5, samples, near, d);
            assert_eq!(got, Err(CutPolicyError::InvalidInput), "{samples} {near:?}");
        }
    }

    #[test]
    fn overlap_exports_answer_and_leave_outputs_alone_when_refused() {
        let points = [0.5, 0.5, 0.5, 9.0, 0.5, 0.5, 1.0, 1.0, 1.0];
        let bbox = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let (mut indices, mut len) = ([77usize; 3], 77usize);
        let candidates = |points: *const f64, count, indices: *mut usize, len: *mut usize| unsafe {
            narwhal_pure_core_cut_policy_overlap_candidates_v1(
                points,
                count,
                bbox.as_ptr(),
                0.0,
                indices,
                len,
            )
        };
        let null = ptr::null();
        assert_eq!(candidates(null, 3, indices.as_mut_ptr(), &mut len), ERR_ABI);
        let too_many = MAX_CUT_PARAMS + 1;
        let refused = candidates(points.as_ptr(), too_many, indices.as_mut_ptr(), &mut len);
        assert_eq!((refused, indices, len), (ERR_ABI, [77; 3], 77));
        let first = indices.as_mut_ptr();
        assert_eq!(candidates(points.as_ptr(), 3, first, first), ERR_ABI);
        assert_eq!(candidates(points.as_ptr(), 3, first, &mut len), OK);
        assert_eq!((indices, len), ([0, 2, 77], 2));

        let (mut ends, mut found) = ([77.0; 2], 77u8);
        let run = |near: &[usize], ends: *mut f64, found: *mut u8| unsafe {
            let zeros = [0.0; 4];
            narwhal_pure_core_cut_policy_overlap_run_v1(
                2.0,
                12.0,
                0.5,
                10,
                near.as_ptr(),
                zeros.as_ptr(),
                near.len(),
                ends,
                found,
            )
        };
        assert_eq!(run(&[4, 3], ends.as_mut_ptr(), &mut found), ERR_INPUT);
        assert_eq!(run(&[4], ptr::null_mut(), &mut found), ERR_ABI);
        assert_eq!((ends, found), ([77.0; 2], 77));
        assert_eq!(run(&[4, 5], ends.as_mut_ptr(), &mut found), OK);
        assert_eq!((ends, found), ([77.0; 2], 0));
        assert_eq!(run(&[4, 5, 6], ends.as_mut_ptr(), &mut found), OK);
        assert_eq!((ends, found), ([6.0, 8.0], 1));
    }

    fn line_shape(from: [f64; 3], to: [f64; 3]) -> curvex::Shape {
        curvex::Shape::Line(curvex::Line {
            from,
            to,
            t0: 0.0,
            t1: 1.0,
        })
    }

    fn nurbs_shape(order: usize, knots: &[f64], points: &[[f64; 3]]) -> curvex::Shape {
        let cvs: Vec<f64> = points
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        curvex::shape_from_view(curvex::NurbsView {
            order,
            knots,
            cvs: &cvs,
            rational: false,
        })
        .expect("valid NURBS test shape")
    }

    fn arc_semicircle_shape() -> curvex::Shape {
        // Semicircle from (0, 0, 0) through (1, 1, 0) to (2, 0, 0).
        curvex::Shape::Arc(Box::new(crate::nearest_record::Arc {
            origin: [1.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
            equation: [0.0, 0.0, 1.0, 0.0],
            radius: 1.0,
            angle: (0.0, std::f64::consts::PI),
            t: (0.0, std::f64::consts::PI),
        }))
    }

    #[test]
    fn issue_455_extend_cutting_lines_acceptance_and_types() {
        let target = line_shape([-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
        let cutter_line = line_shape([0.0, -1.0, 0.0], [0.0, 1.0, 0.0]);
        let cutter_nurbs_line = nurbs_shape(2, &[0.0, 1.0], &[[0.0, -1.0, 0.0], [0.0, 1.0, 0.0]]);
        let cutter_poly2 = curvex::Shape::Polyline(curvex::Polyline {
            points: vec![[0.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
            t: vec![0.0, 1.0],
        });
        let cutter_polycurve1 = curvex::Shape::Poly(curvex::Poly {
            t: vec![0.0, 1.0],
            segments: vec![cutter_line.clone()],
        });

        // ExtendCuttingLines=No: no intersection, unchanged.
        let (hits_no, ext_no) =
            extend_line_cutter_hits(&target, &cutter_line, false, 1e-6, 40).expect("valid");
        assert!(hits_no.is_empty());
        assert!(!ext_no);

        // ExtendCuttingLines=Yes across LineCurve, degree-1 NURBS, 2-pt Polyline, 1-seg PolyCurve.
        for (label, cutter_shape) in [
            ("LineCurve", &cutter_line),
            ("degree-1 NurbsCurve", &cutter_nurbs_line),
            ("2-pt PolylineCurve", &cutter_poly2),
            ("1-seg PolyCurve", &cutter_polycurve1),
        ] {
            let (hits, ext) =
                extend_line_cutter_hits(&target, cutter_shape, true, 1e-6, 40).expect(label);
            assert!(ext, "{label}");
            assert_eq!(hits.len(), 1, "{label}");
            assert!(
                (hits[0].point[0] - 0.0).abs() <= 1e-12,
                "{label}: {:?}",
                hits[0]
            );
            assert!(
                (hits[0].point[1] - 5.0).abs() <= 1e-12,
                "{label}: {:?}",
                hits[0]
            );
            assert!(
                (hits[0].point[2] - 0.0).abs() <= 1e-12,
                "{label}: {:?}",
                hits[0]
            );
            assert!((hits[0].t_a - 0.5).abs() <= 1e-12, "{label}: {:?}", hits[0]);
            // Verify Trim selection at pick (3, 5, 0) removes x > 0 and keeps (-5,5,0)->(0,5,0).
            let plan = plan_splits(0.0, 1.0, false, true, &[hits[0].t_a]).expect("plan");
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
        let arc = arc_semicircle_shape();
        // Target at y = -0.5: only a full circle (extending the upper arc) would cross y = -0.5.
        let target_below = line_shape([-5.0, -0.5, 0.0], [5.0, -0.5, 0.0]);
        let (hits_b, ext_b) =
            extend_line_cutter_hits(&target_below, &arc, true, 1e-6, 40).expect("arc below");
        assert!(hits_b.is_empty());
        assert!(!ext_b);

        // Target at y = 0.5 crosses the upper semicircle directly (unextended hits still work).
        let target_cross = line_shape([-5.0, 0.5, 0.0], [5.0, 0.5, 0.0]);
        let (hits_c, ext_c) =
            extend_line_cutter_hits(&target_cross, &arc, true, 1e-6, 40).expect("arc cross");
        assert_eq!(hits_c.len(), 2);
        assert!(!ext_c);

        // Curved cubic NURBS cutter is not extended.
        let curved_nurbs = nurbs_shape(
            4,
            &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            &[
                [0.0, -2.0, 0.0],
                [0.5, -1.0, 0.0],
                [-0.5, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
        );
        let target_top = line_shape([-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
        let (hits_n, ext_n) = extend_line_cutter_hits(&target_top, &curved_nurbs, true, 1e-6, 40)
            .expect("curved nurbs");
        assert!(hits_n.is_empty());
        assert!(!ext_n);

        // Multi-segment polyline cutter is not extended.
        let multi_poly = curvex::Shape::Polyline(curvex::Polyline {
            points: vec![[0.0, -2.0, 0.0], [0.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            t: vec![0.0, 1.0, 2.0],
        });
        let (hits_p, ext_p) =
            extend_line_cutter_hits(&target_top, &multi_poly, true, 1e-6, 40).expect("multi poly");
        assert!(hits_p.is_empty());
        assert!(!ext_p);

        // Multi-segment PolyCurve cutter is not extended.
        let seg1 = line_shape([0.0, -2.0, 0.0], [0.0, 0.0, 0.0]);
        let seg2 = line_shape([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]);
        let multi_pc = curvex::Shape::Poly(curvex::Poly {
            t: vec![0.0, 1.0, 2.0],
            segments: vec![seg1, seg2],
        });
        let (hits_pc, ext_pc) = extend_line_cutter_hits(&target_top, &multi_pc, true, 1e-6, 40)
            .expect("multi polycurve");
        assert!(hits_pc.is_empty());
        assert!(!ext_pc);
    }

    #[test]
    fn issue_455_arc_nurbs_targets_parallel_skew_and_degenerate() {
        // Line cutter extended against an ArcCurve target: hits apex (1, 1, 0).
        let arc = arc_semicircle_shape();
        let cutter = line_shape([1.0, -5.0, 0.0], [1.0, -2.0, 0.0]);
        let (hits_a, ext_a) =
            extend_line_cutter_hits(&arc, &cutter, true, 1e-6, 40).expect("arc target");
        assert!(ext_a);
        assert_eq!(hits_a.len(), 1);
        assert!((hits_a[0].point[0] - 1.0).abs() <= 1e-12);
        assert!((hits_a[0].point[1] - 1.0).abs() <= 1e-12);
        assert!((hits_a[0].point[2] - 0.0).abs() <= 1e-12);

        // Line cutter extended against a curved cubic NURBS target: crosses at x = 0, y = 4.75.
        let cubic = nurbs_shape(
            4,
            &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            &[
                [-4.0, 4.0, 0.0],
                [-1.0, 5.0, 0.0],
                [1.0, 5.0, 0.0],
                [4.0, 4.0, 0.0],
            ],
        );
        let vertical = line_shape([0.0, -2.0, 0.0], [0.0, 0.0, 0.0]);
        let (hits_c, ext_c) =
            extend_line_cutter_hits(&cubic, &vertical, true, 1e-6, 40).expect("cubic target");
        assert!(ext_c);
        assert_eq!(hits_c.len(), 1);
        assert!((hits_c[0].point[0] - 0.0).abs() <= 1e-12);
        assert!((hits_c[0].point[1] - 4.75).abs() <= 1e-12);

        // Parallel non-intersecting lines -> 0 hits.
        let target_h = line_shape([-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
        let parallel = line_shape([0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
        let (hits_par, ext_par) =
            extend_line_cutter_hits(&target_h, &parallel, true, 1e-6, 40).expect("parallel");
        assert!(hits_par.is_empty());
        assert!(ext_par);

        // Skew 3D non-intersecting lines -> 0 hits.
        let skew = line_shape([0.0, -1.0, 1.0], [0.0, 1.0, 1.0]);
        let (hits_sk, ext_sk) =
            extend_line_cutter_hits(&target_h, &skew, true, 1e-6, 40).expect("skew");
        assert!(hits_sk.is_empty());
        assert!(ext_sk);

        // Degenerate zero-length cutters (LineCurve, 2-CV NURBS, and 2-pt Polyline) -> InvalidInput.
        let degen_line = line_shape([0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
        let degen_nurbs = nurbs_shape(2, &[0.0, 1.0], &[[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]);
        let degen_poly = curvex::Shape::Polyline(curvex::Polyline {
            points: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
            t: vec![0.0, 1.0],
        });
        for degen in [&degen_line, &degen_nurbs, &degen_poly] {
            assert_eq!(
                extend_line_cutter_hits(&target_h, degen, true, 1e-6, 40),
                Err(CutPolicyError::InvalidInput)
            );
        }

        // NaN tolerance and depth > MAX_DEPTH return InvalidInput.
        let valid_cutter = line_shape([0.0, -1.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(
            extend_line_cutter_hits(&target_h, &valid_cutter, true, f64::NAN, 40),
            Err(CutPolicyError::InvalidInput)
        );
        assert_eq!(
            extend_line_cutter_hits(&target_h, &valid_cutter, true, 1e-6, curvex::MAX_DEPTH + 1),
            Err(CutPolicyError::InvalidInput)
        );
    }

    #[test]
    fn issue_455_far_cutter_and_collinear_overlap_departure_filtering() {
        // Large-coordinate cutter far from origin still intersects target at (0, 5, 0).
        let target = line_shape([-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
        let far_cutter = line_shape([0.0, 1e18, 0.0], [0.0, 2e18, 0.0]);
        let (hits, ext) =
            extend_line_cutter_hits(&target, &far_cutter, true, 1e-6, 40).expect("far cutter");
        assert!(ext);
        assert_eq!(hits.len(), 1);
        assert!((hits[0].point[0] - 0.0).abs() <= 1e-12);
        assert!((hits[0].point[1] - 5.0).abs() <= 1e-12);

        // Polyline with two collinear horizontal segments overlapping an extended cutter:
        // only departure cuts at t = 1.0 and t = 3.0 are emitted, not interior break t = 2.0.
        let u_shape = curvex::Shape::Polyline(curvex::Polyline {
            points: vec![
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 1.0, 0.0],
            ],
            t: vec![0.0, 1.0, 2.0, 3.0, 4.0],
        });
        let overlap_cutter = line_shape([-1.0, 0.0, 0.0], [3.0, 0.0, 0.0]);
        let (hits_o, ext_o) =
            extend_line_cutter_hits(&u_shape, &overlap_cutter, true, 1e-6, 40).expect("overlap");
        assert!(ext_o);
        assert_eq!(hits_o.len(), 2);
        assert!((hits_o[0].t_a - 1.0).abs() <= 1e-12, "t0={}", hits_o[0].t_a);
        assert!((hits_o[1].t_a - 3.0).abs() <= 1e-12, "t1={}", hits_o[1].t_a);
    }

    #[test]
    fn issue_455_nurbs_view_extend() {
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
    }
}
