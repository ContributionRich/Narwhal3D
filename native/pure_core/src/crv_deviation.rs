//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact curve-to-curve deviation computation (`CrvDeviation`).
//!
//! Reuses [`crate::nearest::Nurbs`] and [`crate::nearest::search`] (exact NURBS
//! evaluation and Newton closest-point refinement) to detect overlap intervals
//! between two NURBS curves and compute exact minimum/maximum distances, marker
//! point pairs, and overlap end points without polyline/control-point shortcuts.

use crate::nearest::{self, Nurbs, MAX_SEARCH_SPANS};
use std::mem::{align_of, size_of};
use std::ptr;

pub const CRV_DEVIATION_ABI_VERSION: u32 = 1;

pub const CRV_DEV_OK: i32 = 0;
pub const CRV_DEV_ERR_NULL: i32 = -1;
pub const CRV_DEV_ERR_INPUT: i32 = -2;
pub const CRV_DEV_ERR_CAPACITY: i32 = -3;
pub const CRV_DEV_ERR_DEGENERATE: i32 = -4;
pub const CRV_DEV_ERR_OVERLAP: i32 = -5;

/// FFI bound matching the command-core record limit across staging/output paths.
pub const MAX_TOTAL_RECORDS: usize = 65_536;
/// Doubles per serialized [`OverlapInterval`] row in `narwhal_pure_core_crv_deviation_v1`.
pub const INTERVAL_STRIDE_F64: usize = 32;

const CV_STRIDE: usize = 4;
const SCAN_SAMPLES_PER_SPAN: usize = 16;
const MIN_SCAN_SAMPLES: usize = 64;
const MAX_SCAN_SAMPLES: usize = 16_384;
const INTERVAL_SAMPLES: usize = 64;
const BISECT_STEPS: usize = 60;
const GOLDEN_STEPS: usize = 64;
const ZERO_LEN_TOL: f64 = 1e-12;
const END_ORTHO_COS_TOL: f64 = 1e-12;
const MAX_EVAL_BUDGET: usize = 8_000_000;
const SHORT_SPAN_REL_TOL: f64 = 1e-11;

struct EvalBudget {
    remaining: usize,
}

impl EvalBudget {
    fn new() -> Self {
        Self {
            remaining: MAX_EVAL_BUDGET,
        }
    }

    fn consume(&mut self, cost: usize) -> Result<(), CrvDeviationError> {
        if cost > self.remaining {
            return Err(CrvDeviationError::TooManySpans);
        }
        self.remaining -= cost;
        Ok(())
    }
}

/// Errors returned by curve-to-curve deviation validation and computation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrvDeviationError {
    InvalidCurve,
    NonFinite,
    DegenerateCurve,
    TooManySpans,
}

impl CrvDeviationError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidCurve => "invalid NURBS curve data",
            Self::NonFinite => "curve contains non-finite coordinates or knots",
            Self::DegenerateCurve => "degenerate zero-length curve",
            Self::TooManySpans => "curve exceeds span evaluation limit",
        }
    }

    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidCurve | Self::NonFinite | Self::TooManySpans => CRV_DEV_ERR_INPUT,
            Self::DegenerateCurve => CRV_DEV_ERR_DEGENERATE,
        }
    }
}

/// One contiguous overlap interval along curve A projected onto curve B.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlapInterval {
    pub u_start: f64,
    pub u_end: f64,
    pub start_a: [f64; 3],
    pub start_b: [f64; 3],
    pub end_a: [f64; 3],
    pub end_b: [f64; 3],
    pub min_distance: f64,
    pub min_a: [f64; 3],
    pub min_b: [f64; 3],
    pub min_u: f64,
    pub min_v: f64,
    pub max_distance: f64,
    pub max_a: [f64; 3],
    pub max_b: [f64; 3],
    pub max_u: f64,
    pub max_v: f64,
}

impl OverlapInterval {
    /// Pack into 32 `f64`s matching the C ABI row layout.
    pub fn to_f64_row(&self) -> [f64; INTERVAL_STRIDE_F64] {
        [
            self.u_start,
            self.u_end,
            self.min_distance,
            self.max_distance,
            self.start_a[0],
            self.start_a[1],
            self.start_a[2],
            self.start_b[0],
            self.start_b[1],
            self.start_b[2],
            self.end_a[0],
            self.end_a[1],
            self.end_a[2],
            self.end_b[0],
            self.end_b[1],
            self.end_b[2],
            self.min_a[0],
            self.min_a[1],
            self.min_a[2],
            self.min_b[0],
            self.min_b[1],
            self.min_b[2],
            self.max_a[0],
            self.max_a[1],
            self.max_a[2],
            self.max_b[0],
            self.max_b[1],
            self.max_b[2],
            self.min_u,
            self.min_v,
            self.max_u,
            self.max_v,
        ]
    }
}

