//! Automatic knot refinement: start with one span per direction, solve
//! directly, measure boundary/interior/continuity error and insert a knot at
//! the worst-error parameter until the tolerance is met or the span cap is
//! reached.

use crate::analyze::{analyze, AnalysisOutput};
use crate::nurbs::BoundarySide;
use crate::nurbs::*;
use crate::solver::{assemble_result, solve_with_knots, SolvedCore};
use crate::spec::*;

/// Insert one unique interior knot into a knot vector, choosing a safe nearby
/// position when `target` is too close to an existing knot.  Returns `None`
/// if no valid interior position exists.
pub fn insert_knot_in_vector(knots: &[f64], degree: usize, target: f64) -> Option<Vec<f64>> {
    if degree == 0 || knots.len() <= degree + 1 {
        return None;
    }
    let n_ctrl = knots.len().checked_sub(degree + 1)?;
    if n_ctrl <= degree {
        return None;
    }
    let lo = knots[degree];
    let hi = knots[n_ctrl];
    let dom = hi - lo;
    if !(dom > 1e-12) || !dom.is_finite() {
        return None;
    }
    let t_in = if target.is_finite() {
        target
    } else {
        0.5 * (lo + hi)
    };
    let t_in = t_in.clamp(lo + 1e-4 * dom, hi - 1e-4 * dom);
    let mut ints: Vec<f64> = knots[degree..=n_ctrl]
        .iter()
        .copied()
        .filter(|k| *k > lo + 1e-11 * dom && *k < hi - 1e-11 * dom)
        .collect();
    ints.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut distinct: Vec<f64> = Vec::new();
    for k in ints {
        if distinct
            .last()
            .map(|p| (k - *p).abs() > 1e-9 * dom)
            .unwrap_or(true)
        {
            distinct.push(k);
        }
    }
    // Keep a minimum spacing so repeated refinement near a boundary
    // kink cannot collapse spans into an ill-conditioned cluster.
    let min_sep = 0.01 * dom;
    let near = distinct.iter().any(|k| (*k - t_in).abs() < min_sep);
    let t = if !near {
        t_in
    } else {
        let mut bounds = Vec::with_capacity(distinct.len() + 2);
        bounds.push(lo);
        bounds.extend(distinct.iter().copied());
        bounds.push(hi);
        let mut best: Option<(f64, f64)> = None;
        for w in bounds.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b - a <= 4.0 * min_sep {
                continue;
            }
            for frac in [0.5, 0.381_966_011_25, 0.618_033_988_75] {
                let c = a + (b - a) * frac;
                let d = (c - t_in).abs();
                if best.map(|(bd, _)| d < bd).unwrap_or(true) {
                    best = Some((d, c));
                }
            }
        }
        best?.1
    };
    if t <= lo + 1e-12 * dom || t >= hi - 1e-12 * dom {
        return None;
    }
    if distinct.iter().any(|k| (*k - t).abs() <= 1e-8 * dom) {
        return None;
    }
    let mut out = knots.to_vec();
    let pos = out.iter().position(|k| *k > t).unwrap_or(out.len());
    out.insert(pos, t);
    Some(out)
}

fn largest_span_mid(knots: &[f64], degree: usize, n: usize) -> f64 {
    let mut best = (0.0_f64, 0.0_f64);
    for w in knots[degree..=n].windows(2) {
        if w[1] - w[0] > best.1 - best.0 {
            best = (w[0], w[1]);
        }
    }
    0.5 * (best.0 + best.1)
}

fn axis_of_side(side: BoundarySide) -> u8 {
    match side {
        BoundarySide::Bottom | BoundarySide::Top => 0,
        BoundarySide::Right | BoundarySide::Left => 1,
    }
}

