//! Post-solve analysis: boundary fit error, per-edge G0/G1/G2/G3 continuity
//! against the input boundaries and neighbour surfaces, internal knot-line
//! smoothness, parameterisation/fold checks, and metric aggregation.

use crate::boundary::{side_loop_point, surface_domain, LoopLayout};
use crate::math::*;
use crate::nurbs::*;
use crate::project::{closest_point, closest_point_curve};
use crate::solver::SolvedCore;
use crate::spec::*;

/// Boundary-fit measurement shared by the analyser, the auto refiner and the
/// UI status bar.
#[derive(Clone, Debug, Default)]
pub struct FitMeasurement {
    pub max_dev: f64,
    pub rms_dev: f64,
    pub edge_max: Vec<f64>,
    pub edge_rms: Vec<f64>,
    /// Side of the worst boundary-fit sample (loop-side parameter `s`).
    pub worst_side: Option<BoundarySide>,
    pub worst_s: f64,
    /// Worst parameter converted to surface `(u, v)`.
    pub worst_u: f64,
    pub worst_v: f64,
}

fn side_to_uv(surface: &NurbsSurface, side: BoundarySide, s: f64) -> (f64, f64) {
    let (u0, u1, v0, v1) = surface_domain(surface);
    let s = s.clamp(0.0, 1.0);
    match side {
        BoundarySide::Bottom => (u0 + (u1 - u0) * s, v0),
        BoundarySide::Right => (u1, v0 + (v1 - v0) * s),
        BoundarySide::Top => (u1 - (u1 - u0) * s, v1),
        BoundarySide::Left => (u0, v1 - (v1 - v0) * s),
    }
}

fn sample_edge_span(
    surface: &NurbsSurface,
    layout: &LoopLayout,
    span: &crate::boundary::EdgeSpan,
    lambda: f64,
) -> (Vec3, Vec3, f64) {
    let s = span.s0 + (span.s1 - span.s0) * lambda;
    let out = side_loop_point(surface, span.side, s);
    if let Some(curve) = layout.oriented.get(span.edge) {
        // Geometric closest point on the edge: compares the same spatial
        // location on the patch boundary and the input curve regardless of
        // parameterisation (exact polynomial edges keep their original
        // parameter, sampled rational edges are arc-length fitted).
        let (t, d) = closest_point_curve(curve, out);
        let target = curve.eval(t);
        (out, target, d)
    } else {
        (out, out, 0.0)
    }
}

/// Measure distance between the solved patch boundary and the input boundary
/// edges, tracking the worst sample for automatic knot insertion.
pub fn measure_fit(
    spec: &PatchSpec,
    surface: &NurbsSurface,
    layout: &LoopLayout,
) -> FitMeasurement {
    let n_edges = spec.edges.len();
    let mut m = FitMeasurement {
        edge_max: vec![0.0; n_edges],
        edge_rms: vec![0.0; n_edges],
        ..Default::default()
    };
    let samples = spec.settings.boundary_samples.clamp(4, 256);
    let mut sum_sq: Vec<f64> = vec![0.0; n_edges];
    let mut counts: Vec<usize> = vec![0; n_edges];
    let mut all_sq = 0.0;
    let mut all_n = 0usize;
    for sp in &layout.spans {
        if sp.edge >= n_edges {
            continue;
        }
        for k in 0..=samples {
            let lambda = k as f64 / samples as f64;
            let (out, target, _d) = sample_edge_span(surface, layout, sp, lambda);
            if !out.is_finite() || !target.is_finite() {
                m.max_dev = f64::INFINITY;
                m.edge_max[sp.edge] = f64::INFINITY;
                continue;
            }
            let d = out.distance(target);
            if d > m.edge_max[sp.edge] {
                m.edge_max[sp.edge] = d;
                if d > m.max_dev || m.worst_side.is_none() {
                    m.max_dev = d;
                    m.worst_side = Some(sp.side);
                    m.worst_s = (sp.s0 + (sp.s1 - sp.s0) * lambda).clamp(0.0, 1.0);
                    let (u, v) = side_to_uv(surface, sp.side, m.worst_s);
                    m.worst_u = u;
                    m.worst_v = v;
                }
            }
            sum_sq[sp.edge] += d * d;
            counts[sp.edge] += 1;
            all_sq += d * d;
            all_n += 1;
        }
    }
    for e in 0..n_edges {
        if counts[e] > 0 {
            m.edge_rms[e] = (sum_sq[e] / counts[e] as f64).sqrt();
        }
    }
    m.rms_dev = if all_n > 0 {
        (all_sq / all_n as f64).sqrt()
    } else {
        0.0
    };
    if !m.max_dev.is_finite() {
        m.max_dev = 1e300;
    }
    m
}

