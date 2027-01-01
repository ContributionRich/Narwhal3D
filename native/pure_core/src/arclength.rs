//! Arc length and point at arc length (`native_arclength.PreparedLength.parameter_at`).
//!
//! Mirrors the retired `arclength._invert` on a prepared table: the range check and
//! clamps, the linear-in-t seed, and up to 60 bisection-guarded Newton steps on
//! `length_to(t) - s`, where `length_to` is one prefix sum of the table plus the
//! Gauss-Legendre integral of the partial span (`_length_to`, `_gauss_span`), or near an
//! end `length_of` itself, and the Newton slope is `|C'(t)|` (`_speed`). The curve is
//! evaluated with its class's port of openNURBS (`DerivativeAt(t, 1)`), and every
//! arithmetic step repeats the Python's order, so each parameter is bit-identical to the
//! retired route's (frozen on Linux/glibc). The arithmetic is `+ - * /` and `sqrt` only.
//!
//! `narwhal_pure_core_curve_length_table_record_v1` measures a curve, or a range of it,
//! and makes that table; the host only carries it to the inversion, which takes the table
//! and the Gauss-Legendre rule as given.
//! `narwhal_pure_core_parameters_at_lengths` (NURBS arrays) hands a length outside the
//! curve or the end branch back as PYTHON; the record export the host uses answers the
//! end branch and marks an outside length OUTSIDE for the host to refuse by name. The
//! parameters are positions along an existing curve; this never creates or changes
//! document geometry.
use crate::detmath::DetMath;

use std::mem::size_of;
use std::sync::OnceLock;

use crate::nearest::{Nurbs, MAX_ORDER};
use crate::nearest_record::{self, Eval, Shape};
use crate::python_norm::dist3;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
/// `arclength._PARAM_EPS`.
pub(crate) const PARAM_EPS: f64 = 1e-12;
/// `arclength._GL_ORDER`: 24-point Gauss-Legendre rule per smooth knot span.
pub(crate) const GL_ORDER: usize = 24;
const NEWTON_STEPS: usize = 60;

/// Classified reason why a NURBS curve's exact arc length was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum CurveLengthRefusal {
    InvalidOrderOrCvCount = -10,
    InvalidKnotCount = -11,
    NonFiniteKnot = -12,
    NonMonotoneKnots = -13,
    ExcessiveKnotMultiplicity = -14,
    NonFiniteControlPoint = -15,
    NonPositiveWeight = -16,
    DegenerateDomain = -17,
    NonFiniteDerivative = -18,
    NonFiniteLength = -19,
}

impl CurveLengthRefusal {
    /// Human-readable refusal reason reported by `analysis.curve_length` and `Length`.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::InvalidOrderOrCvCount => "invalid order or control point count",
            Self::InvalidKnotCount => "invalid knot vector length",
            Self::NonFiniteKnot => "non-finite knot",
            Self::NonMonotoneKnots => "non-monotone knots",
            Self::ExcessiveKnotMultiplicity => "excessive knot multiplicity",
            Self::NonFiniteControlPoint => "non-finite control point",
            Self::NonPositiveWeight => "non-positive weight",
            Self::DegenerateDomain => "degenerate domain",
            Self::NonFiniteDerivative => "non-finite derivative",
            Self::NonFiniteLength => "non-finite arc length",
        }
    }

    /// Decode a C ABI status code returned by `narwhal_pure_core_nurbs_length`.
    pub const fn from_code(code: i32) -> Option<Self> {
        match code {
            -10 => Some(Self::InvalidOrderOrCvCount),
            -11 => Some(Self::InvalidKnotCount),
            -12 => Some(Self::NonFiniteKnot),
            -13 => Some(Self::NonMonotoneKnots),
            -14 => Some(Self::ExcessiveKnotMultiplicity),
            -15 => Some(Self::NonFiniteControlPoint),
            -16 => Some(Self::NonPositiveWeight),
            -17 => Some(Self::DegenerateDomain),
            -18 => Some(Self::NonFiniteDerivative),
            -19 => Some(Self::NonFiniteLength),
            _ => None,
        }
    }
}

/// Validate openNURBS NURBS invariants without running quadrature.
pub(crate) fn validate_nurbs_inputs(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
) -> Result<(usize, f64, f64), CurveLengthRefusal> {
    if !(2..=MAX_ORDER).contains(&order) || !cvs.len().is_multiple_of(CV_STRIDE) {
        return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
    }
    let cv_count = cvs.len() / CV_STRIDE;
    if cv_count < order || cv_count > MAX_CVS {
        return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
    }
    let expected_knots = cv_count
        .checked_add(order)
        .and_then(|v| v.checked_sub(2))
        .ok_or(CurveLengthRefusal::InvalidKnotCount)?;
    if knots.len() != expected_knots {
        return Err(CurveLengthRefusal::InvalidKnotCount);
    }
    if knots.iter().any(|k| !k.is_finite()) {
        return Err(CurveLengthRefusal::NonFiniteKnot);
    }
    if knots.windows(2).any(|w| w[1] < w[0]) {
        return Err(CurveLengthRefusal::NonMonotoneKnots);
    }
    let t0 = knots[order - 2];
    let t1 = knots[cv_count - 1];
    if !t0.is_finite() || !t1.is_finite() || t1 - t0 <= PARAM_EPS {
        return Err(CurveLengthRefusal::DegenerateDomain);
    }
    let max_mult = order - 1;
    let mut run = 1usize;
    for w in knots.windows(2) {
        if w[1] == w[0] {
            run += 1;
            if run > max_mult {
                return Err(CurveLengthRefusal::ExcessiveKnotMultiplicity);
            }
        } else {
            run = 1;
        }
    }
    for cv in cvs.chunks_exact(CV_STRIDE) {
        if !cv.iter().all(|v| v.is_finite()) {
            return Err(CurveLengthRefusal::NonFiniteControlPoint);
        }
        if cv[3] <= 0.0 {
            return Err(CurveLengthRefusal::NonPositiveWeight);
        }
    }
    Ok((cv_count, t0, t1))
}

/// OURS: a knot span is halved while one 24-point rule differs from two on its halves by
/// more than this share of the curve's length; one rule alone was up to 3.9e-4 of the length
/// off on sharply bending splines. Spans it measures well keep their bits.
const SPAN_SPLIT_TOL: f64 = 1e-9;
/// OURS: the halves of a split span converge to this finer share.
const SPAN_CONVERGED_TOL: f64 = 1e-12;
/// OURS: halvings of one knot span; a cusp's piece is then 1/4096 of its span.
const SPAN_SPLIT_DEPTH: usize = 12;

/// The length of `[lo, hi]`, whose 24-point integral is `whole`, halved until it converges.
fn converged_span<F: Fn(f64, f64) -> Option<f64>>(
    (lo, hi, whole): (f64, f64, f64),
    total: f64,
    depth: usize,
    integral: &F,
) -> Option<f64> {
    let mid = 0.5 * (lo + hi);
    if depth == SPAN_SPLIT_DEPTH || !(lo < mid && mid < hi) {
        return Some(whole);
    }
    let (left, right) = (integral(lo, mid)?, integral(mid, hi)?);
    let share = if depth == 0 {
        SPAN_SPLIT_TOL
    } else {
        SPAN_CONVERGED_TOL
    };
    if (left + right - whole).abs() <= total * share {
        return Some(whole);
    }
    Some(
        converged_span((lo, mid, left), total, depth + 1, integral)?
            + converged_span((mid, hi, right), total, depth + 1, integral)?,
    )
}