/// Complete deviation report across all overlap intervals between two curves.
#[derive(Clone, Debug, PartialEq)]
pub struct CrvDeviationResult {
    pub intervals: Vec<OverlapInterval>,
    pub min_distance: Option<f64>,
    pub max_distance: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
struct SamplePair {
    u: f64,
    v: f64,
    pa: [f64; 3],
    pb: [f64; 3],
    dist: f64,
    in_overlap: bool,
}

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn norm3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn all_finite(vals: &[f64]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

fn distinct_domain_knots(curve: &Nurbs<'_>, t0: f64, t1: f64) -> Vec<f64> {
    let (_, knots) = curve.degree_and_knots();
    let mut vals = Vec::with_capacity(knots.len() + 2);
    vals.push(t0);
    vals.extend(knots.iter().copied().filter(|&k| t0 < k && k < t1));
    vals.push(t1);
    vals.sort_by(f64::total_cmp);
    vals.dedup();
    vals
}

fn validate_curve(curve: &Nurbs<'_>) -> Result<Vec<f64>, CrvDeviationError> {
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
        return Err(CrvDeviationError::InvalidCurve);
    }
    let (_, knots) = curve.degree_and_knots();
    if !all_finite(knots) {
        return Err(CrvDeviationError::NonFinite);
    }
    let breaks = distinct_domain_knots(curve, t0, t1);
    if breaks.len() < 2 || breaks.len() - 1 > MAX_SEARCH_SPANS {
        return Err(CrvDeviationError::TooManySpans);
    }
    let mut prev = curve.point(t0);
    if !all_finite(&prev) {
        return Err(CrvDeviationError::NonFinite);
    }
    let mut total_chord = 0.0;
    let mut max_speed = 0.0_f64;
    for pair in breaks.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for k in 1..=4 {
            let t = if k == 4 {
                b
            } else {
                a + (b - a) * (k as f64 / 4.0)
            };
            let [p, d1] = curve.point_and_tangent(t);
            if !all_finite(&p) || !all_finite(&d1) {
                return Err(CrvDeviationError::NonFinite);
            }
            total_chord += dist3(prev, p);
            max_speed = max_speed.max(norm3(d1));
            prev = p;
        }
    }
    if !total_chord.is_finite() || (total_chord <= ZERO_LEN_TOL && max_speed <= ZERO_LEN_TOL) {
        return Err(CrvDeviationError::DegenerateCurve);
    }
    Ok(breaks)
}

fn endpoint_direction(
    b: &Nurbs<'_>,
    breaks_b: &[f64],
    v: f64,
    at_start: bool,
) -> Result<([f64; 3], Option<[f64; 3]>), CrvDeviationError> {
    let [qb, tb] = b.point_and_tangent(v);
    if !all_finite(&qb) || !all_finite(&tb) {
        return Err(CrvDeviationError::NonFinite);
    }
    if norm3(tb) > 1e-14 {
        return Ok((qb, Some(tb)));
    }
    // Stationary endpoint: stay strictly inside the endpoint's own knot span so an early turn
    // in an interior span cannot flip the one-sided secant direction.
    let local_span = if at_start {
        breaks_b.get(1).copied().unwrap_or(v) - v
    } else {
        let idx = breaks_b.len().saturating_sub(2);
        v - breaks_b.get(idx).copied().unwrap_or(v)
    };
    if local_span > 0.0 {
        for scale in [1e-6, 1e-4, 1e-2, 1e-1] {
            let probe = if at_start {
                v + local_span * scale
            } else {
                v - local_span * scale
            };
            let qp = b.point(probe);
            if !all_finite(&qp) {
                return Err(CrvDeviationError::NonFinite);
            }
            let dir = if at_start { sub3(qp, qb) } else { sub3(qb, qp) };
            if norm3(dir) > 1e-14 {
                return Ok((qb, Some(dir)));
            }
        }
    }
    Ok((qb, None))
}

fn nearest_with_breaks(
    b: &Nurbs<'_>,
    breaks_b: &[f64],
    v_span: f64,
    pa: [f64; 3],
    b_closed: bool,
    budget: &mut EvalBudget,
) -> Result<nearest::Closest, CrvDeviationError> {
    let base_cost = breaks_b.len().saturating_sub(1).saturating_mul(6).max(16);
    budget.consume(base_cost)?;
    let mut best = nearest::search(b, pa, b_closed);
    if !best.t.is_finite() || !best.distance.is_finite() || !all_finite(&best.point) {
        return Err(CrvDeviationError::NonFinite);
    }
    let short_thresh = SHORT_SPAN_REL_TOL * v_span;
    for pair in breaks_b.windows(2) {
        let (sb0, sb1) = (pair[0], pair[1]);
        if sb1 - sb0 > short_thresh {
            continue;
        }
        budget.consume(32)?;
        const INV_PHI: f64 = 0.618_033_988_749_894_9;
        const INV_PHI2: f64 = 0.381_966_011_250_105_1;
        let mut lo = sb0;
        let mut hi = sb1;
        let mut x1 = lo + INV_PHI2 * (hi - lo);
        let mut x2 = lo + INV_PHI * (hi - lo);
        let eval_b = |t: f64| -> Result<(f64, [f64; 3], f64), CrvDeviationError> {
            let p = b.point(t);
            if !all_finite(&p) {
                return Err(CrvDeviationError::NonFinite);
            }
            Ok((t, p, dist3(pa, p)))
        };
        let mut s1 = eval_b(x1)?;
        let mut s2 = eval_b(x2)?;
        for _ in 0..24 {
            if s1.2 <= s2.2 {
                hi = x2;
                x2 = x1;
                s2 = s1;
                x1 = lo + INV_PHI2 * (hi - lo);
                s1 = eval_b(x1)?;
            } else {
                lo = x1;
                x1 = x2;
                s1 = s2;
                x2 = lo + INV_PHI * (hi - lo);
                s2 = eval_b(x2)?;
            }
        }
        for cand in [eval_b(sb0)?, s1, eval_b(0.5 * (lo + hi))?, s2, eval_b(sb1)?] {
            if cand.2 < best.distance {
                best.t = cand.0;
                best.point = cand.1;
                best.distance = cand.2;
                best.at_end = cand.0 == breaks_b[0] || cand.0 == breaks_b[breaks_b.len() - 1];
            }
        }
    }
    Ok(best)
}