fn plane_angle_deg(a: Vec3, b: Vec3) -> f64 {
    let d = a.dot(b).abs().clamp(0.0, 1.0);
    d.acos().to_degrees()
}

fn normal_curvature(d: &SurfaceDerivs, normal: Vec3, w_unit: Vec3) -> f64 {
    let e = d.su.dot(d.su);
    let f = d.su.dot(d.sv);
    let g = d.sv.dot(d.sv);
    let det = e * g - f * f;
    if det.abs() <= 1e-24 * (e * g).max(1e-24) {
        return 0.0;
    }
    let r1 = d.su.dot(w_unit);
    let r2 = d.sv.dot(w_unit);
    let a = (g * r1 - f * r2) / det;
    let b = (e * r2 - f * r1) / det;
    let second = d.suu * (a * a) + d.suv * (2.0 * a * b) + d.svv * (b * b);
    second.dot(normal)
}

fn third_normal_derivative(
    surface: &NurbsSurface,
    u: f64,
    v: f64,
    d: &SurfaceDerivs,
    normal: Vec3,
    w_unit: Vec3,
) -> Option<f64> {
    let e = d.su.dot(d.su);
    let f = d.su.dot(d.sv);
    let g = d.sv.dot(d.sv);
    let det = e * g - f * f;
    if det.abs() <= 1e-24 * (e * g).max(1e-24) {
        return Some(0.0);
    }
    let r1 = d.su.dot(w_unit);
    let r2 = d.sv.dot(w_unit);
    let a = (g * r1 - f * r2) / det;
    let b = (e * r2 - f * r1) / det;
    let p30 = surface.partial_poly(u, v, 3, 0)?;
    let p21 = surface.partial_poly(u, v, 2, 1)?;
    let p12 = surface.partial_poly(u, v, 1, 2)?;
    let p03 = surface.partial_poly(u, v, 0, 3)?;
    let third =
        p30 * (a * a * a) + p21 * (3.0 * a * a * b) + p12 * (3.0 * a * b * b) + p03 * (b * b * b);
    Some(third.dot(normal))
}