/// Exact-to-tolerance arc length of an openNURBS NURBS curve by 24-point Gauss-Legendre
/// quadrature per knot span, split where one rule has not converged, refusing invalid or
/// degenerate curves with a classified reason.
pub fn nurbs_curve_length(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<f64, CurveLengthRefusal> {
    let (_cv_count, t0, t1) = validate_nurbs_inputs(order, knots, cvs)?;
    let curve =
        Nurbs::new(order, knots, cvs, rational).ok_or(CurveLengthRefusal::InvalidOrderOrCvCount)?;
    let eps = (t1 - t0) * PARAM_EPS;
    let mut cuts = Vec::with_capacity(knots.len() + 2);
    cuts.push(t0);
    for &k in knots {
        if t0 + eps < k && k < t1 - eps && k - cuts[cuts.len() - 1] > eps {
            cuts.push(k);
        }
    }
    cuts.push(t1);
    let (nodes, weights) = *gauss_legendre_24();
    let integral = |lo: f64, hi: f64| -> Option<f64> {
        let half = 0.5 * (hi - lo);
        let mid = 0.5 * (hi + lo);
        let mut acc = 0.0_f64;
        for (&x, &w) in nodes.iter().zip(&weights) {
            let [_, v] = curve.point_and_tangent(mid + half * x);
            let speed = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if !speed.is_finite() {
                return None;
            }
            acc += w * speed;
        }
        Some(half * acc)
    };
    let spans = cuts
        .windows(2)
        .map(|w| Some((w[0], w[1], integral(w[0], w[1])?)))
        .collect::<Option<Vec<_>>>()
        .ok_or(CurveLengthRefusal::NonFiniteDerivative)?;
    let estimate: f64 = spans.iter().map(|s| s.2).sum();
    let mut total = 0.0_f64;
    for span in spans {
        total += converged_span(span, estimate, 0, &integral)
            .ok_or(CurveLengthRefusal::NonFiniteDerivative)?;
    }
    if !total.is_finite() || total < 0.0 {
        return Err(CurveLengthRefusal::NonFiniteLength);
    }
    Ok(total)
}

fn spans_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a_start = a as usize;
    let b_start = b as usize;
    let Some(a_end) = a_start.checked_add(a_bytes) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_bytes) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

/// Sum the exact arc lengths of one or more openNURBS NURBS segments in Rust.
///
/// Uses Neumaier compensated summation across segments so multi-segment `PolyCurve`
/// totals stay accurate, refusing any invalid segment with its classified
/// [`CurveLengthRefusal`] reason and refusing a non-finite total.
pub fn nurbs_curves_length_sum(
    orders: &[usize],
    knot_counts: &[usize],
    knots: &[f64],
    cv_counts: &[usize],
    cvs: &[f64],
    rationals: &[u8],
) -> Result<f64, CurveLengthRefusal> {
    let seg_count = orders.len();
    if seg_count == 0
        || knot_counts.len() != seg_count
        || cv_counts.len() != seg_count
        || rationals.len() != seg_count
    {
        return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
    }
    let mut knot_off = 0usize;
    let mut cv_off = 0usize;
    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    for i in 0..seg_count {
        let kc = knot_counts[i];
        let cc = cv_counts[i];
        let rat = rationals[i];
        if rat > 1 {
            return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
        }
        let Some(k_end) = knot_off.checked_add(kc) else {
            return Err(CurveLengthRefusal::InvalidKnotCount);
        };
        let Some(cv_floats) = cc.checked_mul(CV_STRIDE) else {
            return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
        };
        let Some(c_end) = cv_off.checked_add(cv_floats) else {
            return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
        };
        if k_end > knots.len() {
            return Err(CurveLengthRefusal::InvalidKnotCount);
        }
        if c_end > cvs.len() {
            return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
        }
        let seg_len = nurbs_curve_length(
            orders[i],
            &knots[knot_off..k_end],
            &cvs[cv_off..c_end],
            rat == 1,
        )?;
        let t = sum + seg_len;
        if sum.abs() >= seg_len.abs() {
            comp += (sum - t) + seg_len;
        } else {
            comp += (seg_len - t) + sum;
        }
        sum = t;
        knot_off = k_end;
        cv_off = c_end;
    }
    if knot_off != knots.len() {
        return Err(CurveLengthRefusal::InvalidKnotCount);
    }
    if cv_off != cvs.len() {
        return Err(CurveLengthRefusal::InvalidOrderOrCvCount);
    }
    let total = sum + comp;
    if !total.is_finite() || total < 0.0 {
        return Err(CurveLengthRefusal::NonFiniteLength);
    }
    Ok(total)
}

/// Exact arc-length sum of one or more openNURBS NURBS segments with classified refusal codes.
///
/// Returns `0` and writes the exact sum to `out_length` on success.
/// Returns `ERR_NULL` (`-1`) on invalid/null/misaligned pointers, `ERR_INPUT` (`-2`) on
/// empty segment list or overlapping buffers, or a [`CurveLengthRefusal`] code (`-10..=-19`)
/// on refusal. On any non-zero return, `out_length` is never written.
///
/// # Safety
/// `orders`, `knot_counts`, `cv_counts`, and `rationals` must each be readable for `seg_count`
/// elements; `knots` for `total_knots` `f64` values; `cvs` for `total_cvs * 4` `f64` values;
/// and `out_length` must be writable for 1 `f64` value in a buffer disjoint from all inputs.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_length_sum(
    seg_count: usize,
    orders: *const usize,
    knot_counts: *const usize,
    knots: *const f64,
    total_knots: usize,
    cv_counts: *const usize,
    cvs: *const f64,
    total_cvs: usize,
    rationals: *const u8,
    out_length: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(out_length.cast_const(), 1) {
        return ERR_NULL;
    }
    if seg_count == 0 {
        return ERR_INPUT;
    }
    let Some(cv_len) = total_cvs.checked_mul(CV_STRIDE) else {
        return CurveLengthRefusal::InvalidOrderOrCvCount as i32;
    };
    if !crate::raw_span_is_valid(orders, seg_count)
        || !crate::raw_span_is_valid(knot_counts, seg_count)
        || !crate::raw_span_is_valid(knots, total_knots)
        || !crate::raw_span_is_valid(cv_counts, seg_count)
        || !crate::raw_span_is_valid(cvs, cv_len)
        || !crate::raw_span_is_valid(rationals, seg_count)
    {
        return ERR_NULL;
    }
    let out_ro = out_length.cast_const();
    if spans_overlap(orders, seg_count, out_ro, 1)
        || spans_overlap(knot_counts, seg_count, out_ro, 1)
        || spans_overlap(knots, total_knots, out_ro, 1)
        || spans_overlap(cv_counts, seg_count, out_ro, 1)
        || spans_overlap(cvs, cv_len, out_ro, 1)
        || spans_overlap(rationals, seg_count, out_ro, 1)
    {
        return ERR_INPUT;
    }
    let (
        Some(orders_s),
        Some(kcounts_s),
        Some(knots_s),
        Some(cvcounts_s),
        Some(cvs_s),
        Some(rats_s),
    ) = (
        unsafe { crate::checked_slice(orders, seg_count) },
        unsafe { crate::checked_slice(knot_counts, seg_count) },
        unsafe { crate::checked_slice(knots, total_knots) },
        unsafe { crate::checked_slice(cv_counts, seg_count) },
        unsafe { crate::checked_slice(cvs, cv_len) },
        unsafe { crate::checked_slice(rationals, seg_count) },
    )
    else {
        return ERR_NULL;
    };
    match nurbs_curves_length_sum(orders_s, kcounts_s, knots_s, cvcounts_s, cvs_s, rats_s) {
        Ok(total) => {
            // Safety: `out_length` is validated as aligned, non-null, and disjoint from inputs.
            unsafe { out_length.write(total) };
            0
        }
        Err(refusal) => refusal as i32,
    }
}