/// Manually refine a solved result by inserting one knot (shape-preserving
/// representation) and re-solving explicitly.  Exposed for controller tools.
pub fn solve_auto(spec: &PatchSpec) -> Result<PatchResult, PatchError> {
    let start = std::time::Instant::now();
    let s = &spec.settings;
    if s.max_spans_u == 0 || s.max_spans_v == 0 || s.max_spans_u > 64 || s.max_spans_v > 64 {
        return Err(PatchError::InvalidInput(
            "max span counts must be in 1..=64".into(),
        ));
    }
    let max_u = s.max_spans_u.max(1);
    let max_v = s.max_spans_v.max(1);
    // Closed periodic rails need at least two spans in U so the rail can
    // carry the extra control points required by the seam derivative rows.
    let closed_rails = spec.edges.len() == 2
        && spec.edges.iter().all(|e| {
            let c = &e.curve;
            c.eval(c.t_min()).distance(c.eval(c.t_max())) <= spec.settings.gap_tolerance.max(1e-9)
        });
    let start_u = if closed_rails || spec.settings.periodic_u {
        2
    } else {
        1
    };
    let mut ku = uniform_clamped_knots(s.degree_u, start_u);
    let mut kv = uniform_clamped_knots(s.degree_v, 1);
    let max_iter = s.max_refinements.clamp(1, 256);
    let mut refinements = 0usize;
    let mut continuity_insertions = 0usize;
    // Continuity against a neighbour is limited by input compatibility at the
    // corners, so it may not converge by refinement; cap its influence to keep
    // auto fit cheap and predictable.
    let continuity_cap = 6usize;
    let mut last_core: Option<SolvedCore> = None;
    let mut last_analysis: Option<AnalysisOutput> = None;
    let mut last_err: Option<PatchError> = None;

    for _iter in 0..max_iter {
        let su = spans_from_knots(s.degree_u, &ku);
        let sv = spans_from_knots(s.degree_v, &kv);
        match solve_with_knots(spec, ku.clone(), kv.clone(), refinements) {
            Ok(core) => {
                let analysis = analyze(spec, &core)?;
                let fit_tol = s.fit_tolerance.max(0.0);
                let scale = core.template.layout.scale.max(1e-12);
                let eps = 1e-9 * scale;
                let boundary_dev = analysis.fit.max_dev;
                // Interior constraint error (hard constraints and soft
                // interior guides; the reference cloud is a weak hint and
                // does not drive refinement).
                let mut interior_dev = 0.0_f64;
                let mut worst_interior: Option<(f64, f64)> = None; // (u,v)
                for pp in &core.prepared {
                    // Soft guides and reference points are energy-weighted
                    // hints, not hard targets: auto refinement must not insert
                    // knots forever chasing an energy trade-off optimum.
                    if !pp.hard || pp.label.starts_with("reference ") {
                        continue;
                    }
                    let p = core.surface.eval(pp.u, pp.v);
                    let dev = if p.is_finite() {
                        p.distance(pp.target)
                    } else {
                        f64::INFINITY
                    };
                    if dev > interior_dev {
                        interior_dev = dev;
                        worst_interior = Some((pp.u, pp.v));
                    }
                }
                // Continuity mismatch score.
                let mut continuity_axis: Option<(u8, f64, f64, f64)> = None; // axis, target, error, tol
                for rep in &analysis.edges {
                    let order = core
                        .template
                        .effective_orders
                        .get(rep.edge)
                        .copied()
                        .unwrap_or(0);
                    if order == 0 || rep.neighbour.is_none() {
                        continue;
                    }
                    let angle_tol = s.angle_tolerance_deg;
                    let curv_tol = s.curvature_tolerance;
                    let g3_tol = curv_tol / scale;
                    let side = core
                        .template
                        .layout
                        .spans
                        .iter()
                        .find(|sp| sp.edge == rep.edge)
                        .map(|sp| sp.side)
                        .unwrap_or(BoundarySide::Bottom);
                    let axis = axis_of_side(side);
                    if rep.g1_max_deg > angle_tol + 1e-7 {
                        continuity_axis = Some((axis, 0.5, rep.g1_max_deg, angle_tol.max(1e-9)));
                    } else if order >= 2 && rep.g2_max > curv_tol + 1e-12 {
                        continuity_axis = Some((axis, 0.5, rep.g2_max, curv_tol.max(1e-12)));
                    } else if order >= 3 && rep.g3_max > g3_tol + 1e-12 {
                        continuity_axis = Some((axis, 0.5, rep.g3_max, g3_tol.max(1e-12)));
                    }
                    if continuity_axis.is_some() {
                        break;
                    }
                }

                let boundary_fail = boundary_dev > fit_tol + eps;
                let interior_fail = interior_dev > fit_tol + eps;
                let continuity_pending = continuity_axis.is_some();
                let continuity_fail = continuity_pending && continuity_insertions < continuity_cap;
                if !boundary_fail && !interior_fail && !continuity_fail {
                    let mut result = assemble_result(spec, core, analysis);
                    result.metrics.solve_ms = start.elapsed().as_secs_f64() * 1000.0;
                    if continuity_pending {
                        result.warnings.push(Warning::PoorParameterization {
                            note: format!(
                                "continuity tolerance not reached after {continuity_insertions} refinement(s); stopped"
                            ),
                        });
                    }
                    return Ok(result);
                }

                // Decide where to insert a knot.
                let boundary_dir = analysis.fit.worst_side.map(axis_of_side);
                let target_b = if boundary_dir == Some(0) {
                    analysis.fit.worst_u
                } else {
                    analysis.fit.worst_v
                };
                let mut candidates: Vec<(u8, f64)> = Vec::new();
                if boundary_fail {
                    if let Some(d) = boundary_dir {
                        candidates.push((d, target_b));
                    }
                }
                if interior_fail {
                    if let Some((u, v)) = worst_interior {
                        let head_u = max_u.saturating_sub(su);
                        let head_v = max_v.saturating_sub(sv);
                        if head_u >= head_v {
                            candidates.push((0, u));
                            candidates.push((1, v));
                        } else {
                            candidates.push((1, v));
                            candidates.push((0, u));
                        }
                    }
                }
                if continuity_fail {
                    continuity_insertions += 1;
                    if let Some((axis, _target, _, _)) = continuity_axis {
                        // Spread knots over the largest span instead of
                        // repeatedly bisecting the middle, which clusters
                        // knots and degrades the continuity fit.
                        let (knots, degree, n) = if axis == 0 {
                            (
                                &core.surface.knots_u,
                                core.surface.degree_u,
                                core.surface.nu(),
                            )
                        } else {
                            (
                                &core.surface.knots_v,
                                core.surface.degree_v,
                                core.surface.nv(),
                            )
                        };
                        candidates.push((axis, largest_span_mid(knots, degree, n)));
                    }
                }
                // Also allow cross-direction refinement as a last resort.
                candidates.push((0, 0.5));
                candidates.push((1, 0.5));

                let mut inserted = false;
                for (axis, target) in candidates {
                    if axis == 0 {
                        if su >= max_u {
                            continue;
                        }
                        if let Some(next) = insert_knot_in_vector(&ku, s.degree_u, target) {
                            ku = next;
                            inserted = true;
                            break;
                        }
                    } else if sv < max_v {
                        if let Some(next) = insert_knot_in_vector(&kv, s.degree_v, target) {
                            kv = next;
                            inserted = true;
                            break;
                        }
                    }
                }
                if !inserted {
                    // Span cap reached while a tolerance is still violated.
                    let (cap_err, cap_tol) = if let Some((_, _, err, tol)) = continuity_axis {
                        if !boundary_fail && !interior_fail {
                            (err, tol)
                        } else {
                            (boundary_dev.max(interior_dev), fit_tol)
                        }
                    } else {
                        (boundary_dev.max(interior_dev), fit_tol)
                    };
                    let mut result = assemble_result(spec, core, analysis);
                    result.warnings.push(Warning::SpanCapReached {
                        spans_u: su,
                        spans_v: sv,
                        max_error: cap_err,
                        tolerance: cap_tol,
                    });
                    result.metrics.pass = false;
                    result.metrics.solve_ms = start.elapsed().as_secs_f64() * 1000.0;
                    return Ok(result);
                }
                last_core = Some(core);
                last_analysis = Some(analysis);
                refinements += 1;
            }
            Err(e)
                if matches!(
                    e,
                    PatchError::ConflictingConstraints { .. }
                        | PatchError::RankDeficient(_)
                        | PatchError::SolverFailed(_)
                ) =>
            {
                // The coarse span grid cannot represent the constraints.
                // Refine while the span caps allow it.
                let can_u = su < max_u;
                let can_v = sv < max_v;
                if !can_u && !can_v {
                    return Err(e);
                }
                let prefer_u = can_u && (!can_v || su <= sv);
                let mut next: Option<Vec<f64>> = None;
                let mut which_u = false;
                if prefer_u {
                    next = insert_knot_in_vector(&ku, s.degree_u, 0.5);
                    which_u = true;
                }
                if next.is_none() && can_v {
                    next = insert_knot_in_vector(&kv, s.degree_v, 0.5);
                    which_u = false;
                }
                if next.is_none() && can_u {
                    next = insert_knot_in_vector(&ku, s.degree_u, 0.5);
                    which_u = true;
                }
                match next {
                    Some(k) => {
                        if which_u {
                            ku = k;
                        } else {
                            kv = k;
                        }
                        refinements += 1;
                        last_err = Some(e);
                    }
                    None => return Err(e),
                }
            }
            Err(e) => return Err(e),
        }
    }
    // Iteration budget exhausted.
    if let (Some(core), Some(analysis)) = (last_core, last_analysis) {
        let su = spans_from_knots(s.degree_u, &ku);
        let sv = spans_from_knots(s.degree_v, &kv);
        let fit_tol = s.fit_tolerance.max(0.0);
        let mut result = assemble_result(spec, core, analysis);
        result.warnings.push(Warning::SpanCapReached {
            spans_u: su,
            spans_v: sv,
            max_error: result.metrics.max_deviation,
            tolerance: fit_tol,
        });
        result.metrics.pass = false;
        result.metrics.solve_ms = start.elapsed().as_secs_f64() * 1000.0;
        Ok(result)
    } else {
        Err(last_err.unwrap_or_else(|| {
            PatchError::LimitExceeded("automatic refinement iteration budget exhausted".into())
        }))
    }
}

/// Shape-preserving single knot insertion for a solved result: insert the
/// knot on the surface (exact representation) and optionally re-solve with
/// the new knot vector when the fixture wants the new shape.
pub fn insert_surface_knot(
    surface: &NurbsSurface,
    param: f64,
    along_u: bool,
) -> Result<NurbsSurface, PatchError> {
    insert_knot_surface(surface, param, 1, along_u).map_err(PatchError::SolverFailed)
}

/// Remove one interior knot from a clamped uniform-like knot vector and
/// return the shape-approximating control grid is handled by the controller's
/// re-solve with `spans - 1`; this helper gives the new uniform knots.
pub fn knots_for_spans(degree: usize, spans: usize) -> Vec<f64> {
    uniform_clamped_knots(degree, spans.max(1))
}

#[allow(dead_code)]
fn _keep(side_for_edge: fn(&[f64], &[f64], usize, usize) -> BoundarySide) {
    let _ = side_for_edge;
}