fn eval_pair(
    a: &Nurbs<'_>,
    b: &Nurbs<'_>,
    breaks_b: &[f64],
    b_closed: bool,
    u: f64,
    budget: &mut EvalBudget,
) -> Result<SamplePair, CrvDeviationError> {
    let pa = a.point(u);
    if !all_finite(&pa) {
        return Err(CrvDeviationError::NonFinite);
    }
    let (v0, v1) = b.domain();
    let v_span = v1 - v0;
    let c = nearest_with_breaks(b, breaks_b, v_span, pa, b_closed, budget)?;
    let in_overlap = if b_closed || c.distance <= ZERO_LEN_TOL {
        true
    } else {
        let peps = 1e-9 * v_span;
        if c.t <= v0 + peps {
            let (qb, dir_opt) = endpoint_direction(b, breaks_b, v0, true)?;
            match dir_opt {
                Some(tb) => {
                    let t_len = norm3(tb);
                    dot3(sub3(pa, qb), tb) >= -END_ORTHO_COS_TOL * c.distance * t_len
                }
                None => false,
            }
        } else if c.t >= v1 - peps {
            let (qb, dir_opt) = endpoint_direction(b, breaks_b, v1, false)?;
            match dir_opt {
                Some(tb) => {
                    let t_len = norm3(tb);
                    dot3(sub3(pa, qb), tb) <= END_ORTHO_COS_TOL * c.distance * t_len
                }
                None => false,
            }
        } else {
            true
        }
    };
    Ok(SamplePair {
        u,
        v: c.t,
        pa,
        pb: c.point,
        dist: c.distance,
        in_overlap,
    })
}

fn bisect_transition(
    ctx: IntervalEvalCtx<'_>,
    mut u_lo: f64,
    lo_in: bool,
    mut u_hi: f64,
    budget: &mut EvalBudget,
) -> Result<f64, CrvDeviationError> {
    for _ in 0..BISECT_STEPS {
        let mid = 0.5 * (u_lo + u_hi);
        if mid == u_lo || mid == u_hi {
            break;
        }
        let s = eval_pair(ctx.a, ctx.b, ctx.breaks_b, ctx.b_closed, mid, budget)?;
        if s.in_overlap == lo_in {
            u_lo = mid;
        } else {
            u_hi = mid;
        }
    }
    Ok(if lo_in { u_lo } else { u_hi })
}

/// Wrap-aware parameter mapping for an interval `[u_start, u_end]` that may cross a closed seam.
#[inline]
fn unwrap_param(u: f64, u0: f64, u_span: f64) -> f64 {
    let mut rem = (u - u0) % u_span;
    if rem < 0.0 {
        rem += u_span;
    }
    u0 + rem
}

/// Wrap-aware evaluation context for analyzing an overlap interval `[u_start, u_end]`.
#[derive(Clone, Copy)]
struct IntervalEvalCtx<'a> {
    a: &'a Nurbs<'a>,
    b: &'a Nurbs<'a>,
    breaks_b: &'a [f64],
    b_closed: bool,
    u0: f64,
    u_span: f64,
    wrapped: bool,
}

impl<'a> IntervalEvalCtx<'a> {
    #[inline]
    fn map_u(self, u: f64) -> f64 {
        if self.wrapped {
            unwrap_param(u, self.u0, self.u_span)
        } else {
            u
        }
    }

    #[inline]
    fn eval(self, u: f64, budget: &mut EvalBudget) -> Result<SamplePair, CrvDeviationError> {
        eval_pair(
            self.a,
            self.b,
            self.breaks_b,
            self.b_closed,
            self.map_u(u),
            budget,
        )
    }

    fn golden_extremum(
        self,
        mut lo: f64,
        mut hi: f64,
        find_min: bool,
        budget: &mut EvalBudget,
    ) -> Result<SamplePair, CrvDeviationError> {
        const INV_PHI: f64 = 0.618_033_988_749_894_9; // (sqrt(5) - 1) / 2
        const INV_PHI2: f64 = 0.381_966_011_250_105_1; // 1 - INV_PHI
        let mut x1 = lo + INV_PHI2 * (hi - lo);
        let mut x2 = lo + INV_PHI * (hi - lo);
        let mut s1 = self.eval(x1, budget)?;
        let mut s2 = self.eval(x2, budget)?;
        for _ in 0..GOLDEN_STEPS {
            if (hi - lo).abs() <= 1e-14 * self.u_span.max(1.0) {
                break;
            }
            let choose_left = if find_min {
                s1.dist <= s2.dist
            } else {
                s1.dist >= s2.dist
            };
            if choose_left {
                hi = x2;
                x2 = x1;
                s2 = s1;
                x1 = lo + INV_PHI2 * (hi - lo);
                s1 = self.eval(x1, budget)?;
            } else {
                lo = x1;
                x1 = x2;
                s1 = s2;
                x2 = lo + INV_PHI * (hi - lo);
                s2 = self.eval(x2, budget)?;
            }
        }
        let mid = self.eval(0.5 * (lo + hi), budget)?;
        let mut best = s1;
        let better = |cand: SamplePair, cur: SamplePair| {
            if find_min {
                cand.dist < cur.dist
            } else {
                cand.dist > cur.dist
            }
        };
        if better(s2, best) {
            best = s2;
        }
        if better(mid, best) {
            best = mid;
        }
        Ok(best)
    }