/// Exact arc length of an openNURBS NURBS curve with classified refusal codes.
///
/// Returns `0` and writes the exact length to `out_length` on success.
/// Returns `ERR_NULL` (`-1`) on invalid/null/misaligned pointers, `ERR_INPUT` (`-2`) on
/// overlapping buffers, or a [`CurveLengthRefusal`] code (`-10..=-19`) on refusal.
/// On any non-zero return, `out_length` is never written.
///
/// # Safety
/// `knots` must be readable for `knot_count` `f64` values, `cvs` for `cv_count * 4` `f64`
/// values, and `out_length` must be writable for 1 `f64` value in a disjoint buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_length(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    out_length: *mut f64,
) -> i32 {
    if !crate::raw_span_is_valid(out_length.cast_const(), 1) {
        return ERR_NULL;
    }
    let Some(cv_len) = cv_count.checked_mul(CV_STRIDE) else {
        return CurveLengthRefusal::InvalidOrderOrCvCount as i32;
    };
    if !crate::raw_span_is_valid(knots, knot_count) || !crate::raw_span_is_valid(cvs, cv_len) {
        return ERR_NULL;
    }
    if spans_overlap(knots, knot_count, out_length.cast_const(), 1)
        || spans_overlap(cvs, cv_len, out_length.cast_const(), 1)
    {
        return ERR_INPUT;
    }
    if rational > 1 {
        return CurveLengthRefusal::InvalidOrderOrCvCount as i32;
    }
    let (Some(curve_knots), Some(cv_values)) =
        (unsafe { crate::checked_slice(knots, knot_count) }, unsafe {
            crate::checked_slice(cvs, cv_len)
        })
    else {
        return ERR_NULL;
    };
    match nurbs_curve_length(order, curve_knots, cv_values, rational == 1) {
        Ok(length) => {
            // Safety: `out_length` is validated as aligned, non-null, and disjoint from inputs.
            unsafe { out_length.write(length) };
            0
        }
        Err(refusal) => refusal as i32,
    }
}

/// Per-length status: answered here.
pub const DONE: u8 = 0;
/// Per-length status: the Python must answer (a refusal, or the end branch).
pub const PYTHON: u8 = 1;
/// Per-length status of the record export: the length is outside the curve, which the
/// host refuses by name (`_invert`'s ValueError).
pub const OUTSIDE: u8 = 2;
/// The record export: not a 3-D curve record read here.
const NOT_RECOGNISED: i32 = 1;
const MAX_RECORD: usize = 1 << 28;

/// The curve whose speed is integrated: a NURBS curve from arrays, or any curve read from
/// its record (`DerivativeAt(t, 1)` through its class's own evaluator).
enum Speed<'c, 'a> {
    Nurbs(&'c Nurbs<'a>),
    Record(&'c Eval<'a>),
    /// A record openNURBS would not evaluate (a domain that does not increase): only the
    /// lengths that need no evaluation (the ends, outside) are answered.
    Unevaluated,
}

/// Python `max(a, b)`: `a` unless `b > a`.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Python `min(a, b)`: `a` unless `b < a`.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// `bisect.bisect_left`.
fn bisect_left(values: &[f64], x: f64) -> usize {
    values.partition_point(|&v| v < x)
}

struct Prepared<'c, 'a> {
    curve: Speed<'c, 'a>,
    /// The table's total is a closed form (a line's chord, an arc's radius times
    /// angle), which `length_of` returns for the whole curve; else the span sum.
    exact: bool,
    /// Answer `_length_to`'s end branch here (`length_of`) rather than hand it back.
    end_branch: bool,
    t0: f64,
    t1: f64,
    knots: &'c [f64],
    cum: &'c [f64],
    total: f64,
    nodes: &'c [f64],
    weights: &'c [f64],
}

/// `_gauss_span`: Gauss-Legendre integral of `speed(t)` on `[lo, hi]`.
pub(crate) fn gauss_span_with<F: Fn(f64) -> Option<f64>>(
    lo: f64,
    hi: f64,
    nodes: &[f64],
    weights: &[f64],
    speed: F,
) -> Option<f64> {
    let half = 0.5 * (hi - lo);
    let mid = 0.5 * (hi + lo);
    let mut acc = 0.0;
    for (&x, &w) in nodes.iter().zip(weights) {
        acc += w * speed(mid + half * x)?;
    }
    let out = half * acc;
    out.is_finite().then_some(out)
}

/// Integrate `speed(t)` over `[a, b]`, splitting at sorted `interior_knots` so
/// quadrature never straddles a knot or polycurve joint.
pub(crate) fn integrate_speed_spans<F: Fn(f64) -> Option<f64>>(
    a: f64,
    b: f64,
    interior_knots: &[f64],
    nodes: &[f64],
    weights: &[f64],
    speed: F,
) -> Option<f64> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    if hi - lo <= PARAM_EPS {
        return Some(0.0);
    }
    let mut total = 0.0;
    let mut prev = lo;
    for &k in interior_knots {
        if k > lo + PARAM_EPS && k < hi - PARAM_EPS && k > prev + PARAM_EPS {
            total += gauss_span_with(prev, k, nodes, weights, &speed)?;
            prev = k;
        }
    }
    total += gauss_span_with(prev, hi, nodes, weights, &speed)?;
    total.is_finite().then_some(total)
}

impl Speed<'_, '_> {
    /// `|C'(t)|`, `None` where openNURBS cannot evaluate.
    fn at(&self, t: f64) -> Option<f64> {
        let v = match self {
            Speed::Nurbs(c) => c.point_and_tangent(t)[1],
            Speed::Record(e) => e.evaluate(t, 1)[1],
            Speed::Unevaluated => return None,
        };
        let s = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        s.is_finite().then_some(s)
    }
}

impl Prepared<'_, '_> {
    /// `_speed`.
    fn speed(&self, t: f64) -> Option<f64> {
        self.curve.at(t)
    }

    /// `_gauss_span`.
    fn gauss_span(&self, lo: f64, hi: f64) -> Option<f64> {
        gauss_span_with(lo, hi, self.nodes, self.weights, |t| self.speed(t))
    }

    /// The table's `cuts[k]`: `[t0] + knots + [t1]`.
    fn cut(&self, k: usize) -> f64 {
        if k == 0 {
            self.t0
        } else {
            self.knots[k - 1]
        }
    }

    /// `length_of(curve, t0, t)` for the curve on `[t0, t1]`: zero for an empty
    /// interval, the analytic total for the whole curve, else the Gauss integrals of the
    /// spans between the interior knots inside it, summed from zero in order.
    fn length_of(&self, b: f64) -> Option<f64> {
        let (mut a, mut b) = (self.t0, b);
        if b < a {
            std::mem::swap(&mut a, &mut b);
        }
        if b - a <= PARAM_EPS {
            return Some(0.0);
        }
        let whole = (a - self.t0).abs() <= PARAM_EPS && (b - self.t1).abs() <= PARAM_EPS;
        if whole && self.exact {
            return Some(self.total);
        }
        let mut cuts = vec![a];
        cuts.extend(
            self.knots
                .iter()
                .copied()
                .filter(|&k| a + PARAM_EPS < k && k < b - PARAM_EPS),
        );
        cuts.push(b);
        let mut total = 0.0;
        for w in cuts.windows(2) {
            total += self.gauss_span(w[0], w[1])?;
        }
        Some(total)
    }

    /// `_length_to`; `None` for its end branch unless this call answers it.
    fn length_to(&self, t: f64) -> Option<f64> {
        if !(t - self.t0 > PARAM_EPS && (t - self.t1).abs() > PARAM_EPS) {
            return if self.end_branch {
                self.length_of(t)
            } else {
                None
            };
        }
        let k = bisect_left(self.knots, t - PARAM_EPS);
        Some(self.cum[k] + self.gauss_span(self.cut(k), t)?)
    }

    /// `_invert`; `None` where the Python must answer.
    fn invert(&self, s: f64, tol: f64) -> Option<f64> {
        let total = self.total;
        if s < -tol || s > total + tol {
            return None; // the Python raises ValueError, by name
        }
        let s = py_min(py_max(s, 0.0), total);
        if s <= tol {
            return Some(self.t0);
        }
        if s >= total - tol {
            return Some(self.t1);
        }
        let (mut lo, mut hi) = (self.t0, self.t1);
        let mut t = self.t0 + (self.t1 - self.t0) * (s / total);
        for _ in 0..NEWTON_STEPS {
            let f = self.length_to(t)? - s;
            if f.abs() <= tol * 1e-3 {
                break;
            }
            if f > 0.0 {
                hi = t;
            } else {
                lo = t;
            }
            let speed = self.speed(t)?;
            let step = if speed > PARAM_EPS {
                t - f / speed
            } else {
                0.5 * (lo + hi)
            };
            t = if lo < step && step < hi {
                step
            } else {
                0.5 * (lo + hi)
            };
        }
        Some(t)
    }
    /// Domain-aware arc length to `t` for interior station inversion.
    fn length_to_interior(&self, t: f64, eps: f64) -> Option<f64> {
        if t <= self.t0 + eps {
            return Some(0.0);
        }
        if t >= self.t1 - eps {
            return Some(self.total);
        }
        let k = bisect_left(self.knots, t - eps);
        Some(self.cum[k] + self.gauss_span(self.cut(k), t)?)
    }