fn internal_report(surface: &NurbsSurface, layout_scale: f64) -> InternalReport {
    let scale = layout_scale.max(1e-12);
    let eps = 1e-7;
    let (u0, u1, v0, v1) = surface_domain(surface);
    let mut c0_max = 0.0_f64;
    let mut c1_max = 0.0_f64;
    let mut c2_max = 0.0_f64;
    let mut note = String::new();

    let mut compare_pair = |a: SurfaceDerivs, b: SurfaceDerivs| {
        c0_max = c0_max.max(a.p.distance(b.p));
        c1_max = c1_max.max(a.su.distance(b.su)).max(a.sv.distance(b.sv));
        c2_max = c2_max
            .max(a.suu.distance(b.suu))
            .max(a.suv.distance(b.suv))
            .max(a.svv.distance(b.svv));
    };

    // Interior knot lines in U.
    for (uk, _mult) in distinct_interior_knots(&surface.knots_u, surface.degree_u, 1e-12) {
        for k in 1..=8 {
            let v = v0 + (v1 - v0) * k as f64 / 9.0;
            let left = surface.derivs((uk - eps).max(u0), v);
            let right = surface.derivs((uk + eps).min(u1), v);
            compare_pair(left, right);
        }
    }
    // Interior knot lines in V.
    for (vk, _mult) in distinct_interior_knots(&surface.knots_v, surface.degree_v, 1e-12) {
        for k in 1..=8 {
            let u = u0 + (u1 - u0) * k as f64 / 9.0;
            let down = surface.derivs(u, (vk - eps).max(v0));
            let up = surface.derivs(u, (vk + eps).min(v1));
            compare_pair(down, up);
        }
    }
    // Periodic seam (u0 vs u1).
    let periodic_seam = (surface.knots_u[surface.degree_u] - surface.knots_u[surface.nu()]).abs();
    let _ = periodic_seam;
    let mut seam_c0 = 0.0_f64;
    let mut seam_c1 = 0.0_f64;
    let mut seam_c2 = 0.0_f64;
    if surface.nu() >= 4 {
        // Only meaningful if first/last control columns agree; harmless
        // otherwise (it will simply report the boundary difference).
        let mut first_col_close = true;
        for j in 0..surface.nv() {
            if surface.control[0][j].distance(surface.control[surface.nu() - 1][j]) > 1e-4 * scale {
                first_col_close = false;
                break;
            }
        }
        if first_col_close {
            for k in 1..=8 {
                let v = v0 + (v1 - v0) * k as f64 / 9.0;
                let a = surface.derivs(u0, v);
                let b = surface.derivs(u1, v);
                seam_c0 = seam_c0.max(a.p.distance(b.p));
                seam_c1 = seam_c1.max(a.su.distance(b.su)).max(a.sv.distance(b.sv));
                seam_c2 = seam_c2
                    .max(a.suu.distance(b.suu))
                    .max(a.suv.distance(b.suv))
                    .max(a.svv.distance(b.svv));
            }
            compare_pair(surface.derivs(u0, 0.37), surface.derivs(u1, 0.37));
        }
    }
    let _ = (seam_c0, seam_c1, seam_c2);

    let c0_tol = 1e-6 * scale;
    let c1_tol = 1e-3 * scale;
    let c2_tol = 5e-2 * scale;
    let c0_pass = c0_max.is_finite() && c0_max <= c0_tol;
    let c1_pass = c1_max.is_finite() && c1_max <= c1_tol;
    let c2_pass = c2_max.is_finite() && c2_max <= c2_tol;
    if !c0_pass || !c1_pass || !c2_pass {
        note.push_str(&format!(
            "knot-line jumps: C0 {c0_max:.2e} (tol {c0_tol:.1e}), C1 {c1_max:.2e} (tol {c1_tol:.1e}), C2 {c2_max:.2e} (tol {c2_tol:.1e}); "
        ));
    }

    // Jacobian grid: folds and degenerate spans.
    let steps = 20usize;
    let mut poles = vec![vec![(0.0_f64, Vec3::zero()); steps + 1]; steps + 1];
    let mut normals = vec![vec![Vec3::zero(); steps + 1]; steps + 1];
    let mut min_jac = f64::INFINITY;
    let mut max_jac = 0.0_f64;
    let mut degenerate = 0usize;
    let mut interior_degenerate = 0usize;
    let degen_thresh = 1e-12 * scale * scale;
    for i in 0..=steps {
        let u = u0 + (u1 - u0) * i as f64 / steps as f64;
        for j in 0..=steps {
            let v = v0 + (v1 - v0) * j as f64 / steps as f64;
            let d = surface.derivs(u, v);
            let cross = d.su.cross(d.sv);
            let jn = cross.norm();
            poles[i][j] = (jn, d.p);
            if jn.is_finite() {
                min_jac = min_jac.min(jn);
                max_jac = max_jac.max(jn);
                if jn <= degen_thresh {
                    degenerate += 1;
                    if i > 0 && i < steps && j > 0 && j < steps {
                        interior_degenerate += 1;
                    }
                } else {
                    normals[i][j] = cross / jn;
                }
            } else {
                min_jac = 0.0;
            }
        }
    }
    let _ = poles;
    let mut folds = 0usize;
    for i in 0..=steps {
        for j in 0..=steps {
            let ni = normals[i][j];
            if ni.norm_sq() < 0.5 {
                continue;
            }
            if i + 1 <= steps {
                let no = normals[i + 1][j];
                if no.norm_sq() > 0.5 && ni.dot(no) < -0.25 {
                    folds += 1;
                }
            }
            if j + 1 <= steps {
                let no = normals[i][j + 1];
                if no.norm_sq() > 0.5 && ni.dot(no) < -0.25 {
                    folds += 1;
                }
            }
        }
    }
    let parameterization_ok = folds == 0 && interior_degenerate == 0 && min_jac.is_finite();
    if folds > 0 {
        note.push_str(&format!("{folds} folded local orientation flips; "));
    }
    if degenerate > 0 {
        note.push_str(&format!("{degenerate} degenerate Jacobian grid points; "));
    }
    if min_jac.is_finite() {
        min_jac = min_jac.max(0.0);
    }
    InternalReport {
        c0_max,
        c1_max,
        c2_max,
        c0_pass,
        c1_pass,
        c2_pass,
        min_jacobian: if min_jac.is_finite() { min_jac } else { 0.0 },
        max_jacobian: max_jac,
        fold_count: folds,
        degenerate_span_count: degenerate,
        parameterization_ok,
        note: note.trim_end().to_string(),
    }
}

