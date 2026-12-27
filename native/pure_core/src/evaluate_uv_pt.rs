//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact surface `(u, v)` inverse evaluation for `EvaluateUVPt`.
//!
//! Given a 3-D point and an untrimmed underlying NURBS surface (or an encoded
//! openNURBS surface record), solves for the closest surface parameters `(u, v)`
//! on `[u0, u1] x [v0, v1]` using `nearest::search_nurbs_surface` (knot-span
//! seed grid + damped Gauss-Newton clamped/wrapped to the domain) and computes
//! both raw `(u, v)` and normalized `(u_norm, v_norm)` in `[0, 1]^2`.

use std::collections::HashSet;

use crate::nearest::{
    finite_surface_result, region, separate, surface_gauss_newton_with, ClosestSurface, ERR_INPUT,
    MAX_ORDER, MAX_SURFACE_SEEDS, SURFACE_SEEDS_PER_SPAN, SURFACE_TOP_SEEDS,
};
use crate::nurbs_record::{read_surface, SurfaceRecord};
use crate::offset::knot_vector_is_valid;
use crate::surface_display::surface_is_closed;
use crate::surface_offset::{domain, point_at};
use crate::surface_record;

const ERR_NULL: i32 = -1;
const NOT_RECOGNISED: i32 = 1;

/// Maximum combined control-point records accepted by surface UV evaluation.
pub const MAX_TOTAL_RECORDS: usize = 65_536;
/// Maximum encoded surface record length accepted over the C ABI (16 MiB).
pub const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
/// Number of `f64` values written to `out_values` by [`narwhal_pure_core_evaluate_uv_pt_v1`]:
/// `[u, v, u_norm, v_norm, u0, u1, v0, v1, x, y, z, distance]`.
pub const RESULT_VALUE_LEN: usize = 12;

const MAX_ANALYTIC_CALLBACKS: usize = 2_000_000;
const MAX_NURBS_CALLBACKS: usize = 1_000_000;

/// Result of closest-point `(u, v)` inverse evaluation on an untrimmed surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvaluateUvPtResult {
    pub u: f64,
    pub v: f64,
    pub u_norm: f64,
    pub v_norm: f64,
    pub u_domain: [f64; 2],
    pub v_domain: [f64; 2],
    pub point: [f64; 3],
    pub distance: f64,
    pub on_edge: bool,
}

/// Errors returned by surface `(u, v)` inverse evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvaluateUvPtError {
    /// Non-finite input, degenerate domain, invalid NURBS data, or resource limit exceeded.
    InvalidInput,
    /// Encoded record is not a recognised surface record.
    NotRecognised,
}

impl EvaluateUvPtError {
    #[must_use]
    pub const fn status_code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INPUT,
            Self::NotRecognised => NOT_RECOGNISED,
        }
    }
}

#[inline]
fn canonical_zero(x: f64) -> f64 {
    if x == 0.0 {
        0.0
    } else {
        x
    }
}

/// Normalize parameter `t` from `[lo, hi]` into `[0.0, 1.0]`.
///
/// Returns `None` when any argument is non-finite or the domain `[lo, hi]` is
/// degenerate (`hi <= lo` or `hi - lo` overflows).
#[must_use]
pub fn normalize_parameter(t: f64, lo: f64, hi: f64) -> Option<f64> {
    if !t.is_finite() || !lo.is_finite() || !hi.is_finite() || hi <= lo {
        return None;
    }
    let span = hi - lo;
    if !span.is_finite() || span <= 0.0 {
        return None;
    }
    let norm = ((t - lo) / span).clamp(0.0, 1.0);
    norm.is_finite().then_some(canonical_zero(norm))
}

/// The way back of [`normalize_parameter`]: `s` from `[0.0, 1.0]` to `[lo, hi]`, its ends
/// exactly. `None` outside, or for a degenerate domain.
#[must_use]
pub fn denormalize_parameter(s: f64, lo: f64, hi: f64) -> Option<f64> {
    normalize_parameter(lo, lo, hi)?;
    if !(0.0..=1.0).contains(&s) {
        return None;
    }
    Some(if s == 1.0 {
        hi
    } else {
        (lo + s * (hi - lo)).min(hi)
    })
}