    /// Invert an interior arc-length target `0 < s < total` without snapping to endpoints.
    fn invert_interior(&self, s: f64, tol: f64, eps: f64) -> Option<f64> {
        let total = self.total;
        if !total.is_finite() || total <= 0.0 {
            return Some(self.t0 + (self.t1 - self.t0) * 0.5);
        }
        let stop = (tol * 1e-3).min(total * 1e-9).max(1e-15);
        let (mut lo, mut hi) = (self.t0, self.t1);
        let mut t = self.t0 + (self.t1 - self.t0) * (s / total);
        for _ in 0..NEWTON_STEPS {
            let f = self.length_to_interior(t, eps)? - s;
            if f.abs() <= stop {
                break;
            }
            if f > 0.0 {
                hi = t;
            } else {
                lo = t;
            }
            let speed = self.speed(t)?;
            let step = if speed > PARAM_EPS {
                t - f / speed
            } else {
                0.5 * (lo + hi)
            };
            t = if lo < step && step < hi {
                step
            } else {
                0.5 * (lo + hi)
            };
        }
        t.is_finite().then_some(t)
    }
}

/// 24-point Gauss-Legendre rule on `[-1, 1]`, matching `arclength._gauss_legendre(24)`.
pub(crate) fn gauss_legendre_24() -> &'static ([f64; GL_ORDER], [f64; GL_ORDER]) {
    static RULE: OnceLock<([f64; GL_ORDER], [f64; GL_ORDER])> = OnceLock::new();
    RULE.get_or_init(|| {
        let mut nodes = [0.0; GL_ORDER];
        let mut weights = [0.0; GL_ORDER];
        let nf = GL_ORDER as f64;
        for i in 0..GL_ORDER {
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (nf + 0.5)).dcos();
            let mut dp = 0.0;
            for _ in 0..100 {
                let (mut p0, mut p1) = (1.0, 0.0);
                for k in 1..=GL_ORDER {
                    let kf = k as f64;
                    let next = ((2.0 * kf - 1.0) * x * p0 - (kf - 1.0) * p1) / kf;
                    p1 = p0;
                    p0 = next;
                }
                dp = nf * (x * p0 - p1) / (x * x - 1.0);
                let dx = p0 / dp;
                x -= dx;
                if dx.abs() <= 1e-15 {
                    break;
                }
            }
            nodes[i] = x;
            weights[i] = 2.0 / ((1.0 - x * x) * dp * dp);
        }
        (nodes, weights)
    })
}

/// The arc-length table of one NURBS curve: the Gauss-Legendre integral of every knot span
/// (the retired `arclength._prepare`), prepared once for many parameter queries.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcLengthTable {
    t0: f64,
    t1: f64,
    interior: Vec<f64>,
    cum: Vec<f64>,
    total: f64,
}

impl ArcLengthTable {
    /// `None` when the domain is not finite and increasing or a span does not integrate.
    pub fn new(curve: &Nurbs<'_>) -> Option<Self> {
        let (t0, t1) = curve.domain();
        if !t0.is_finite() || !t1.is_finite() || t1 < t0 {
            return None;
        }
        let span = t1 - t0;
        let eps = if span > 0.0 {
            (span * PARAM_EPS).min(PARAM_EPS)
        } else {
            0.0
        };
        let (_, raw_knots) = curve.degree_and_knots();
        let mut interior: Vec<f64> = raw_knots
            .iter()
            .copied()
            .filter(|&k| k > t0 + eps && k < t1 - eps)
            .collect();
        interior.sort_by(f64::total_cmp);
        interior.dedup();
        let mut table = Self {
            t0,
            t1,
            interior,
            cum: Vec::new(),
            total: 0.0,
        };
        let mut cuts = Vec::with_capacity(table.interior.len() + 2);
        cuts.push(t0);
        cuts.extend_from_slice(&table.interior);
        cuts.push(t1);
        let mut cum = Vec::with_capacity(cuts.len());
        cum.push(0.0);
        {
            let probe = table.prepared(curve);
            for seg in cuts.windows(2) {
                let len = probe.gauss_span(seg[0], seg[1])?;
                if !len.is_finite() {
                    return None;
                }
                cum.push(cum[cum.len() - 1] + len);
            }
        }
        table.total = *cum.last()?;
        if !table.total.is_finite() {
            return None;
        }
        table.cum = cum;
        Some(table)
    }

    /// The whole curve's arc length (the sum of the span integrals).
    pub fn total(&self) -> f64 {
        self.total
    }

    /// The arc length from the start to the interior knot `t`; `None`: no such knot.
    pub(crate) fn length_at_knot(&self, t: f64) -> Option<f64> {
        let i = self.interior.iter().position(|&k| k == t)?;
        Some(self.cum[i + 1])
    }

    fn prepared<'c, 'a>(&'c self, curve: &'c Nurbs<'a>) -> Prepared<'c, 'a> {
        let (nodes, weights) = gauss_legendre_24();
        Prepared {
            curve: Speed::Nurbs(curve),
            exact: false,
            end_branch: false,
            t0: self.t0,
            t1: self.t1,
            knots: &self.interior,
            cum: &self.cum,
            total: self.total,
            nodes,
            weights,
        }
    }

    /// The arc length from the start to parameter `t`, `None` as in [`Self::param_at`].
    pub fn length_to(&self, curve: &Nurbs<'_>, t: f64) -> Option<f64> {
        if !t.is_finite() || curve.domain() != (self.t0, self.t1) {
            return None;
        }
        if t - self.t0 <= PARAM_EPS {
            return Some(0.0);
        }
        if (t - self.t1).abs() <= PARAM_EPS {
            return Some(self.total);
        }
        self.prepared(curve).length_to(t)
    }

    /// `PreparedLength.parameter_at(s, tol)`: the parameter at arc length `s` from the
    /// start, solved by bisection-guarded Newton on the exact curve to `tol`. `None` for a
    /// length outside `[-tol, total + tol]` or an evaluation failure. `curve` must be the
    /// curve the table was made from.
    pub fn param_at(&self, curve: &Nurbs<'_>, s: f64, tol: f64) -> Option<f64> {
        if !s.is_finite() || !tol.is_finite() || tol <= 0.0 || curve.domain() != (self.t0, self.t1)
        {
            return None;
        }
        self.prepared(curve).invert(s, tol)
    }
}

/// Station parameters evenly spaced by normalised arc length on `curve`.
///
/// Reuses [`ArcLengthTable`]'s Gauss-Legendre span integration and bisection-guarded Newton
/// inversion (`arclength._prepare` / `_invert`). Interior stations always invert
/// without snapping to endpoints; returns `None` when `n < 2`, `tol` is
/// non-positive/non-finite, or curve evaluation fails.
pub(crate) fn station_params_by_arclength(
    curve: &Nurbs<'_>,
    n: usize,
    tol: f64,
) -> Option<Vec<f64>> {
    if n < 2 || !tol.is_finite() || tol <= 0.0 {
        return None;
    }
    let table = ArcLengthTable::new(curve)?;
    let (t0, t1) = (table.t0, table.t1);
    let span = t1 - t0;
    let eps = if span > 0.0 {
        (span * PARAM_EPS).min(PARAM_EPS)
    } else {
        0.0
    };
    let total = table.total;
    let prepared = table.prepared(curve);
    let denom = (n - 1) as f64;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i == 0 {
            out.push(t0);
        } else if i == n - 1 {
            out.push(t1);
        } else if total <= 0.0 {
            out.push(t0 + span * (i as f64) / denom);
        } else {
            let s = total * (i as f64) / denom;
            let t = prepared.invert_interior(s, tol, eps)?;
            out.push(t);
        }
    }
    Some(out)
}