fn parameterization_warnings(
    spec: &PatchSpec,
    layout: &LoopLayout,
    surface: &NurbsSurface,
) -> Vec<Warning> {
    let mut out = Vec::new();
    let lengths: Vec<f64> = layout.edge_lengths.clone();
    if let (Some(mn), Some(mx)) = (
        lengths
            .iter()
            .copied()
            .filter(|v| *v > 0.0)
            .reduce(f64::min),
        lengths.iter().copied().reduce(f64::max),
    ) {
        if mn > 0.0 && mx / mn > 25.0 {
            out.push(Warning::PoorParameterization {
                note: format!(
                    "boundary edge lengths are uneven (longest/shortest = {:.1})",
                    mx / mn
                ),
            });
        }
    }
    // Corner tangency: compare incoming edge end tangent with outgoing start
    // tangent.
    let n = layout.oriented.len();
    for k in 0..n {
        let c = &layout.oriented[k];
        let next = &layout.oriented[(k + 1) % n];
        let t_in = c
            .derivs(c.t_max(), 1)
            .get(1)
            .copied()
            .unwrap_or(Vec3::zero());
        let t_out = next
            .derivs(next.t_min(), 1)
            .get(1)
            .copied()
            .unwrap_or(Vec3::zero());
        if t_in.norm() > 1e-14 * layout.scale && t_out.norm() > 1e-14 * layout.scale {
            let ang = angle_deg(t_in, t_out);
            if ang > 177.0 {
                out.push(Warning::PoorParameterization {
                    note: format!("corner {k} has a near-tangent turn ({ang:.2} deg)"),
                });
            }
        }
    }
    // A corner whose curvature comb would double back due to sharp fold in
    // parameter grid is already flagged by the Jacobian analysis.
    let _ = (spec, surface);
    out
}