    /// Damped 2-parameter Newton refinement for a transverse crossing or mutual normal.
    /// Only accepts an improved exact closest-point evaluation inside `[lo, hi]`.
    fn refine_pair_2d(
        self,
        lo: f64,
        hi: f64,
        seed: SamplePair,
        budget: &mut EvalBudget,
    ) -> Result<SamplePair, CrvDeviationError> {
        let mut best = seed;
        let mut u_unwrapped = if self.wrapped && seed.u < lo {
            seed.u + self.u_span
        } else {
            seed.u
        };
        let (v0, v1) = self.b.domain();
        let mut v = seed.v;
        for _ in 0..12 {
            let u_mapped = self.map_u(u_unwrapped);
            let [pa, da] = self.a.point_and_tangent(u_mapped);
            let [pb, db] = self.b.point_and_tangent(v);
            if !all_finite(&pa) || !all_finite(&da) || !all_finite(&pb) || !all_finite(&db) {
                break;
            }
            let r = sub3(pa, pb);
            let g11 = dot3(da, da);
            let g12 = -dot3(da, db);
            let g22 = dot3(db, db);
            let det = g11 * g22 - g12 * g12;
            if det.abs() <= 1e-24 * (g11 * g22).max(1e-30) {
                break;
            }
            let rhs1 = -dot3(r, da);
            let rhs2 = dot3(r, db);
            let du = (rhs1 * g22 - rhs2 * g12) / det;
            let dv = (g11 * rhs2 - g12 * rhs1) / det;
            if !du.is_finite() || !dv.is_finite() {
                break;
            }
            let cand_u = (u_unwrapped + du).clamp(lo, hi);
            let cand_v = if self.b_closed {
                unwrap_param(v + dv, v0, v1 - v0)
            } else {
                (v + dv).clamp(v0, v1)
            };
            let eval_u = self.eval(cand_u, budget)?;
            if eval_u.dist < best.dist {
                best = eval_u;
                u_unwrapped = cand_u;
                v = eval_u.v;
                if best.dist <= 1e-15 {
                    break;
                }
            } else if (du.abs() + dv.abs()) <= 1e-14 * self.u_span.max(1.0) {
                break;
            } else {
                u_unwrapped = 0.5 * (u_unwrapped + cand_u);
                v = cand_v;
            }
        }
        Ok(best)
    }

    fn analyze_interval(
        self,
        breaks: &[f64],
        extra_u: &[f64],
        u_start_unwrapped: f64,
        u_end_unwrapped: f64,
        budget: &mut EvalBudget,
    ) -> Result<OverlapInterval, CrvDeviationError> {
        let len = u_end_unwrapped - u_start_unwrapped;
        let mut u_samples =
            Vec::with_capacity(INTERVAL_SAMPLES + breaks.len() * 2 + extra_u.len() + 2);
        for k in 0..=INTERVAL_SAMPLES {
            let frac = k as f64 / INTERVAL_SAMPLES as f64;
            u_samples.push(u_start_unwrapped + len * frac);
        }
        let push_interior = |u_samples: &mut Vec<f64>, u: f64| {
            let candidates = if self.wrapped {
                [u, u + self.u_span]
            } else {
                [u, u]
            };
            for cand in candidates {
                if cand > u_start_unwrapped && cand < u_end_unwrapped {
                    u_samples.push(cand);
                }
            }
        };
        for &br in breaks {
            push_interior(&mut u_samples, br);
        }
        for pair in breaks.windows(2) {
            push_interior(&mut u_samples, 0.5 * (pair[0] + pair[1]));
        }
        for &u in extra_u {
            push_interior(&mut u_samples, u);
        }
        u_samples.sort_by(f64::total_cmp);
        let mut deduped = Vec::with_capacity(u_samples.len());
        for u in u_samples {
            if deduped
                .last()
                .is_none_or(|&prev: &f64| u - prev > f64::EPSILON * (1.0 + u.abs()))
            {
                deduped.push(u);
            }
        }
        if deduped.len() < 2 {
            deduped = vec![u_start_unwrapped, u_end_unwrapped];
        } else {
            if let Some(first) = deduped.first_mut() {
                *first = u_start_unwrapped;
            }
            if let Some(last) = deduped.last_mut() {
                *last = u_end_unwrapped;
            }
        }

        let mut pairs = Vec::with_capacity(deduped.len());
        for &u in &deduped {
            pairs.push(self.eval(u, budget)?);
        }

        let start_pair = pairs[0];
        let end_pair = pairs[pairs.len() - 1];

        let mut min_pair = start_pair;
        let mut max_pair = start_pair;
        for &p in &pairs[1..] {
            if p.dist < min_pair.dist {
                min_pair = p;
            }
            if p.dist > max_pair.dist {
                max_pair = p;
            }
        }

        let extremum_gain = |cur: f64| 1e-14 * (1.0 + cur);
        let n = pairs.len();
        for i in 0..n {
            let left = if i > 0 {
                pairs[i - 1].dist
            } else {
                f64::INFINITY
            };
            let right = if i + 1 < n {
                pairs[i + 1].dist
            } else {
                f64::INFINITY
            };
            if pairs[i].dist <= left && pairs[i].dist <= right {
                let lo = deduped[i.saturating_sub(1)];
                let hi = deduped[(i + 1).min(n - 1)];
                if hi > lo {
                    let refined = self.golden_extremum(lo, hi, true, budget)?;
                    if refined.dist + extremum_gain(min_pair.dist) < min_pair.dist {
                        min_pair = refined;
                    }
                }
            }
            let left_max = if i > 0 {
                pairs[i - 1].dist
            } else {
                f64::NEG_INFINITY
            };
            let right_max = if i + 1 < n {
                pairs[i + 1].dist
            } else {
                f64::NEG_INFINITY
            };
            if pairs[i].dist >= left_max && pairs[i].dist >= right_max {
                let lo = deduped[i.saturating_sub(1)];
                let hi = deduped[(i + 1).min(n - 1)];
                if hi > lo {
                    let refined = self.golden_extremum(lo, hi, false, budget)?;
                    if refined.dist > max_pair.dist + extremum_gain(max_pair.dist) {
                        max_pair = refined;
                    }
                }
            }
        }

        // Heuristic chord-guided refinement pass over the dense knot-span grid to catch narrow
        // extrema between interior samples without assuming a strict global Lipschitz constant.
        for k in 0..n.saturating_sub(1) {
            let chord = dist3(pairs[k].pa, pairs[k + 1].pa);
            let lo = deduped[k];
            let hi = deduped[k + 1];
            if hi <= lo {
                continue;
            }
            let lower_bound = 0.5 * (pairs[k].dist + pairs[k + 1].dist - 1.2 * chord);
            if lower_bound < min_pair.dist {
                let refined = self.golden_extremum(lo, hi, true, budget)?;
                if refined.dist + extremum_gain(min_pair.dist) < min_pair.dist {
                    min_pair = refined;
                }
            }
            let upper_bound = 0.5 * (pairs[k].dist + pairs[k + 1].dist + 1.2 * chord);
            if upper_bound > max_pair.dist {
                let refined = self.golden_extremum(lo, hi, false, budget)?;
                if refined.dist > max_pair.dist + extremum_gain(max_pair.dist) {
                    max_pair = refined;
                }
            }
        }

        // Polish minimum via damped 2D Newton when near a transverse crossing or interior minimum.
        let refined_2d =
            self.refine_pair_2d(u_start_unwrapped, u_end_unwrapped, min_pair, budget)?;
        if refined_2d.dist < min_pair.dist {
            min_pair = refined_2d;
        }

        Ok(OverlapInterval {
            u_start: self.map_u(u_start_unwrapped),
            u_end: self.map_u(u_end_unwrapped),
            start_a: start_pair.pa,
            start_b: start_pair.pb,
            end_a: end_pair.pa,
            end_b: end_pair.pb,
            min_distance: min_pair.dist,
            min_a: min_pair.pa,
            min_b: min_pair.pb,
            min_u: min_pair.u,
            min_v: min_pair.v,
            max_distance: max_pair.dist,
            max_a: max_pair.pa,
            max_b: max_pair.pb,
            max_u: max_pair.u,
            max_v: max_pair.v,
        })
    }
}