/// `PreparedLength.parameter_at(s, tolerance)` for each of `lengths`.
///
/// The curve is passed in openNURBS form (as for `narwhal_pure_core_nearest_on_nurbs`)
/// with its `Domain` as `t0`/`t1`. The prepared table is `knots` (the interior knots
/// of `_prepare`), `cum` (`knot_count + 2` prefix sums) and `total`; `nodes` and
/// `weights` are `_gauss_legendre`'s. Writes each parameter to `out_params` and its
/// status ([`DONE`] or [`PYTHON`]) to `out_status`.
///
/// # Safety
/// Every input pointer is readable for its count (`cvs` for `cv_count * 4`, `cum`
/// for `table_knot_count + 2`, `nodes` and `weights` for `node_count`); `out_params`
/// and `out_status` are writable for `length_count` values.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_parameters_at_lengths(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    t0: f64,
    t1: f64,
    table_knots: *const f64,
    table_knot_count: usize,
    cum: *const f64,
    total: f64,
    nodes: *const f64,
    weights: *const f64,
    node_count: usize,
    tolerance: f64,
    lengths: *const f64,
    length_count: usize,
    out_params: *mut f64,
    out_status: *mut u8,
) -> i32 {
    if cv_count > MAX_CVS || rational > 1 || node_count == 0 {
        return ERR_INPUT;
    }
    if ![t0, t1, total, tolerance].iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let (
        Some(curve_knots),
        Some(cv_values),
        Some(table),
        Some(cum),
        Some(nodes),
        Some(weights),
        Some(lengths),
    ) = (
        crate::checked_slice(knots, knot_count),
        crate::checked_slice(cvs, cv_count * CV_STRIDE),
        crate::checked_slice(table_knots, table_knot_count),
        crate::checked_slice(cum, table_knot_count + 2),
        crate::checked_slice(nodes, node_count),
        crate::checked_slice(weights, node_count),
        crate::checked_slice(lengths, length_count),
    )
    else {
        return ERR_NULL;
    };
    if !curve_knots
        .iter()
        .chain(cv_values)
        .chain(table)
        .chain(cum)
        .chain(nodes)
        .chain(weights)
        .all(|v| v.is_finite())
        || table.windows(2).any(|w| w[1] < w[0])
    {
        return ERR_INPUT;
    }
    let Some(curve) = Nurbs::new(order, curve_knots, cv_values, rational == 1) else {
        return ERR_INPUT;
    };
    let (Some(out_t), Some(out_s)) = (
        crate::checked_slice_mut(out_params, length_count),
        crate::checked_slice_mut(out_status, length_count),
    ) else {
        return ERR_NULL;
    };
    let prepared = Prepared {
        curve: Speed::Nurbs(&curve),
        exact: false,
        end_branch: false,
        t0,
        t1,
        knots: table,
        cum,
        total,
        nodes,
        weights,
    };
    for ((&s, t), status) in lengths.iter().zip(out_t).zip(out_s) {
        match prepared.invert(s, tolerance) {
            Some(value) => {
                *t = value;
                *status = DONE;
            }
            None => {
                *t = f64::NAN;
                *status = PYTHON;
            }
        }
    }
    0
}

/// [`narwhal_pure_core_parameters_at_lengths`] for any curve read from its `Encode()`
/// record (`ON_NurbsCurve`, `ON_ArcCurve`, `ON_LineCurve`, `ON_PolylineCurve`, or an
/// `ON_PolyCurve` of these; user data skipped), every length answered here:
/// `_length_to`'s end branch is `length_of` itself (zero, the analytic total where
/// `exact` is 1, else the span integrals), so no status is PYTHON. A length outside the
/// curve is OUTSIDE (2), which the host refuses by name.
///
/// The table (`t0`, `t1`, interior knots, prefix sums, total) and the Gauss-Legendre rule
/// are [`narwhal_pure_core_curve_length_table_record_v1`]'s. Returns 0; NOT_RECOGNISED (1) for a record not
/// read here, a domain that differs from the table's, or a non-finite evaluation
/// (nothing written); ERR_INPUT (-2) for bad table values; ERR_NULL (-1) for a bad pointer.
///
/// # Safety
/// As [`narwhal_pure_core_parameters_at_lengths`], with `record` readable for
/// `record_len` bytes.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_parameters_at_lengths_record(
    record: *const u8,
    record_len: usize,
    t0: f64,
    t1: f64,
    table_knots: *const f64,
    table_knot_count: usize,
    cum: *const f64,
    total: f64,
    exact: u8,
    nodes: *const f64,
    weights: *const f64,
    node_count: usize,
    tolerance: f64,
    lengths: *const f64,
    length_count: usize,
    out_params: *mut f64,
    out_status: *mut u8,
) -> i32 {
    if node_count == 0 || exact > 1 || record_len > MAX_RECORD {
        return ERR_INPUT;
    }
    if ![t0, t1, total, tolerance].iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let (Some(data), Some(table), Some(cum), Some(nodes), Some(weights), Some(lengths)) = (
        crate::checked_slice(record, record_len),
        crate::checked_slice(table_knots, table_knot_count),
        crate::checked_slice(cum, table_knot_count + 2),
        crate::checked_slice(nodes, node_count),
        crate::checked_slice(weights, node_count),
        crate::checked_slice(lengths, length_count),
    ) else {
        return ERR_NULL;
    };
    // The prefix sums are not checked: a degenerate curve's table carries the NaN its
    // span integrals gave, which the retired route also read only where it reached them.
    if !table
        .iter()
        .chain(nodes)
        .chain(weights)
        .all(|v| v.is_finite())
        || table.windows(2).any(|w| w[1] < w[0])
    {
        return ERR_INPUT;
    }
    let Some(data) = crate::nurbs_record::without_user_data(data) else {
        return NOT_RECOGNISED;
    };
    let Some(shape) = nearest_record::shape_from_record(&data, 0) else {
        return NOT_RECOGNISED;
    };
    let evaluated = shape.eval();
    if let Some((_, lo, hi)) = &evaluated {
        if *lo != t0 || *hi != t1 {
            return NOT_RECOGNISED;
        }
    }
    let curve = match &evaluated {
        Some((Eval::Nurbs(c), ..)) => Speed::Nurbs(c),
        Some((other, ..)) => Speed::Record(other),
        None => Speed::Unevaluated,
    };
    let prepared = Prepared {
        curve,
        exact: exact == 1,
        end_branch: true,
        t0,
        t1,
        knots: table,
        cum,
        total,
        nodes,
        weights,
    };
    let mut answers = Vec::with_capacity(lengths.len());
    for &s in lengths {
        if s < -tolerance || s > total + tolerance {
            answers.push((f64::NAN, OUTSIDE));
            continue;
        }
        match prepared.invert(s, tolerance) {
            Some(t) => answers.push((t, DONE)),
            None => return NOT_RECOGNISED,
        }
    }
    let (Some(out_t), Some(out_s)) = (
        crate::checked_slice_mut(out_params, length_count),
        crate::checked_slice_mut(out_status, length_count),
    ) else {
        return ERR_NULL;
    };
    for ((t, status), (value, code)) in out_t.iter_mut().zip(out_s).zip(answers) {
        *t = value;
        *status = code;
    }
    0
}

/// `out` holds fewer doubles than the table needs; the count needed is written.
const ERR_SHORT: i32 = -3;
/// The curve has a point where its speed, or its whole length, is not a finite number.
const ERR_NOT_FINITE: i32 = -4;
/// The asked range is not inside the curve's domain.
const ERR_RANGE: i32 = -5;
/// The doubles of a written table before its breaks: `t0`, `t1`, `total`, `exact`, then
/// the Gauss-Legendre nodes and weights.
pub const TABLE_HEADER: usize = 4 + 2 * GL_ORDER;
/// The span table of one curve over `[t0, t1]`: the breaks between smooth pieces, the
/// running sum of the pieces' lengths and the total.
struct CurveTable {
    t0: f64,
    t1: f64,
    exact: bool,
    breaks: Vec<f64>,
    cum: Vec<f64>,
    total: f64,
}