/// Full post-solve analysis, producing reports and aggregate metrics.
pub fn analyze(spec: &PatchSpec, core: &SolvedCore) -> Result<AnalysisOutput, PatchError> {
    let surface = &core.surface;
    let layout = &core.template.layout;
    let settings = &spec.settings;
    let scale = layout.scale.max(1e-12);
    let fit = measure_fit(spec, surface, layout);
    let fit_tol = settings.fit_tolerance.max(0.0);
    let eps_tol = 1e-9 * scale;
    let mut warnings: Vec<Warning> = core.warnings.clone();
    warnings.extend(parameterization_warnings(spec, layout, surface));

    let n_edges = spec.edges.len();
    let mut edges = Vec::with_capacity(n_edges);
    let boundary_samples = settings.boundary_samples.clamp(4, 256);
    let mut g1_max_all = 0.0_f64;
    let mut g2_max_all = 0.0_f64;
    // Tangent-plane mismatch at the patch corners (the fixed corner CV is
    // shared by two boundary directions, so a single neighbour cannot
    // generally be matched there).  Reported separately from the edge metric.
    let mut corner_angle = [0.0_f64; 4];

    for e in 0..n_edges {
        let edge = &spec.edges[e];
        let mut g0_max = fit.edge_max.get(e).copied().unwrap_or(0.0);
        let g0_rms = fit.edge_rms.get(e).copied().unwrap_or(0.0);
        let mut g1_max = 0.0_f64;
        let mut g2_max = 0.0_f64;
        let mut g3_max = 0.0_f64;
        let mut note = String::new();
        let mut neighbour_checked = false;
        let neighbour = edge.neighbour.filter(|idx| *idx < spec.neighbours.len());
        if let Some(nb) = neighbour {
            let neighbour_surface = &spec.neighbours[nb].surface;
            neighbour_checked = true;
            let spans: Vec<_> = layout.spans.iter().filter(|s| s.edge == e).collect();
            let mut third_unsupported = false;
            let order_now = core.template.effective_orders.get(e).copied().unwrap_or(0);
            // Corner influence is confined to `order` spline spans at each
            // end of a side; the first/last span widths come from the actual
            // (possibly non-uniform) knot vector.  The margin is capped so a
            // very coarse patch still measures its middle region.
            let side_info = |side: BoundarySide| -> (usize, Vec<f64>, usize) {
                match side {
                    BoundarySide::Bottom | BoundarySide::Top => {
                        (surface.degree_u, surface.knots_u.clone(), surface.nu())
                    }
                    BoundarySide::Left | BoundarySide::Right => {
                        (surface.degree_v, surface.knots_v.clone(), surface.nv())
                    }
                }
            };
            let mut edge_unmeasurable = false;
            for sp in spans {
                let (sd, sk, sn) = side_info(sp.side);
                let dom = (sk[sn] - sk[sd]).max(1e-300);
                let first = (sk[sd + 1] - sk[sd]) / dom;
                let last = (sk[sn] - sk[sn - 1]) / dom;
                let margin_lo = if sp.s0 <= 1e-9 {
                    (order_now as f64 * first).min(0.4)
                } else {
                    0.0
                };
                let margin_hi = if sp.s1 >= 1.0 - 1e-9 {
                    (order_now as f64 * last).min(0.4)
                } else {
                    0.0
                };
                let s_lo = sp.s0 + (sp.s1 - sp.s0) * margin_lo;
                let s_hi = sp.s1 - (sp.s1 - sp.s0) * margin_hi;
                if !(s_hi > s_lo) {
                    edge_unmeasurable = true;
                    continue;
                }
                for k in 0..=boundary_samples {
                    let lambda = k as f64 / boundary_samples.max(1) as f64;
                    let s = s_lo + (s_hi - s_lo) * lambda;
                    let (p, q_constraint) = {
                        let arc = sp.arc0 + (sp.arc1 - sp.arc0) * lambda;
                        let p = side_loop_point(surface, sp.side, s);
                        let q = layout
                            .tables
                            .get(e)
                            .map(|t| t.point_at(&layout.oriented[e], arc))
                            .unwrap_or(p);
                        (p, q)
                    };
                    let _ = q_constraint;
                    let (un, vn, nd) = closest_point(neighbour_surface, p);
                    if nd.is_finite() {
                        g0_max = g0_max.max(nd);
                    }
                    let (u, v) = side_to_uv(surface, sp.side, s);
                    let dp = surface.derivs(u, v);
                    let dn = neighbour_surface.derivs(un, vn);
                    let Some(np) = dp.su.cross(dp.sv).normalized() else {
                        g1_max = g1_max.max(180.0);
                        continue;
                    };
                    let Some(nn) = dn.su.cross(dn.sv).normalized() else {
                        g1_max = g1_max.max(180.0);
                        continue;
                    };
                    let ang = plane_angle_deg(np, nn);
                    g1_max = g1_max.max(ang);
                    // Boundary loop-direction tangent on the patch.
                    let t_raw = match sp.side {
                        BoundarySide::Bottom => dp.su,
                        BoundarySide::Right => dp.sv,
                        BoundarySide::Top => dp.su * -1.0,
                        BoundarySide::Left => dp.sv * -1.0,
                    };
                    let t_unit = match t_raw.normalized() {
                        Some(t) => t,
                        None => continue,
                    };
                    let w = match np.cross(t_unit).normalized() {
                        Some(w) => w,
                        None => continue,
                    };
                    let w_n = match (w - nn * w.dot(nn)).normalized() {
                        Some(x) => x,
                        None => continue,
                    };
                    let sign = if np.dot(nn) >= 0.0 { 1.0 } else { -1.0 };
                    let kp = normal_curvature(&dp, np, w);
                    let kn = sign * normal_curvature(&dn, nn, w_n);
                    if kp.is_finite() && kn.is_finite() {
                        g2_max = g2_max.max((kp - kn).abs());
                    }
                    if core.template.effective_orders.get(e).copied().unwrap_or(0) >= 3 {
                        match (
                            third_normal_derivative(surface, u, v, &dp, np, w),
                            third_normal_derivative(neighbour_surface, un, vn, &dn, nn, w_n),
                        ) {
                            (Some(tp), Some(tn)) => {
                                let diff = (tp - sign * tn).abs();
                                if diff.is_finite() {
                                    g3_max = g3_max.max(diff);
                                }
                            }
                            _ => third_unsupported = true,
                        }
                    }
                }
            }
            // Corner tangent-plane mismatch at both ends of every span.
            for sp in layout.spans.iter().filter(|s| s.edge == e) {
                for (s_corner, corner_idx) in [
                    (0.0_f64, sp.side as usize),
                    (1.0_f64, (sp.side as usize + 1) % 4),
                ] {
                    let (u, v) = side_to_uv(surface, sp.side, s_corner);
                    let dp = surface.derivs(u, v);
                    let (Some(np), Some(patch_p)) = (dp.su.cross(dp.sv).normalized(), Some(dp.p))
                    else {
                        continue;
                    };
                    let (un, vn, _) = closest_point(neighbour_surface, patch_p);
                    let dn = neighbour_surface.derivs(un, vn);
                    if let Some(nn) = dn.su.cross(dn.sv).normalized() {
                        let ang = plane_angle_deg(np, nn);
                        if ang.is_finite() {
                            corner_angle[corner_idx] = corner_angle[corner_idx].max(ang);
                        }
                    }
                }
            }
            if edge_unmeasurable {
                note.push_str("edge is corner-dominated (no measurable interior); ");
            }
            if third_unsupported {
                note.push_str("G3 skipped on a non-polynomial neighbour; ");
            }
            if g0_max > fit_tol + eps_tol {
                note.push_str(&format!("G0 deviation {g0_max:.3e}; "));
            }
            if g1_max > settings.angle_tolerance_deg {
                note.push_str(&format!("G1 angle {g1_max:.3} deg; "));
            }
            if g2_max > settings.curvature_tolerance {
                note.push_str(&format!("G2 curvature {g2_max:.3e}; "));
            }
        }
        let g0_pass = g0_max.is_finite() && g0_max <= fit_tol + eps_tol;
        let order = core.template.effective_orders.get(e).copied().unwrap_or(0);
        let g1_tol = settings.angle_tolerance_deg;
        let g2_tol = settings.curvature_tolerance;
        let g3_tol = settings.curvature_tolerance / scale;
        let pass_g1 = if order >= 1 && neighbour_checked {
            g1_max <= g1_tol + 1e-9 && g0_pass
        } else {
            true
        };
        let pass_g2 = if order >= 2 && neighbour_checked {
            g2_max <= g2_tol + 1e-12 && pass_g1
        } else {
            true
        };
        let pass_g3 = if order >= 3 && neighbour_checked {
            g3_max <= g3_tol + 1e-12 && pass_g2
        } else {
            true
        };
        if order > 0 && neighbour.is_none() {
            note.push_str("continuity requested without an active neighbour; treated as G0; ");
        }
        g1_max_all = g1_max_all.max(g1_max);
        g2_max_all = g2_max_all.max(g2_max);
        edges.push(EdgeReport {
            edge: e,
            name: edge.name.clone(),
            continuity: edge.continuity,
            neighbour: edge.neighbour,
            g0_max,
            g0_rms,
            g1_max_deg: g1_max,
            g2_max,
            g3_max,
            pass_g0: g0_pass,
            pass_g1,
            pass_g2,
            pass_g3,
            note: note.trim_end().to_string(),
        });
    }

    for (corner, angle) in corner_angle.iter().enumerate() {
        if *angle > settings.angle_tolerance_deg.max(1e-9) {
            warnings.push(Warning::TwistConflict {
                corner,
                angle_deg: *angle,
            });
        }
    }

    let internal = internal_report(surface, layout.scale);
    if !internal.parameterization_ok {
        // Surface still valid; the warning clarifies that the grid folded or
        // degenerated in the interior.
        warnings.push(Warning::PoorParameterization {
            note: "surface parameterisation has a fold or degenerate interior span".into(),
        });
    }

    // Interior constraint residuals, split into hard constraints (a
    // pass/fail criterion) and soft hints (energy-weighted, reported only).
    let mut interior_hard_max = 0.0_f64;
    let mut interior_hard_sq = 0.0_f64;
    let mut interior_hard_n = 0usize;
    let mut interior_soft_max = 0.0_f64;
    let mut interior_soft_sq = 0.0_f64;
    let mut interior_soft_n = 0usize;
    for pp in &core.prepared {
        let p = surface.eval(pp.u, pp.v);
        let dev = if p.is_finite() {
            p.distance(pp.target)
        } else {
            f64::INFINITY
        };
        if pp.hard {
            interior_hard_max = interior_hard_max.max(dev);
            if dev.is_finite() {
                interior_hard_sq += dev * dev;
                interior_hard_n += 1;
            }
        } else {
            interior_soft_max = interior_soft_max.max(dev);
            if dev.is_finite() {
                interior_soft_sq += dev * dev;
                interior_soft_n += 1;
            }
        }
    }
    let interior_max = interior_hard_max;
    let interior_rms = if interior_hard_n > 0 {
        (interior_hard_sq / interior_hard_n as f64).sqrt()
    } else {
        0.0
    };
    let interior_soft_rms = if interior_soft_n > 0 {
        (interior_soft_sq / interior_soft_n as f64).sqrt()
    } else {
        0.0
    };

    let (spans_u, spans_v) = surface_span_counts(surface);
    let max_deviation = fit.max_dev.max(interior_hard_max);
    let edges_pass = edges
        .iter()
        .all(|ed| ed.pass_g0 && ed.pass_g1 && ed.pass_g2 && ed.pass_g3);
    let hard_tol = settings.conflict_tolerance * scale;
    let hard_pass =
        core.hard_residual.is_finite() && core.hard_residual <= hard_tol * 10.0 + 1e-12 * scale;
    let tolerance_pass = max_deviation <= fit_tol + eps_tol;
    let pass = edges_pass
        && hard_pass
        && tolerance_pass
        && internal.c0_pass
        && internal.parameterization_ok;
    if !hard_pass {
        warnings.push(Warning::PoorParameterization {
            note: format!(
                "hard-constraint residual {:.3e} exceeds tolerance {:.3e}",
                core.hard_residual, hard_tol
            ),
        });
    }
    let metrics = Metrics {
        solve_ms: 0.0,
        spans_u,
        spans_v,
        cv_count: surface.nu() * surface.nv(),
        unknown_count: core.template.n_unknown,
        constraint_count: core.hard_constraint_count + core.soft_constraint_count,
        hard_constraint_count: core.hard_constraint_count,
        soft_constraint_count: core.soft_constraint_count,
        max_deviation,
        rms_deviation: fit.rms_dev,
        max_angle_deg: g1_max_all,
        max_curvature_error: g2_max_all,
        interior_max_error: interior_max,
        interior_rms_error: interior_rms,
        interior_soft_max_error: interior_soft_max,
        interior_soft_rms_error: interior_soft_rms,
        hard_residual: core.hard_residual,
        condition_estimate: core.condition_estimate,
        refinement_iterations: core.refinement_iterations,
        pass,
    };

    Ok(AnalysisOutput {
        edges,
        internal,
        metrics,
        warnings,
        fit,
    })
}

/// Output bundle of [`analyze`].
pub struct AnalysisOutput {
    pub edges: Vec<EdgeReport>,
    pub internal: InternalReport,
    pub metrics: Metrics,
    pub warnings: Vec<Warning>,
    pub fit: FitMeasurement,
}