/// Compute exact curve-to-curve deviation and overlap intervals from `a` onto `b`.
pub fn compute_crv_deviation(
    a: &Nurbs<'_>,
    a_closed: bool,
    b: &Nurbs<'_>,
    b_closed: bool,
) -> Result<CrvDeviationResult, CrvDeviationError> {
    let breaks_a = validate_curve(a)?;
    let breaks_b = validate_curve(b)?;
    let mut budget = EvalBudget::new();

    let (u0, u1) = a.domain();
    let u_span = u1 - u0;
    let span_count = breaks_a.len() - 1;
    let per_span = (MIN_SCAN_SAMPLES.div_ceil(span_count)).max(SCAN_SAMPLES_PER_SPAN);
    let total_samples = span_count.saturating_mul(per_span).min(MAX_SCAN_SAMPLES);
    let effective_per_span = (total_samples / span_count).max(2);

    // Project a budgeted set of B's knot breaks, span midpoints, and uniform samples onto A
    // so short/narrow overlaps falling between uniform scan samples of A are bracketed cleanly.
    let (v0, v1) = b.domain();
    let v_span = v1 - v0;
    let mut b_probe_v = Vec::with_capacity(256);
    b_probe_v.push(v0);
    b_probe_v.push(v1);
    let short_b_thresh = SHORT_SPAN_REL_TOL * v_span;
    for pair in breaks_b.windows(2) {
        if pair[1] - pair[0] <= short_b_thresh {
            b_probe_v.push(pair[0]);
            b_probe_v.push(0.5 * (pair[0] + pair[1]));
            b_probe_v.push(pair[1]);
        }
    }
    let b_stride = (breaks_b.len() / 128).max(1);
    for (idx, &br) in breaks_b.iter().enumerate() {
        if idx % b_stride == 0 {
            b_probe_v.push(br);
            if let Some(&next) = breaks_b.get(idx + 1) {
                b_probe_v.push(0.5 * (br + next));
            }
        }
    }
    for k in 0..=64 {
        b_probe_v.push(v0 + v_span * (k as f64 / 64.0));
    }
    b_probe_v.sort_by(f64::total_cmp);
    b_probe_v.dedup_by(|cur, prev| *cur - *prev <= f64::EPSILON * (1.0 + cur.abs()));
    if b_probe_v.len() > 256 {
        b_probe_v.truncate(256);
        if b_probe_v.last().copied() != Some(v1) {
            b_probe_v.push(v1);
        }
    }

    let mut b_proj_u = Vec::with_capacity(b_probe_v.len());
    for v in b_probe_v {
        let pb = b.point(v);
        if all_finite(&pb) {
            let ca = nearest_with_breaks(a, &breaks_a, u_span, pb, a_closed, &mut budget)?;
            b_proj_u.push(ca.t.clamp(u0, u1));
        }
    }

    let mut scan_u = Vec::with_capacity(span_count * 2 + total_samples + b_proj_u.len() * 3 + 2);
    for pair in breaks_a.windows(2) {
        let (sa, sb) = (pair[0], pair[1]);
        scan_u.push(sa);
        scan_u.push(0.5 * (sa + sb));
        if span_count <= 256 {
            for i in 1..effective_per_span {
                scan_u.push(sa + (sb - sa) * (i as f64 / effective_per_span as f64));
            }
        }
    }
    if span_count > 256 {
        for i in 1..MAX_SCAN_SAMPLES.min(2048) {
            scan_u.push(u0 + u_span * (i as f64 / MAX_SCAN_SAMPLES.min(2048) as f64));
        }
    }
    scan_u.push(u1);
    let nudge = 1e-9 * u_span;
    for &up in &b_proj_u {
        scan_u.push(up);
        scan_u.push((up - nudge).clamp(u0, u1));
        scan_u.push((up + nudge).clamp(u0, u1));
    }
    scan_u.sort_by(f64::total_cmp);
    scan_u.dedup_by(|cur, prev| *cur - *prev <= f64::EPSILON * (1.0 + cur.abs()));
    if scan_u.first().copied() != Some(u0) {
        scan_u.insert(0, u0);
    }
    if scan_u.last().copied() != Some(u1) {
        scan_u.push(u1);
    }

    let mut samples = Vec::with_capacity(scan_u.len());
    for &u in &scan_u {
        samples.push(eval_pair(a, b, &breaks_b, b_closed, u, &mut budget)?);
    }

    let mut raw_intervals: Vec<(f64, f64)> = Vec::new();
    let mut active_start: Option<f64> = if samples[0].in_overlap {
        Some(u0)
    } else {
        None
    };
    let scan_ctx = IntervalEvalCtx {
        a,
        b,
        breaks_b: &breaks_b,
        b_closed,
        u0,
        u_span,
        wrapped: false,
    };
    for w in samples.windows(2) {
        let (s0, s1) = (w[0], w[1]);
        if !s0.in_overlap && s1.in_overlap {
            let entry = bisect_transition(scan_ctx, s0.u, false, s1.u, &mut budget)?;
            active_start = Some(entry);
        } else if s0.in_overlap && !s1.in_overlap {
            let exit = bisect_transition(scan_ctx, s0.u, true, s1.u, &mut budget)?;
            if let Some(start) = active_start.take() {
                raw_intervals.push((start, exit));
            }
        }
    }
    if let Some(start) = active_start.take() {
        raw_intervals.push((start, u1));
    }

    raw_intervals.retain(|&(s, e)| {
        if e <= s {
            return false;
        }
        let pa0 = a.point(s);
        let pa1 = a.point(e);
        let pam = a.point(0.5 * (s + e));
        all_finite(&pa0)
            && all_finite(&pa1)
            && all_finite(&pam)
            && (dist3(pa0, pa1) > ZERO_LEN_TOL || dist3(pa0, pam) > ZERO_LEN_TOL)
    });

    let seam_eps = 1e-12 * u_span;
    let mut interval_specs: Vec<(f64, f64, bool)> = if a_closed && raw_intervals.len() >= 2 {
        let first = raw_intervals[0];
        let last = raw_intervals[raw_intervals.len() - 1];
        if (first.0 - u0).abs() <= seam_eps && (last.1 - u1).abs() <= seam_eps {
            let mut merged = Vec::with_capacity(raw_intervals.len() - 1);
            merged.push((last.0, first.1 + u_span, true));
            for &(s, e) in &raw_intervals[1..raw_intervals.len() - 1] {
                merged.push((s, e, false));
            }
            merged
        } else {
            raw_intervals
                .into_iter()
                .map(|(s, e)| (s, e, false))
                .collect()
        }
    } else {
        raw_intervals
            .into_iter()
            .map(|(s, e)| (s, e, false))
            .collect()
    };

    if interval_specs.len() > MAX_TOTAL_RECORDS {
        interval_specs.truncate(MAX_TOTAL_RECORDS);
    }

    let mut intervals = Vec::with_capacity(interval_specs.len());
    for (s, e, wrapped) in interval_specs {
        let ctx = IntervalEvalCtx {
            a,
            b,
            breaks_b: &breaks_b,
            b_closed,
            u0,
            u_span,
            wrapped,
        };
        intervals.push(ctx.analyze_interval(&breaks_a, &b_proj_u, s, e, &mut budget)?);
    }

    let min_distance = intervals.iter().map(|iv| iv.min_distance).reduce(f64::min);
    let max_distance = intervals.iter().map(|iv| iv.max_distance).reduce(f64::max);

    Ok(CrvDeviationResult {
        intervals,
        min_distance,
        max_distance,
    })
}