impl CurveTable {
    /// The table of `shape` over its whole domain, or over `range` inside it.
    fn new(shape: &Shape, range: Option<(f64, f64)>) -> Result<Self, i32> {
        let empty = |t0, t1| Self {
            t0,
            t1,
            exact: false,
            breaks: vec![],
            cum: vec![0.0],
            total: 0.0,
        };
        let Some((eval, t0, t1)) = shape.eval() else {
            // A NURBS curve whose domain is a single parameter has no length to measure.
            let Shape::Nurbs {
                order,
                rational,
                knots,
                cvs,
            } = shape
            else {
                return Err(NOT_RECOGNISED);
            };
            let domain = Nurbs::new(*order, knots, cvs, *rational).map(|c| c.domain());
            let Some((t0, t1)) = domain.filter(|(t0, t1)| t0 == t1 && range.is_none()) else {
                return Err(NOT_RECOGNISED);
            };
            let mut table = empty(t0, t1);
            table.cum.push(0.0);
            return Ok(table);
        };
        let curve = match &eval {
            Eval::Nurbs(c) => Speed::Nurbs(c),
            other => Speed::Record(other),
        };
        let (nodes, weights) = gauss_legendre_24();
        let integral = |lo, hi| gauss_span_with(lo, hi, nodes, weights, |t| curve.at(t));
        let mut table = empty(t0, t1);
        if t1 - t0 <= PARAM_EPS {
            table.cum.push(0.0);
        } else {
            let mut cuts = vec![t0];
            cuts.extend(
                shape
                    .interior_knots(t0, t1)
                    .into_iter()
                    .filter(|&k| t0 + PARAM_EPS < k && k < t1 - PARAM_EPS),
            );
            cuts.push(t1);
            for (i, w) in cuts.windows(2).enumerate() {
                if let [lo, hi] = *w {
                    if i > 0 {
                        table.breaks.push(lo);
                    }
                    table.total += integral(lo, hi).ok_or(ERR_NOT_FINITE)?;
                    if !table.total.is_finite() {
                        return Err(ERR_NOT_FINITE);
                    }
                    table.cum.push(table.total);
                }
            }
        }
        if let Some((a, b)) = range {
            let slack = (t1 - t0) * PARAM_EPS;
            if !(a <= b && a >= t0 - slack && b <= t1 + slack) {
                return Err(ERR_RANGE);
            }
            let (a, b) = (a.max(t0), b.min(t1));
            if a - t0 > PARAM_EPS || t1 - b > PARAM_EPS {
                // Part of the curve: the same breaks, so a length from the start is what
                // the inversion compares with.
                let mut part = empty(a, b);
                let mut lo = a;
                let inside = table.breaks.iter().copied();
                for hi in inside
                    .filter(|&k| a + PARAM_EPS < k && k < b - PARAM_EPS)
                    .chain([b])
                {
                    if lo != a {
                        part.breaks.push(lo);
                    }
                    let length = if hi - lo > PARAM_EPS {
                        integral(lo, hi)
                    } else {
                        Some(0.0)
                    };
                    part.total += length.ok_or(ERR_NOT_FINITE)?;
                    part.cum.push(part.total);
                    lo = hi;
                }
                return Ok(part);
            }
        }
        // The closed forms: a line's chord and an arc's radius times angle.
        let exact = match shape {
            Shape::Line { line: l, .. } => Some(dist3([l[0], l[1], l[2]], [l[3], l[4], l[5]])),
            Shape::Arc(arc) => Some((arc.angle.1 - arc.angle.0) * arc.radius),
            _ => None,
        };
        if let Some(length) = exact.filter(|v| v.is_finite()) {
            (table.exact, table.total) = (true, length);
        }
        Ok(table)
    }
}

