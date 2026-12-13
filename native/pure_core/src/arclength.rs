//! Point at arc length: `arclength.PreparedLength.parameter_at`.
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
//! The table (interior knots, prefix sums, total) and the Gauss-Legendre nodes and
//! weights come from the host as computed there, so nothing is re-derived here.
//! `narwhal_pure_core_parameters_at_lengths` (NURBS arrays) hands a length outside the
//! curve or the end branch back as PYTHON; the record export the host uses answers the
//! end branch and marks an outside length OUTSIDE for the host to refuse by name. The
//! parameters are positions along an existing curve; this never creates or changes
//! document geometry.

use std::sync::OnceLock;

use crate::nearest::Nurbs;
use crate::nearest_record::{self, Eval};

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
/// `arclength._PARAM_EPS`.
pub(crate) const PARAM_EPS: f64 = 1e-12;
/// `arclength._GL_ORDER`: 24-point Gauss-Legendre rule per smooth knot span.
pub(crate) const GL_ORDER: usize = 24;
const NEWTON_STEPS: usize = 60;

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
    /// The table's total is `_analytic_length` (a line's chord, an arc's radius times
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

impl Prepared<'_, '_> {
    /// `_speed`: `|C'(t)|`, `None` where openNURBS cannot evaluate.
    fn speed(&self, t: f64) -> Option<f64> {
        let v = match &self.curve {
            Speed::Nurbs(c) => c.point_and_tangent(t)[1],
            Speed::Record(e) => e.evaluate(t, 1)[1],
            Speed::Unevaluated => return None,
        };
        let s = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        s.is_finite().then_some(s)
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
fn gauss_legendre_24() -> &'static ([f64; GL_ORDER], [f64; GL_ORDER]) {
    static RULE: OnceLock<([f64; GL_ORDER], [f64; GL_ORDER])> = OnceLock::new();
    RULE.get_or_init(|| {
        let mut nodes = [0.0; GL_ORDER];
        let mut weights = [0.0; GL_ORDER];
        let nf = GL_ORDER as f64;
        for i in 0..GL_ORDER {
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (nf + 0.5)).cos();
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

/// Station parameters evenly spaced by normalised arc length on `curve`.
///
/// Reuses `Prepared`'s Gauss-Legendre span integration and bisection-guarded Newton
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
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 < t0 {
        return None;
    }
    let (nodes, weights) = gauss_legendre_24();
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

    let mut cuts = Vec::with_capacity(interior.len() + 2);
    cuts.push(t0);
    cuts.extend_from_slice(&interior);
    cuts.push(t1);

    let probe = Prepared {
        curve: Speed::Nurbs(curve),
        exact: false,
        end_branch: false,
        t0,
        t1,
        knots: &interior,
        cum: &[],
        total: 0.0,
        nodes,
        weights,
    };
    let mut cum = Vec::with_capacity(cuts.len());
    cum.push(0.0);
    for seg in cuts.windows(2) {
        let len = probe.gauss_span(seg[0], seg[1])?;
        if !len.is_finite() {
            return None;
        }
        cum.push(cum[cum.len() - 1] + len);
    }
    let total = *cum.last()?;
    if !total.is_finite() {
        return None;
    }

    let prepared = Prepared {
        curve: Speed::Nurbs(curve),
        exact: false,
        end_branch: false,
        t0,
        t1,
        knots: &interior,
        cum: &cum,
        total,
        nodes,
        weights,
    };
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
/// come from the host as it computed them. Returns 0; NOT_RECOGNISED (1) for a record not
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

#[cfg(test)]
mod tests {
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
}