fn byte_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if count == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = count.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_disjoint(inputs: &[(usize, usize)], outputs: &[(usize, usize)]) -> bool {
    for (i, &out) in outputs.iter().enumerate() {
        if out.0 == out.1 {
            continue;
        }
        if inputs
            .iter()
            .chain(&outputs[..i])
            .any(|&other| other.0 != other.1 && out.0 < other.1 && other.0 < out.1)
        {
            return false;
        }
    }
    true
}

/// Stable ABI version for `narwhal_pure_core_crv_deviation_v1`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_crv_deviation_abi_version() -> u32 {
    CRV_DEVIATION_ABI_VERSION
}

/// Compute exact curve-to-curve deviation between two openNURBS curves.
///
/// Output layout: `out_intervals` receives `out_count * 32` `f64` values (each interval
/// packed as [`OverlapInterval::to_f64_row`]). Supports two-pass capacity query: when
/// `out_capacity < needed` (including `out_intervals == NULL, out_capacity == 0`), writes
/// `*out_count` and returns [`CRV_DEV_ERR_CAPACITY`] (-3) without writing `out_intervals`.
///
/// # Safety
/// All non-empty input pointers must be valid and aligned for their element counts, `out_count`
/// must be valid and aligned for one `usize`, and `out_intervals` must be valid and aligned for
/// `out_capacity * 32` `f64` values when `out_capacity > 0`. Overlapping input/output spans are
/// detected and rejected with [`CRV_DEV_ERR_OVERLAP`] before any inputs are read or outputs
/// are written.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_crv_deviation_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    out_intervals: *mut f64,
    out_capacity: usize,
    out_count: *mut usize,
) -> i32 {
    if out_count.is_null() {
        return CRV_DEV_ERR_NULL;
    }
    let Some(out_count_range) = byte_range(out_count, 1) else {
        return CRV_DEV_ERR_NULL;
    };
    if out_capacity > MAX_TOTAL_RECORDS
        || cv_count_a > MAX_TOTAL_RECORDS
        || cv_count_b > MAX_TOTAL_RECORDS
        || knot_count_a > MAX_TOTAL_RECORDS + nearest::MAX_ORDER
        || knot_count_b > MAX_TOTAL_RECORDS + nearest::MAX_ORDER
    {
        return CRV_DEV_ERR_INPUT;
    }
    let Some(out_f64_len) = out_capacity.checked_mul(INTERVAL_STRIDE_F64) else {
        return CRV_DEV_ERR_INPUT;
    };
    let Some(cvs_a_len) = cv_count_a.checked_mul(CV_STRIDE) else {
        return CRV_DEV_ERR_INPUT;
    };
    let Some(cvs_b_len) = cv_count_b.checked_mul(CV_STRIDE) else {
        return CRV_DEV_ERR_INPUT;
    };
    if out_capacity > 0 && out_intervals.is_null() {
        return CRV_DEV_ERR_NULL;
    }
    let (Some(ka_r), Some(ca_r), Some(kb_r), Some(cb_r), Some(out_r)) = (
        byte_range(knots_a, knot_count_a),
        byte_range(cvs_a, cvs_a_len),
        byte_range(knots_b, knot_count_b),
        byte_range(cvs_b, cvs_b_len),
        byte_range(out_intervals, out_f64_len),
    ) else {
        return CRV_DEV_ERR_NULL;
    };
    if !ranges_disjoint(&[ka_r, ca_r, kb_r, cb_r], &[out_count_range, out_r]) {
        return CRV_DEV_ERR_OVERLAP;
    }
    if rational_a > 1 || closed_a > 1 || rational_b > 1 || closed_b > 1 {
        return CRV_DEV_ERR_INPUT;
    }
    let (Some(ka), Some(ca), Some(kb), Some(cb)) = (
        crate::checked_slice(knots_a, knot_count_a),
        crate::checked_slice(cvs_a, cvs_a_len),
        crate::checked_slice(knots_b, knot_count_b),
        crate::checked_slice(cvs_b, cvs_b_len),
    ) else {
        return CRV_DEV_ERR_NULL;
    };
    if !all_finite(ka) || !all_finite(ca) || !all_finite(kb) || !all_finite(cb) {
        return CRV_DEV_ERR_INPUT;
    }
    let (Some(nurbs_a), Some(nurbs_b)) = (
        Nurbs::new(order_a, ka, ca, rational_a == 1),
        Nurbs::new(order_b, kb, cb, rational_b == 1),
    ) else {
        return CRV_DEV_ERR_INPUT;
    };

    let result = match compute_crv_deviation(&nurbs_a, closed_a == 1, &nurbs_b, closed_b == 1) {
        Ok(res) => res,
        Err(err) => return err.code(),
    };
    let needed = result.intervals.len();
    if needed > MAX_TOTAL_RECORDS {
        return CRV_DEV_ERR_INPUT;
    }
    // SAFETY: `out_count` was validated non-null, aligned, non-wrapping, and disjoint above.
    unsafe { ptr::write(out_count, needed) };
    if out_capacity < needed {
        return CRV_DEV_ERR_CAPACITY;
    }
    for (idx, iv) in result.intervals.iter().enumerate() {
        let row = iv.to_f64_row();
        // SAFETY: `out_intervals` covers `out_capacity * INTERVAL_STRIDE_F64` disjoint f64s.
        unsafe {
            ptr::copy_nonoverlapping(
                row.as_ptr(),
                out_intervals.add(idx * INTERVAL_STRIDE_F64),
                INTERVAL_STRIDE_F64,
            );
        }
    }
    CRV_DEV_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};
    use std::mem::MaybeUninit;

    fn line_nurbs(a: [f64; 3], b: [f64; 3]) -> (Vec<f64>, Vec<f64>) {
        (
            vec![0.0, 1.0],
            vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        )
    }

    fn circle_nurbs(r: f64) -> (Vec<f64>, Vec<f64>) {
        let h = 0.5 * PI;
        let knots = vec![0.0, 0.0, h, h, PI, PI, 3.0 * h, 3.0 * h, 2.0 * PI, 2.0 * PI];
        let w = FRAC_1_SQRT_2;
        let pts = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, w),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, w),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, w),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, w),
            (1.0, 0.0, 1.0),
        ];
        let cvs = pts
            .iter()
            .flat_map(|&(x, y, wt)| [r * x * wt, r * y * wt, 0.0, wt])
            .collect();
        (knots, cvs)
    }

    #[test]
    fn concentric_circles_report_exact_radial_gap() {
        let (ka, ca) = circle_nurbs(10.0);
        let (kb, cb) = circle_nurbs(10.5);
        let a = Nurbs::new(3, &ka, &ca, true).unwrap();
        let b = Nurbs::new(3, &kb, &cb, true).unwrap();
        let res = compute_crv_deviation(&a, true, &b, true).unwrap();
        assert_eq!(res.intervals.len(), 1);
        let iv = &res.intervals[0];
        assert!(
            (iv.min_distance - 0.5).abs() < 1e-12,
            "min={}",
            iv.min_distance
        );
        assert!(
            (iv.max_distance - 0.5).abs() < 1e-12,
            "max={}",
            iv.max_distance
        );
        assert!((res.min_distance.unwrap() - 0.5).abs() < 1e-12);
        assert!((res.max_distance.unwrap() - 0.5).abs() < 1e-12);
    }

    #[test]
    fn parallel_offset_lines_report_exact_two() {
        let (ka, ca) = line_nurbs([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        let (kb, cb) = line_nurbs([0.0, 2.0, 0.0], [10.0, 2.0, 0.0]);
        let a = Nurbs::new(2, &ka, &ca, false).unwrap();
        let b = Nurbs::new(2, &kb, &cb, false).unwrap();
        let res = compute_crv_deviation(&a, false, &b, false).unwrap();
        assert_eq!(res.intervals.len(), 1);
        let iv = &res.intervals[0];
        assert!((iv.min_distance - 2.0).abs() < 1e-12);
        assert!((iv.max_distance - 2.0).abs() < 1e-12);
        assert!(dist3(iv.start_a, [0.0, 0.0, 0.0]) < 1e-12);
        assert!(dist3(iv.end_a, [10.0, 0.0, 0.0]) < 1e-12);
    }

    #[test]
    fn crossing_curves_report_zero_min() {
        let (ka, ca) = line_nurbs([-5.0, -1.0, 0.0], [5.0, 1.0, 0.0]);
        let (kb, cb) = line_nurbs([-5.0, 1.0, 0.0], [5.0, -1.0, 0.0]);
        let a = Nurbs::new(2, &ka, &ca, false).unwrap();
        let b = Nurbs::new(2, &kb, &cb, false).unwrap();
        let res = compute_crv_deviation(&a, false, &b, false).unwrap();
        assert_eq!(res.intervals.len(), 1);
        let iv = &res.intervals[0];
        assert!(iv.min_distance < 1e-12, "min={}", iv.min_distance);
        assert!(dist3(iv.min_a, [0.0, 0.0, 0.0]) < 1e-11);
        assert!(dist3(iv.min_b, [0.0, 0.0, 0.0]) < 1e-11);
    }

    #[test]
    fn degenerate_curve_refused_without_panic() {
        let (ka, ca) = line_nurbs([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]);
        let (kb, cb) = line_nurbs([0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
        let a = Nurbs::new(2, &ka, &ca, false).unwrap();
        let b = Nurbs::new(2, &kb, &cb, false).unwrap();
        assert_eq!(
            compute_crv_deviation(&a, false, &b, false),
            Err(CrvDeviationError::DegenerateCurve)
        );
    }

    #[test]
    fn ffi_maybe_uninit_capacity_ok_and_overlap_checks() {
        assert_eq!(narwhal_pure_core_crv_deviation_abi_version(), 1);
        let (ka, ca) = circle_nurbs(10.0);
        let (kb, cb) = circle_nurbs(10.5);
        let mut count = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_crv_deviation_v1(
                3,
                ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                ca.len() / 4,
                1,
                1,
                3,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                cb.len() / 4,
                1,
                1,
                ptr::null_mut(),
                0,
                count.as_mut_ptr(),
            )
        };
        assert_eq!(rc, CRV_DEV_ERR_CAPACITY);
        let needed = unsafe { count.assume_init() };
        assert_eq!(needed, 1);

        let mut buf = vec![MaybeUninit::<f64>::uninit(); needed * INTERVAL_STRIDE_F64];
        let mut written = MaybeUninit::<usize>::uninit();
        let rc2 = unsafe {
            narwhal_pure_core_crv_deviation_v1(
                3,
                ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                ca.len() / 4,
                1,
                1,
                3,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                cb.len() / 4,
                1,
                1,
                buf.as_mut_ptr().cast::<f64>(),
                needed,
                written.as_mut_ptr(),
            )
        };
        assert_eq!(rc2, CRV_DEV_OK);
        assert_eq!(unsafe { written.assume_init() }, 1);
        let min_d = unsafe { buf[2].assume_init() };
        let max_d = unsafe { buf[3].assume_init() };
        assert!((min_d - 0.5).abs() < 1e-12);
        assert!((max_d - 0.5).abs() < 1e-12);

        // Overlap rejection: out_intervals overlaps input knots_a.
        let mut overlap_ka = ka.clone();
        overlap_ka.resize(INTERVAL_STRIDE_F64, 0.0);
        let rc_ov = unsafe {
            narwhal_pure_core_crv_deviation_v1(
                3,
                overlap_ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                ca.len() / 4,
                1,
                1,
                3,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                cb.len() / 4,
                1,
                1,
                overlap_ka.as_mut_ptr(),
                1,
                written.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ov, CRV_DEV_ERR_OVERLAP);
    }
}