/// The length table of any curve read from its `Encode()` record (the classes of
/// [`narwhal_pure_core_parameters_at_lengths_record`], which inverts it), over its whole
/// domain, or over `[a, b]` inside it when `whole` is 0.
///
/// Writes `t0`, `t1`, the length, 1 where that length is a closed form (a line's chord, an
/// arc's radius times angle) else 0, the 24 Gauss-Legendre nodes and weights, the `n`
/// interior breaks and the `n + 2` running sums: `54 + 2 n` doubles, counted in
/// `out_count`.
///
/// Returns 0; NOT_RECOGNISED (1) for a record not read here; ERR_NULL (-1) for a bad
/// pointer; ERR_INPUT (-2) for a bad flag, size or overlapping buffers; ERR_SHORT (-3)
/// when `out_capacity` is too small (only `out_count` is written); ERR_NOT_FINITE (-4)
/// where the curve's speed is not finite; ERR_RANGE (-5) for a range outside the domain.
///
/// # Safety
/// `record` must be readable for `record_len` bytes, `out` writable for `out_capacity`
/// doubles and `out_count` for one count; none may overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_length_table_record_v1(
    record: *const u8,
    record_len: usize,
    whole: u8,
    a: f64,
    b: f64,
    out: *mut f64,
    out_capacity: usize,
    out_count: *mut usize,
) -> i32 {
    let (out_ro, count_ro) = (out.cast_const(), out_count.cast_const());
    if out_count.is_null()
        || !crate::raw_span_is_valid(record, record_len)
        || !crate::raw_span_is_valid(out_ro, out_capacity)
        || !crate::raw_span_is_valid(count_ro, 1)
    {
        return ERR_NULL;
    }
    if whole > 1
        || record_len > MAX_RECORD
        || spans_overlap(record, record_len, out_ro, out_capacity)
        || spans_overlap(record, record_len, count_ro, 1)
        || spans_overlap(out_ro, out_capacity, count_ro, 1)
    {
        return ERR_INPUT;
    }
    let Some(data) = crate::checked_slice(record, record_len) else {
        return ERR_NULL;
    };
    let Some(shape) = crate::nurbs_record::without_user_data(data)
        .and_then(|data| nearest_record::shape_from_record(&data, 0))
    else {
        return NOT_RECOGNISED;
    };
    let table = match CurveTable::new(&shape, (whole == 0).then_some((a, b))) {
        Ok(table) => table,
        Err(code) => return code,
    };
    let (nodes, weights) = gauss_legendre_24();
    let mut values = vec![
        table.t0,
        table.t1,
        table.total,
        if table.exact { 1.0 } else { 0.0 },
    ];
    for part in [&nodes[..], &weights[..], &table.breaks, &table.cum] {
        values.extend_from_slice(part);
    }
    out_count.write(values.len());
    if values.len() > out_capacity {
        return ERR_SHORT;
    }
    std::ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn arc_length_table_inverts_a_rational_quarter_circle_exactly() {
        // Radius 3: length 3*pi/2; the parameter at a length lands on the circle at that angle.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs = [
            3.0,
            0.0,
            0.0,
            1.0,
            3.0 * w,
            3.0 * w,
            0.0,
            w,
            0.0,
            3.0,
            0.0,
            1.0,
        ];
        let curve = Nurbs::new(3, &knots, &cvs, true).unwrap();
        let table = ArcLengthTable::new(&curve).unwrap();
        assert!((table.total() - 1.5 * std::f64::consts::PI).abs() < 1e-13);
        for k in 1..6 {
            let angle = std::f64::consts::FRAC_PI_2 * f64::from(k) / 6.0;
            let t = table.param_at(&curve, 3.0 * angle, 1e-12).unwrap();
            let p = curve.point(t);
            assert!((p[1].datan2(p[0]) - angle).abs() < 1e-12, "k={k}");
        }
        assert!(table
            .param_at(&curve, table.total() + 1e-6, 1e-12)
            .is_none());
    }

    use super::*;

    /// Two-point Gauss-Legendre: exact for the cubic |C'| of a straight line.
    fn rule() -> (Vec<f64>, Vec<f64>) {
        let x = 1.0 / 3.0_f64.sqrt();
        (vec![-x, x], vec![1.0, 1.0])
    }

    fn run(cvs: &[f64], lengths: &[f64], tol: f64) -> (i32, Vec<f64>, Vec<u8>) {
        // A clamped cubic with one interior knot at 1 on [0, 2].
        let knots = [0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0];
        let (nodes, weights) = rule();
        let table = [1.0];
        let curve = Nurbs::new(4, &knots, cvs, false).unwrap();
        let p = Prepared {
            curve: Speed::Nurbs(&curve),
            exact: false,
            end_branch: false,
            t0: 0.0,
            t1: 2.0,
            knots: &table,
            cum: &[0.0; 3],
            total: 0.0,
            nodes: &nodes,
            weights: &weights,
        };
        let first = p.gauss_span(0.0, 1.0).unwrap();
        let cum = [0.0, first, first + p.gauss_span(1.0, 2.0).unwrap()];
        let mut out = vec![0.0; lengths.len()];
        let mut status = vec![9; lengths.len()];
        let code = unsafe {
            narwhal_pure_core_parameters_at_lengths(
                4,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                0,
                0.0,
                2.0,
                table.as_ptr(),
                table.len(),
                cum.as_ptr(),
                cum[2],
                nodes.as_ptr(),
                weights.as_ptr(),
                nodes.len(),
                tol,
                lengths.as_ptr(),
                lengths.len(),
                out.as_mut_ptr(),
                status.as_mut_ptr(),
            )
        };
        (code, out, status)
    }

    #[test]
    fn a_uniform_line_inverts_to_proportional_parameters() {
        // Control points 0, 2/3, 4/3, 2, ... spaced so the line is traversed at unit
        // speed in x: length s is parameter s (to tolerance).
        let xs = [0.0, 1.0 / 3.0, 1.0, 5.0 / 3.0, 2.0];
        let cvs: Vec<f64> = xs.iter().flat_map(|&x| [x, 0.0, 0.0, 1.0]).collect();
        let (code, out, status) = run(&cvs, &[0.0, 0.5, 1.25, 2.0], 1e-9);
        assert_eq!(code, 0);
        assert_eq!(status, vec![DONE; 4]);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[3], 2.0);
        assert!(
            (out[1] - 0.5).abs() < 1e-9 && (out[2] - 1.25).abs() < 1e-9,
            "{out:?}"
        );
    }

    #[test]
    fn out_of_range_lengths_go_back_to_python() {
        let cvs: Vec<f64> = (0..5).flat_map(|i| [i as f64, 0.0, 0.0, 1.0]).collect();
        let (code, out, status) = run(&cvs, &[-1.0, 1.0, 99.0], 1e-9);
        assert_eq!(code, 0);
        assert_eq!(status, vec![PYTHON, DONE, PYTHON]);
        assert!(out[0].is_nan() && out[2].is_nan());
    }

    #[test]
    fn python_helpers_keep_python_semantics() {
        assert_eq!(bisect_left(&[1.0, 2.0, 2.0, 3.0], 2.0), 1);
        assert_eq!(bisect_left(&[], 2.0), 0);
        assert!(py_max(0.0, -0.0).is_sign_positive());
        assert_eq!(py_min(1.0, f64::NAN), 1.0);
    }

    /// Standard 9-CV rational quadratic NURBS circle of radius `r` in XY (openNURBS form).
    fn rational_circle_r(r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let q = std::f64::consts::FRAC_PI_2;
        let knots = vec![
            0.0,
            0.0,
            q,
            q,
            2.0 * q,
            2.0 * q,
            3.0 * q,
            3.0 * q,
            4.0 * q,
            4.0 * q,
        ];
        // Homogeneous coordinates [w*x, w*y, w*z, w].
        let pts = [
            (r, 0.0, 1.0),
            (r * w, r * w, w),
            (0.0, r, 1.0),
            (-r * w, r * w, w),
            (-r, 0.0, 1.0),
            (-r * w, -r * w, w),
            (0.0, -r, 1.0),
            (r * w, -r * w, w),
            (r, 0.0, 1.0),
        ];
        let cvs = pts
            .iter()
            .flat_map(|&(wx, wy, wt)| [wx, wy, 0.0, wt])
            .collect();
        (knots, cvs)
    }

    #[test]
    fn nurbs_length_rational_circle_r5_matches_10_pi_within_1e_12() {
        let (knots, cvs) = rational_circle_r(5.0);
        let len = nurbs_curve_length(3, &knots, &cvs, true).expect("valid r=5 circle");
        let expected = 10.0 * std::f64::consts::PI;
        assert!(
            (len - expected).abs() < 1e-12,
            "got {len:.16}, expected {expected:.16}, err={:e}",
            (len - expected).abs()
        );
    }

    #[test]
    fn nurbs_length_classifies_every_refusal_reason() {
        let line_knots = [0.0, 1.0];
        let line_cvs = [0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
        let line_len = nurbs_curve_length(2, &line_knots, &line_cvs, false).expect("valid line");
        assert!((line_len - 10.0).abs() < 1e-12, "got {line_len}");

        assert_eq!(
            nurbs_curve_length(1, &line_knots, &line_cvs, false),
            Err(CurveLengthRefusal::InvalidOrderOrCvCount)
        );
        assert_eq!(
            nurbs_curve_length(2, &[0.0, 0.5, 1.0], &line_cvs, false),
            Err(CurveLengthRefusal::InvalidKnotCount)
        );
        assert_eq!(
            nurbs_curve_length(2, &[0.0, f64::NAN], &line_cvs, false),
            Err(CurveLengthRefusal::NonFiniteKnot)
        );
        assert_eq!(
            nurbs_curve_length(2, &[1.0, 0.0], &line_cvs, false),
            Err(CurveLengthRefusal::NonMonotoneKnots)
        );
        assert_eq!(
            nurbs_curve_length(2, &[0.5, 0.5], &line_cvs, false),
            Err(CurveLengthRefusal::DegenerateDomain)
        );
        // Quadratic (order=3, degree=2) with triple interior knot (multiplicity 3 > degree=2).
        let bad_mult_knots = [0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0];
        let bad_mult_cvs: Vec<f64> = (0..6).flat_map(|i| [i as f64, 0.0, 0.0, 1.0]).collect();
        assert_eq!(
            nurbs_curve_length(3, &bad_mult_knots, &bad_mult_cvs, false),
            Err(CurveLengthRefusal::ExcessiveKnotMultiplicity)
        );
        let nan_cvs = [0.0, f64::NAN, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
        assert_eq!(
            nurbs_curve_length(2, &line_knots, &nan_cvs, false),
            Err(CurveLengthRefusal::NonFiniteControlPoint)
        );
        let zero_w_cvs = [0.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 1.0];
        assert_eq!(
            nurbs_curve_length(2, &line_knots, &zero_w_cvs, true),
            Err(CurveLengthRefusal::NonPositiveWeight)
        );
        for code in -19..=-10 {
            let r = CurveLengthRefusal::from_code(code).expect("known refusal code");
            assert!(!r.reason().is_empty());
        }
    }

    #[test]
    fn nurbs_length_ffi_accepts_maybe_uninit_and_rejects_overlap_and_bad_pointers() {
        use std::mem::MaybeUninit;

        let (knots, cvs) = rational_circle_r(5.0);
        let mut out = MaybeUninit::<f64>::uninit();
        let code = unsafe {
            narwhal_pure_core_nurbs_length(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0);
        let len = unsafe { out.assume_init() };
        assert!((len - 10.0 * std::f64::consts::PI).abs() < 1e-12);

        // Null output pointer.
        let code_null_out = unsafe {
            narwhal_pure_core_nurbs_length(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                1,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(code_null_out, ERR_NULL);

        // Null input pointers do not modify out_length.
        let mut sentinel = 123.456_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length(
                    3,
                    std::ptr::null(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    &mut sentinel,
                )
            },
            ERR_NULL
        );
        assert_eq!(sentinel, 123.456_f64);

        // Overlapping knots / cvs with out_length rejected without writing.
        let mut knots_mut = knots.clone();
        let before_knot = knots_mut[0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length(
                    3,
                    knots_mut.as_ptr(),
                    knots_mut.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    knots_mut.as_mut_ptr(),
                )
            },
            ERR_INPUT
        );
        assert_eq!(knots_mut[0], before_knot);

        let mut cvs_mut = cvs.clone();
        let before_cv = cvs_mut[0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs_mut.as_ptr(),
                    cvs_mut.len() / 4,
                    1,
                    cvs_mut.as_mut_ptr(),
                )
            },
            ERR_INPUT
        );
        assert_eq!(cvs_mut[0], before_cv);

        // Invalid rational flag and cv_count overflow leave sentinel untouched.
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    2,
                    &mut sentinel,
                )
            },
            CurveLengthRefusal::InvalidOrderOrCvCount as i32
        );
        assert_eq!(sentinel, 123.456_f64);

        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    usize::MAX,
                    1,
                    &mut sentinel,
                )
            },
            CurveLengthRefusal::InvalidOrderOrCvCount as i32
        );
        assert_eq!(sentinel, 123.456_f64);
    }

    #[test]
    fn nurbs_length_sum_computes_polycurve_and_refuses_invalid_segment_in_rust() {
        use std::mem::MaybeUninit;

        let line_knots = [0.0, 1.0];
        let line_cvs = [0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0];
        let (circ_knots, circ_cvs) = rational_circle_r(5.0);

        let orders = [2usize, 3usize];
        let kcounts = [line_knots.len(), circ_knots.len()];
        let mut all_knots = Vec::new();
        all_knots.extend_from_slice(&line_knots);
        all_knots.extend_from_slice(&circ_knots);
        let cvcounts = [2usize, circ_cvs.len() / 4];
        let mut all_cvs = Vec::new();
        all_cvs.extend_from_slice(&line_cvs);
        all_cvs.extend_from_slice(&circ_cvs);
        let rats = [0u8, 1u8];

        let mut out = MaybeUninit::<f64>::uninit();
        let code = unsafe {
            narwhal_pure_core_nurbs_length_sum(
                2,
                orders.as_ptr(),
                kcounts.as_ptr(),
                all_knots.as_ptr(),
                all_knots.len(),
                cvcounts.as_ptr(),
                all_cvs.as_ptr(),
                all_cvs.len() / 4,
                rats.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0);
        let total = unsafe { out.assume_init() };
        let expected = 5.0 + 10.0 * std::f64::consts::PI;
        assert!(
            (total - expected).abs() < 1e-12,
            "got {total:.16}, expected {expected:.16}"
        );

        // Empty segment list is rejected without writing out_length.
        let mut sentinel = 77.75_f64;
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length_sum(
                    0,
                    orders.as_ptr(),
                    kcounts.as_ptr(),
                    all_knots.as_ptr(),
                    all_knots.len(),
                    cvcounts.as_ptr(),
                    all_cvs.as_ptr(),
                    all_cvs.len() / 4,
                    rats.as_ptr(),
                    &mut sentinel,
                )
            },
            ERR_INPUT
        );
        assert_eq!(sentinel, 77.75_f64);

        // Second segment has excessive knot multiplicity -> refused with -14, sentinel untouched.
        let bad_knots = [0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 1.0];
        let bad_cvs: Vec<f64> = (0..6).flat_map(|i| [i as f64, 0.0, 0.0, 1.0]).collect();
        let mut mix_knots = Vec::new();
        mix_knots.extend_from_slice(&line_knots);
        mix_knots.extend_from_slice(&bad_knots);
        let mut mix_cvs = Vec::new();
        mix_cvs.extend_from_slice(&line_cvs);
        mix_cvs.extend_from_slice(&bad_cvs);
        let mix_kcounts = [line_knots.len(), bad_knots.len()];
        let mix_cvcounts = [2usize, 6usize];
        let mix_rats = [0u8, 0u8];
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length_sum(
                    2,
                    orders.as_ptr(),
                    mix_kcounts.as_ptr(),
                    mix_knots.as_ptr(),
                    mix_knots.len(),
                    mix_cvcounts.as_ptr(),
                    mix_cvs.as_ptr(),
                    mix_cvs.len() / 4,
                    mix_rats.as_ptr(),
                    &mut sentinel,
                )
            },
            CurveLengthRefusal::ExcessiveKnotMultiplicity as i32
        );
        assert_eq!(sentinel, 77.75_f64);

        // Overlapping output buffer rejected without writing.
        let mut knots_mut = all_knots.clone();
        let before = knots_mut[0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_nurbs_length_sum(
                    2,
                    orders.as_ptr(),
                    kcounts.as_ptr(),
                    knots_mut.as_ptr(),
                    knots_mut.len(),
                    cvcounts.as_ptr(),
                    all_cvs.as_ptr(),
                    all_cvs.len() / 4,
                    rats.as_ptr(),
                    knots_mut.as_mut_ptr(),
                )
            },
            ERR_INPUT
        );
        assert_eq!(knots_mut[0], before);
    }

    #[test]
    fn a_sharply_weighted_span_is_measured_to_its_chord() {
        // A straight degree-2 span of length 13 whose middle weight is 5000: the point runs
        // along the line without turning, so its length is the chord.
        let w = 5000.0;
        let cvs = [
            [0.0, 0.0, 0.0, 1.0],
            [1.5 * w, 2.0 * w, 6.0 * w, w],
            [3.0, 4.0, 12.0, 1.0],
        ];
        let length = nurbs_curve_length(3, &[0.0, 0.0, 1.0, 1.0], &cvs.concat(), true).unwrap();
        assert!((length - 13.0).abs() < 1e-11, "{length}");
        // A cusp (#1318): the speed is 30 |1 - 2t| sqrt(1 + (1 - 2t)^2), so the length is
        // 10 (2 sqrt(2) - 1). One rule gave 18.3048.
        let points = [[0.0, 0.0], [10.0, 10.0], [0.0, 10.0], [10.0, 0.0]];
        let cvs = points.map(|p| [p[0], p[1], 0.0, 1.0]).concat();
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let length = nurbs_curve_length(4, &knots, &cvs, false).unwrap();
        assert!((length - 18.284_271_247_461_902).abs() < 1e-11, "{length}");
        // y = x^2 for x in [0, 2]: sqrt(17) + asinh(4) / 4.
        let cvs = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 4.0, 0.0, 1.0];
        let length = nurbs_curve_length(3, &[0.0, 0.0, 1.0, 1.0], &cvs, false).unwrap();
        assert!((length - 4.646_783_762_432_936).abs() < 1e-13, "{length}");
    }

    fn nurbs(order: usize, cvs: &[[f64; 4]], knots: &[f64]) -> Shape {
        Shape::Nurbs {
            order,
            rational: cvs.iter().any(|c| c[3] != 1.0),
            knots: knots.to_vec(),
            cvs: cvs.concat(),
        }
    }

    /// `y = x^2` for `x = 2 t`, on `[0, 2]`, whose length to `x` is
    /// `x / 2 sqrt(1 + 4 x^2) + asinh(2 x) / 4`.
    fn parabola() -> Shape {
        nurbs(
            3,
            &[
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [2.0, 4.0, 0.0, 1.0],
            ],
            &[0.0, 0.0, 1.0, 1.0],
        )
    }

    #[test]
    fn curve_table_measures_a_line_and_a_parabola_whole_and_in_part() {
        let line = Shape::Line {
            line: [1.0, 2.0, 3.0, 4.0, 6.0, 15.0],
            t0: -1.0,
            t1: 3.0,
        };
        let whole = CurveTable::new(&line, None).unwrap();
        assert_eq!((whole.total, whole.exact), (13.0, true));
        let quarter = CurveTable::new(&line, Some((0.0, 1.0))).unwrap();
        assert!((quarter.total - 3.25).abs() < 1e-14 && !quarter.exact);

        let whole = CurveTable::new(&parabola(), None).unwrap();
        assert!((whole.total - 4.646_783_762_432_936).abs() < 1e-14);
        let start = CurveTable::new(&parabola(), Some((0.0, 0.3))).unwrap();
        assert!((start.total - 0.722_608_264_099_322_2).abs() < 1e-14);
        let rest = CurveTable::new(&parabola(), Some((0.3, 1.0))).unwrap();
        assert!((start.total + rest.total - whole.total).abs() < 1e-14);
        for outside in [(-0.1, 0.5), (0.5, 1.1), (0.6, 0.5), (f64::NAN, 0.5)] {
            let refused = CurveTable::new(&parabola(), Some(outside));
            assert_eq!(refused.err(), Some(ERR_RANGE), "{outside:?}");
        }
    }

    #[test]
    fn a_curve_on_a_single_parameter_has_no_length() {
        let point = nurbs(2, &[[1.0, 1.0, 1.0, 1.0]; 2], &[2.0, 2.0]);
        let table = CurveTable::new(&point, None).unwrap();
        assert_eq!((table.t0, table.t1, table.total), (2.0, 2.0, 0.0));
        assert_eq!(table.cum, [0.0, 0.0]);
    }
}