/// The domains of a surface in u and v; `None` when its data is not valid.
#[must_use]
pub fn surface_domains(srf: &SurfaceRecord) -> Option<[[f64; 2]; 2]> {
    validate_nurbs_surface(srf).then(|| [0, 1].map(|d| domain(srf, d).into()))
}

/// The point of the exact surface at `(u, v)` (`PointsFromUV`, #1463); `None` outside its
/// domains, where the surface is not valid or has no finite point.
#[must_use]
pub fn point_from_uv(srf: &SurfaceRecord, u: f64, v: f64) -> Option<[f64; 3]> {
    let [du, dv] = surface_domains(srf)?;
    if !(du[0]..=du[1]).contains(&u) || !(dv[0]..=dv[1]).contains(&v) {
        return None;
    }
    let p = point_at(srf, u, v).ok()?;
    p.iter()
        .all(|x| x.is_finite())
        .then_some(p.map(canonical_zero))
}

fn validate_nurbs_surface(srf: &SurfaceRecord) -> bool {
    if (0..2).any(|d| !(2..=MAX_ORDER).contains(&srf.order[d]) || srf.count[d] < srf.order[d]) {
        return false;
    }
    let Some(total) = srf.count[0].checked_mul(srf.count[1]) else {
        return false;
    };
    if total == 0 || total > MAX_TOTAL_RECORDS {
        return false;
    }
    let cv_dim = if srf.rational { 4 } else { 3 };
    let Some(expected_cvs) = total.checked_mul(cv_dim) else {
        return false;
    };
    if srf.cvs.len() != expected_cvs {
        return false;
    }
    for d in 0..2 {
        let Some(expected_knots) = srf.count[d].checked_add(srf.order[d]).map(|n| n - 2) else {
            return false;
        };
        if srf.knots[d].len() != expected_knots
            || !srf.knots[d].iter().all(|v| v.is_finite())
            || !knot_vector_is_valid(srf.order[d], srf.count[d], &srf.knots[d])
        {
            return false;
        }
        let (k0, k1) = domain(srf, d);
        if !k0.is_finite() || !k1.is_finite() || k1 <= k0 || !(k1 - k0).is_finite() {
            return false;
        }
    }
    if !srf.cvs.iter().all(|v| v.is_finite()) {
        return false;
    }
    if srf.rational && srf.cvs.chunks_exact(4).any(|cv| cv[3] <= 0.0) {
        return false;
    }
    true
}

fn finalize_result(
    closest: ClosestSurface,
    du: (f64, f64),
    dv: (f64, f64),
) -> Result<EvaluateUvPtResult, EvaluateUvPtError> {
    let u_norm =
        normalize_parameter(closest.u, du.0, du.1).ok_or(EvaluateUvPtError::InvalidInput)?;
    let v_norm =
        normalize_parameter(closest.v, dv.0, dv.1).ok_or(EvaluateUvPtError::InvalidInput)?;
    if !closest.u.is_finite()
        || !closest.v.is_finite()
        || !closest.distance.is_finite()
        || !closest.point.iter().all(|c| c.is_finite())
    {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    Ok(EvaluateUvPtResult {
        u: canonical_zero(closest.u),
        v: canonical_zero(closest.v),
        u_norm,
        v_norm,
        u_domain: [du.0, du.1],
        v_domain: [dv.0, dv.1],
        point: closest.point,
        distance: canonical_zero(closest.distance),
        on_edge: closest.on_edge,
    })
}

fn axis_breakpoints(knots: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let mut bp = Vec::with_capacity(knots.len() + 2);
    bp.push(canonical_zero(lo));
    bp.push(canonical_zero(hi));
    for &k in knots {
        if k > lo && k < hi {
            bp.push(canonical_zero(k));
        }
    }
    bp.sort_by(f64::total_cmp);
    bp.dedup();
    bp
}

fn axis_span_samples(bp: &[f64]) -> (Vec<f64>, usize) {
    let stride = SURFACE_SEEDS_PER_SPAN + 1;
    let spans = bp.len().saturating_sub(1);
    let mut pts = Vec::with_capacity(1 + spans * stride);
    if let Some(&first) = bp.first() {
        pts.push(first);
    }
    for pair in bp.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for k in 0..SURFACE_SEEDS_PER_SPAN {
            let t = a + (b - a) * (k as f64 + 0.5) / SURFACE_SEEDS_PER_SPAN as f64;
            pts.push(canonical_zero(t));
        }
        pts.push(b);
    }
    (pts, stride)
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Closest-point search that retains at least one candidate from every knot-span
/// cell `(u_span, v_span)` in addition to global top seeds, preventing one
/// densely-sampled or nearby span from crowding out distant spans with a closer
/// true solution.
#[allow(clippy::too_many_arguments)]
fn search_surface_per_span<E>(
    eval: &mut E,
    du: (f64, f64),
    dv: (f64, f64),
    knots_u: &[f64],
    knots_v: &[f64],
    closed_u: bool,
    closed_v: bool,
    target: [f64; 3],
) -> Result<ClosestSurface, EvaluateUvPtError>
where
    E: FnMut(f64, f64) -> Result<[f64; 3], i32>,
{
    let ub = axis_breakpoints(knots_u, du.0, du.1);
    let vb = axis_breakpoints(knots_v, dv.0, dv.1);
    if ub.len() < 2 || vb.len() < 2 {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    let (u_pts, u_stride) = axis_span_samples(&ub);
    let (v_pts, v_stride) = axis_span_samples(&vb);
    let Some(seed_count) = u_pts.len().checked_mul(v_pts.len()) else {
        return Err(EvaluateUvPtError::InvalidInput);
    };
    if seed_count == 0 || seed_count > MAX_SURFACE_SEEDS {
        return Err(EvaluateUvPtError::InvalidInput);
    }

    let nv = v_pts.len();
    let mut dists = Vec::with_capacity(seed_count);
    let mut global_seeds = Vec::with_capacity(seed_count);
    for &u in &u_pts {
        for &v in &v_pts {
            let p = eval(u, v).map_err(|_| EvaluateUvPtError::InvalidInput)?;
            let d = dist3(p, target);
            if !d.is_finite() {
                return Err(EvaluateUvPtError::InvalidInput);
            }
            dists.push(d);
            global_seeds.push((u, v, d));
        }
    }

    struct SeedCandidate {
        u: f64,
        v: f64,
        dist: f64,
        span_u: (f64, f64),
        span_v: (f64, f64),
    }

    let u_spans = ub.len() - 1;
    let v_spans = vb.len() - 1;
    let mut candidates: Vec<SeedCandidate> =
        Vec::with_capacity(u_spans * v_spans + SURFACE_TOP_SEEDS);

    for su in 0..u_spans {
        let iu0 = su * u_stride;
        let iu1 = iu0 + u_stride;
        let span_u = (ub[su], ub[su + 1]);
        for sv in 0..v_spans {
            let iv0 = sv * v_stride;
            let iv1 = iv0 + v_stride;
            let span_v = (vb[sv], vb[sv + 1]);
            let mut cell_best: Option<(f64, f64, f64)> = None;
            for (iu, &u_val) in u_pts[iu0..=iu1].iter().enumerate() {
                let row = (iu0 + iu) * nv;
                for (iv, &v_val) in v_pts[iv0..=iv1].iter().enumerate() {
                    let d = dists[row + iv0 + iv];
                    if cell_best.is_none_or(|b| d < b.2) {
                        cell_best = Some((u_val, v_val, d));
                    }
                }
            }
            if let Some((u, v, dist)) = cell_best {
                candidates.push(SeedCandidate {
                    u,
                    v,
                    dist,
                    span_u,
                    span_v,
                });
            }
        }
    }

    global_seeds.sort_by(|a, b| a.2.total_cmp(&b.2));
    for &(u, v, dist) in global_seeds.iter().take(SURFACE_TOP_SEEDS) {
        candidates.push(SeedCandidate {
            u,
            v,
            dist,
            span_u: du,
            span_v: dv,
        });
    }
    candidates.sort_by(|a, b| a.dist.total_cmp(&b.dist));

    let mut seen_global: HashSet<(u64, u64)> = HashSet::with_capacity(candidates.len());
    let mut seen_span: HashSet<(u64, u64, u64, u64, u64, u64)> =
        HashSet::with_capacity(candidates.len());
    let mut best: Option<ClosestSurface> = None;
    let mut try_refine = |u0: f64,
                          v0: f64,
                          dom_u: (f64, f64),
                          dom_v: (f64, f64),
                          cu: bool,
                          cv: bool|
     -> Result<(), EvaluateUvPtError> {
        let res = surface_gauss_newton_with(eval, target, u0, v0, dom_u, dom_v, cu, cv)
            .map_err(|_| EvaluateUvPtError::InvalidInput)?;
        if !finite_surface_result(&res) {
            return Err(EvaluateUvPtError::InvalidInput);
        }
        if best.is_none_or(|b| res.distance < b.distance) {
            best = Some(res);
        }
        Ok(())
    };

    for c in candidates {
        if seen_global.insert((c.u.to_bits(), c.v.to_bits())) {
            try_refine(c.u, c.v, du, dv, closed_u, closed_v)?;
        }
        if (u_spans > 1 || v_spans > 1) && (c.span_u != du || c.span_v != dv) {
            let span_key = (
                c.u.to_bits(),
                c.v.to_bits(),
                c.span_u.0.to_bits(),
                c.span_u.1.to_bits(),
                c.span_v.0.to_bits(),
                c.span_v.1.to_bits(),
            );
            if seen_span.insert(span_key) {
                try_refine(c.u, c.v, c.span_u, c.span_v, false, false)?;
            }
        }
    }

    let mut best = best.ok_or(EvaluateUvPtError::InvalidInput)?;
    let eps_u = 1e-9_f64.min((du.1 - du.0) * 1e-6);
    let eps_v = 1e-9_f64.min((dv.1 - dv.0) * 1e-6);
    best.on_edge = (!closed_u
        && ((best.u - du.0).abs() <= eps_u || (best.u - du.1).abs() <= eps_u))
        || (!closed_v && ((best.v - dv.0).abs() <= eps_v || (best.v - dv.1).abs() <= eps_v));
    Ok(best)
}

/// Evaluate exact closest-point `(u, v)` and normalized `(u_norm, v_norm)` on an
/// untrimmed `SurfaceRecord`.
pub fn evaluate_nurbs_uv_pt(
    srf: &SurfaceRecord,
    closed_u: bool,
    closed_v: bool,
    target: [f64; 3],
    tolerance: f64,
) -> Result<EvaluateUvPtResult, EvaluateUvPtError> {
    if !target.iter().all(|v| v.is_finite()) || !tolerance.is_finite() || tolerance < 0.0 {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    if !validate_nurbs_surface(srf) {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    let du = domain(srf, 0);
    let dv = domain(srf, 1);
    let mut calls = 0usize;
    let mut eval = |u: f64, v: f64| {
        calls += 1;
        if calls > MAX_NURBS_CALLBACKS {
            return Err(ERR_INPUT);
        }
        point_at(srf, u, v).map_err(|_| ERR_INPUT)
    };
    let closest = search_surface_per_span(
        &mut eval,
        du,
        dv,
        &srf.knots[0],
        &srf.knots[1],
        closed_u,
        closed_v,
        target,
    )?;
    finalize_result(closest, du, dv)
}

/// Evaluate exact closest-point `(u, v)` and normalized `(u_norm, v_norm)` on an
/// encoded openNURBS surface record (`ON_NurbsSurface`, `ON_PlaneSurface`,
/// `ON_RevSurface`, or `ON_Extrusion`).
///
/// When `closed_u` or `closed_v` is `None`, the closure flag is inferred from
/// the surface record itself.
pub fn evaluate_record_uv_pt(
    record: &[u8],
    closed_u: Option<bool>,
    closed_v: Option<bool>,
    target: [f64; 3],
    tolerance: f64,
) -> Result<EvaluateUvPtResult, EvaluateUvPtError> {
    if record.len() > MAX_RECORD_BYTES
        || !target.iter().all(|v| v.is_finite())
        || !tolerance.is_finite()
        || tolerance < 0.0
    {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    if let Some(srf) = read_surface(record) {
        if !validate_nurbs_surface(&srf) {
            return Err(EvaluateUvPtError::InvalidInput);
        }
        let cu = closed_u.unwrap_or_else(|| surface_is_closed(&srf, 0));
        let cv = closed_v.unwrap_or_else(|| surface_is_closed(&srf, 1));
        return evaluate_nurbs_uv_pt(&srf, cu, cv, target, tolerance);
    }
    let analytic = surface_record::read(record).ok_or(EvaluateUvPtError::NotRecognised)?;
    let du = analytic
        .domain(0)
        .map_err(|_| EvaluateUvPtError::InvalidInput)?;
    let dv = analytic
        .domain(1)
        .map_err(|_| EvaluateUvPtError::InvalidInput)?;
    if !du.0.is_finite()
        || !du.1.is_finite()
        || du.1 <= du.0
        || !(du.1 - du.0).is_finite()
        || !dv.0.is_finite()
        || !dv.1.is_finite()
        || dv.1 <= dv.0
        || !(dv.1 - dv.0).is_finite()
    {
        return Err(EvaluateUvPtError::InvalidInput);
    }
    let cu = match closed_u {
        Some(v) => v,
        None => analytic
            .is_closed(0)
            .map_err(|_| EvaluateUvPtError::InvalidInput)?,
    };
    let cv = match closed_v {
        Some(v) => v,
        None => analytic
            .is_closed(1)
            .map_err(|_| EvaluateUvPtError::InvalidInput)?,
    };
    let ku = [du.0, du.1];
    let kv = [dv.0, dv.1];
    let mut calls = 0usize;
    let mut eval = |u: f64, v: f64| {
        calls += 1;
        if calls > MAX_ANALYTIC_CALLBACKS {
            return Err(ERR_INPUT);
        }
        analytic.point(u, v).map_err(|_| ERR_INPUT)
    };
    let closest = search_surface_per_span(&mut eval, du, dv, &ku, &kv, cu, cv, target)?;
    finalize_result(closest, du, dv)
}

/// Format an `EvaluateUVPt` result line for raw or normalized `(u, v)` output.
#[must_use]
pub fn format_uv_report(result: &EvaluateUvPtResult, normalized: bool) -> String {
    let (u, v) = if normalized {
        (result.u_norm, result.v_norm)
    } else {
        (result.u, result.v)
    };
    let kind = if normalized { "normalized " } else { "" };
    format!(
        "Surface {kind}parameters: u = {:.6}, v = {:.6}    Point = ({:.6}, {:.6}, {:.6})",
        u, v, result.point[0], result.point[1], result.point[2]
    )
}

/// Inverse-evaluate surface `(u, v)` and normalized `(u_norm, v_norm)` on an
/// encoded openNURBS surface record across the C ABI.
///
/// `closed_u` and `closed_v` accept `0` (open), `1` (closed), or `2` (auto-detect
/// from the surface record).
///
/// Writes `[u, v, u_norm, v_norm, u0, u1, v0, v1, x, y, z, distance]` (12 `f64`s)
/// to `out_values` and `[on_edge]` (1 `u8`) to `out_flags` using
/// `ptr::copy_nonoverlapping` so uninitialized `MaybeUninit` caller buffers are sound.
///
/// Returns:
/// - `0`: success.
/// - `1` (`NOT_RECOGNISED`): `record` is not a recognised surface record; nothing written.
/// - `-1` (`ERR_NULL`): null, unaligned, wrapping, or overlapping buffers; nothing written.
/// - `-2` (`ERR_INPUT`): non-finite target/tolerance, bad closure flag, degenerate surface,
///   or resource limit exceeded (`MAX_TOTAL_RECORDS` / `MAX_RECORD_BYTES`); nothing written.
///
/// # Safety
/// `record` must be readable for `record_len` bytes, `target` for 3 `f64`s,
/// `out_values` writable for 12 `f64`s, and `out_flags` writable for 1 `u8`;
/// outputs must be disjoint from all inputs and from each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_evaluate_uv_pt_v1(
    record: *const u8,
    record_len: usize,
    closed_u: u8,
    closed_v: u8,
    target: *const f64,
    tolerance: f64,
    out_values: *mut f64,
    out_flags: *mut u8,
) -> i32 {
    if closed_u > 2 || closed_v > 2 || !tolerance.is_finite() || tolerance < 0.0 {
        return ERR_INPUT;
    }
    if record_len > MAX_RECORD_BYTES {
        return ERR_INPUT;
    }
    let (Some(rr), Some(tr), Some(or), Some(fr)) = (
        region(record, record_len),
        region(target, 3),
        region(out_values, RESULT_VALUE_LEN),
        region(out_flags, 1),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[rr, tr], &[or, fr]) {
        return ERR_NULL;
    }
    let (Some(data), Some(pt)) = (
        unsafe { crate::checked_slice(record, record_len) },
        unsafe { crate::checked_slice(target, 3) },
    ) else {
        return ERR_NULL;
    };
    if !pt.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let flag_opt = |f: u8| match f {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let result = match evaluate_record_uv_pt(
        data,
        flag_opt(closed_u),
        flag_opt(closed_v),
        [pt[0], pt[1], pt[2]],
        tolerance,
    ) {
        Ok(res) => res,
        Err(err) => return err.status_code(),
    };
    let values: [f64; RESULT_VALUE_LEN] = [
        result.u,
        result.v,
        result.u_norm,
        result.v_norm,
        result.u_domain[0],
        result.u_domain[1],
        result.v_domain[0],
        result.v_domain[1],
        result.point[0],
        result.point[1],
        result.point[2],
        result.distance,
    ];
    let flags: [u8; 1] = [u8::from(result.on_edge)];
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out_values, RESULT_VALUE_LEN);
        std::ptr::copy_nonoverlapping(flags.as_ptr(), out_flags, 1);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs_record::surface_record;

    fn plane_0_10_x_0_20() -> SurfaceRecord {
        SurfaceRecord {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 10.0], vec![0.0, 20.0]],
            cvs: vec![
                0.0, 0.0, 0.0, // (0, 0)
                0.0, 20.0, 0.0, // (0, 1)
                10.0, 0.0, 0.0, // (1, 0)
                10.0, 20.0, 0.0, // (1, 1)
            ],
        }
    }

    #[test]
    fn points_from_uv_are_the_way_back() {
        let srf = plane_0_10_x_0_20();
        assert_eq!(surface_domains(&srf), Some([[0.0, 10.0], [0.0, 20.0]]));
        let p = point_from_uv(&srf, 2.0, 15.0).unwrap();
        assert!((p[0] - 2.0).abs() < 1e-14 && (p[1] - 15.0).abs() < 1e-14 && p[2] == 0.0);
        assert_eq!(point_from_uv(&srf, 10.0, 20.0), Some([10.0, 20.0, 0.0]));
        for (u, v) in [
            (-0.1, 1.0),
            (10.1, 1.0),
            (1.0, -0.1),
            (1.0, 20.1),
            (f64::NAN, 1.0),
        ] {
            assert_eq!(point_from_uv(&srf, u, v), None, "{u} {v}");
        }
        let mut bad = srf.clone();
        bad.cvs.pop();
        assert_eq!(surface_domains(&bad), None);
        assert_eq!(point_from_uv(&bad, 1.0, 1.0), None);
        // A weighted quarter cylinder: at the middle of the arc.
        let h = 0.5f64.sqrt();
        let arc = [[1.0, 0.0, 1.0], [h, h, h], [0.0, 1.0, 1.0]];
        let wall = SurfaceRecord {
            rational: true,
            order: [3, 2],
            count: [3, 2],
            knots: [vec![2.0, 2.0, 4.0, 4.0], vec![0.0, 1.0]],
            cvs: (arc.iter())
                .flat_map(|[x, y, w]| [*x, *y, 0.0, *w, *x, *y, 6.0 * w, *w])
                .collect(),
        };
        let p = point_from_uv(&wall, 3.0, 0.5).unwrap();
        assert!((p[0] - h).abs() < 1e-15 && (p[1] - h).abs() < 1e-15 && (p[2] - 3.0).abs() < 1e-15);
        assert_eq!(denormalize_parameter(0.25, 2.0, 4.0), Some(2.5));
        for (lo, hi) in [(0.1, 0.7), (-3.0, 1e9)] {
            assert_eq!(denormalize_parameter(0.0, lo, hi), Some(lo));
            assert_eq!(denormalize_parameter(1.0, lo, hi), Some(hi));
        }
        for s in [-0.1, 1.1, f64::NAN] {
            assert_eq!(denormalize_parameter(s, 2.0, 4.0), None);
        }
        assert_eq!(denormalize_parameter(0.5, 4.0, 2.0), None);
    }

    #[test]
    fn plane_0_10_by_0_20_evaluates_raw_and_normalized_uv() {
        let srf = plane_0_10_x_0_20();
        let res = evaluate_nurbs_uv_pt(&srf, false, false, [5.0, 5.0, 0.0], 1e-6).unwrap();
        assert!((res.u - 5.0).abs() < 1e-12, "u={}", res.u);
        assert!((res.v - 5.0).abs() < 1e-12, "v={}", res.v);
        assert!((res.u_norm - 0.5).abs() < 1e-12, "u_norm={}", res.u_norm);
        assert!((res.v_norm - 0.25).abs() < 1e-12, "v_norm={}", res.v_norm);
        assert!(res.distance < 1e-12);
        assert!(!res.on_edge);

        let off = evaluate_nurbs_uv_pt(&srf, false, false, [2.0, 15.0, 3.0], 1e-6).unwrap();
        assert!((off.u - 2.0).abs() < 1e-12, "u={}", off.u);
        assert!((off.v - 15.0).abs() < 1e-12, "v={}", off.v);
        assert!((off.u_norm - 0.2).abs() < 1e-12, "u_norm={}", off.u_norm);
        assert!((off.v_norm - 0.75).abs() < 1e-12, "v_norm={}", off.v_norm);
        assert!((off.distance - 3.0).abs() < 1e-12);
    }

    #[test]
    fn normalize_parameter_rejects_degenerate_and_non_finite() {
        assert_eq!(normalize_parameter(5.0, 0.0, 10.0), Some(0.5));
        assert_eq!(normalize_parameter(-2.0, 0.0, 10.0), Some(0.0));
        assert_eq!(normalize_parameter(12.0, 0.0, 10.0), Some(1.0));
        assert_eq!(normalize_parameter(0.0, 5.0, 5.0), None);
        assert_eq!(normalize_parameter(0.0, 5.0, 2.0), None);
        assert_eq!(normalize_parameter(f64::NAN, 0.0, 10.0), None);
        assert_eq!(normalize_parameter(5.0, -1e308, 1e308), None);
    }

    #[test]
    fn record_round_trip_and_invalid_inputs() {
        let srf = plane_0_10_x_0_20();
        let rec = surface_record(&srf);
        let res = evaluate_record_uv_pt(&rec, None, None, [5.0, 5.0, 0.0], 1e-6).unwrap();
        assert!((res.u_norm - 0.5).abs() < 1e-12);
        assert!((res.v_norm - 0.25).abs() < 1e-12);

        assert_eq!(
            evaluate_nurbs_uv_pt(&srf, false, false, [f64::NAN, 0.0, 0.0], 1e-6),
            Err(EvaluateUvPtError::InvalidInput)
        );
        assert_eq!(
            evaluate_nurbs_uv_pt(&srf, false, false, [0.0, 0.0, 0.0], -1.0),
            Err(EvaluateUvPtError::InvalidInput)
        );
        let mut bad = srf.clone();
        bad.knots[0] = vec![5.0, 5.0];
        assert_eq!(
            evaluate_nurbs_uv_pt(&bad, false, false, [5.0, 5.0, 0.0], 1e-6),
            Err(EvaluateUvPtError::InvalidInput)
        );
    }
}
