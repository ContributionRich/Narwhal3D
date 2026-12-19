//! Top-level solve pipeline: build template, project/prepare constraints,
//! assemble the fairness energy, add soft/hard constraints, solve the banded
//! KKT system and hand the result to the analyser.

use crate::analyze::{analyze, FitMeasurement};
use crate::boundary::{build_template_with_knots, surface_domain, LoopLayout, Template};
use crate::energy::{add_soft_point, assemble_energy, hard_point_constraint, solve_kkt, HardRow};
use crate::math::*;
use crate::nurbs::*;
use crate::project::*;
use crate::spec::*;

/// One interior / guide / reference sample after parameterisation and
/// optional projection.
#[derive(Clone, Debug)]
pub struct PreparedPoint {
    pub label: String,
    pub origin: Vec3,
    pub target: Vec3,
    pub u: f64,
    pub v: f64,
    pub weight: f64,
    pub hard: bool,
}

/// Complete result of one direct solve on a fixed knot grid.
pub struct SolvedCore {
    pub template: Template,
    pub surface: NurbsSurface,
    pub hard_residual: f64,
    pub condition_estimate: f64,
    pub active_constraints: usize,
    pub hard_constraint_count: usize,
    pub soft_constraint_count: usize,
    pub energy_membrane: f64,
    pub energy_thin_plate: f64,
    pub warnings: Vec<Warning>,
    pub trim_loops: Vec<TrimLoop>,
    pub prepared: Vec<PreparedPoint>,
    pub refinement_iterations: usize,
    pub diagnostics: Diagnostics,
}

fn normalize_params(layout: &LoopLayout) -> f64 {
    // Scale used for parameter-space tolerances.
    if layout.scale.is_finite() && layout.scale > 1e-12 {
        layout.scale
    } else {
        1.0
    }
}

fn validate_trim_inputs(spec: &PatchSpec, warnings: &mut Vec<Warning>) -> Vec<TrimLoop> {
    let mut out = Vec::new();
    for (idx, l) in spec.settings.trim_loops.iter().enumerate() {
        match validate_trim_loop(l) {
            Ok(()) => out.push(l.clone()),
            Err(reason) => warnings.push(Warning::TrimLoopInvalid {
                loop_index: idx,
                reason,
            }),
        }
    }
    out
}

fn energy_quadrature(surface: &NurbsSurface) -> (f64, f64) {
    let (u0, u1, v0, v1) = surface_domain(surface);
    let quad = gauss_legendre(8);
    let du = u1 - u0;
    let dv = v1 - v0;
    let mut em = 0.0;
    let mut eb = 0.0;
    for &(xi, wi) in &quad {
        let u = u0 + du * 0.5 * (xi + 1.0);
        let wu = wi * du * 0.5;
        for &(eta, wj) in &quad {
            let v = v0 + dv * 0.5 * (eta + 1.0);
            let w = wu * wj * dv * 0.5;
            let d = surface.derivs(u, v);
            if !d.p.is_finite()
                || !d.su.is_finite()
                || !d.sv.is_finite()
                || !d.suu.is_finite()
                || !d.suv.is_finite()
                || !d.svv.is_finite()
            {
                continue;
            }
            em += w * (d.su.dot(d.su) + d.sv.dot(d.sv));
            eb += w * (d.suu.dot(d.suu) + 2.0 * d.suv.dot(d.suv) + d.svv.dot(d.svv));
        }
    }
    (em, eb)
}

/// Build a template and solve it with the supplied knot vectors.
pub fn solve_with_knots(
    spec: &PatchSpec,
    knots_u: Vec<f64>,
    knots_v: Vec<f64>,
    refinement_iterations: usize,
) -> Result<SolvedCore, PatchError> {
    let settings = &spec.settings;
    if !settings.fit_tolerance.is_finite() || settings.fit_tolerance < 0.0 {
        return Err(PatchError::InvalidInput(
            "fit_tolerance must be finite and >= 0".into(),
        ));
    }
    if !settings.angle_tolerance_deg.is_finite() || settings.angle_tolerance_deg < 0.0 {
        return Err(PatchError::InvalidInput(
            "angle_tolerance_deg must be finite and >= 0".into(),
        ));
    }
    if !settings.curvature_tolerance.is_finite() || settings.curvature_tolerance < 0.0 {
        return Err(PatchError::InvalidInput(
            "curvature_tolerance must be finite and >= 0".into(),
        ));
    }
    if !settings.conflict_tolerance.is_finite() || settings.conflict_tolerance <= 0.0 {
        return Err(PatchError::InvalidInput(
            "conflict_tolerance must be finite and > 0".into(),
        ));
    }
    if !settings.regularization.is_finite()
        || settings.regularization < 0.0
        || settings.regularization > 1.0
    {
        return Err(PatchError::InvalidInput(
            "regularization must be in [0, 1]".into(),
        ));
    }
    let spans_u = spans_from_knots(settings.degree_u, &knots_u);
    let spans_v = spans_from_knots(settings.degree_v, &knots_v);
    if spans_u == 0 || spans_v == 0 {
        return Err(PatchError::InvalidInput(
            "knot vectors do not contain a span".into(),
        ));
    }
    let mut template =
        build_template_with_knots(spec, spans_u, spans_v, Some(&knots_u), Some(&knots_v))?;
    template.hard.reserve(64);
    let mut warnings = std::mem::take(&mut template.warnings);
    let layout_scale = normalize_params(&template.layout);
    let fixed_tol = settings.conflict_tolerance * layout_scale;

    let mut trim_loops = validate_trim_inputs(spec, &mut warnings);
    // Projection target resolution.
    let projection = &settings.projection;
    let projection_requested = projection.mode != ProjectionMode::None || projection.use_as_trim;
    let mut effective_projection = projection.mode.clone();
    let mut target_surface: Option<&NurbsSurface> = None;
    if projection.mode != ProjectionMode::None && projection.apply_to_interior {
        let target_idx = projection.target.or(if spec.neighbours.is_empty() {
            None
        } else {
            Some(0)
        });
        match target_idx {
            Some(idx) if idx < spec.neighbours.len() => {
                let t = &spec.neighbours[idx].surface;
                if t.validate().is_ok() {
                    target_surface = Some(t);
                } else {
                    warnings.push(Warning::ProjectionUnavailable {
                        reason: "target surface is invalid".into(),
                    });
                    effective_projection = ProjectionMode::None;
                }
            }
            _ => {
                warnings.push(Warning::ProjectionUnavailable {
                    reason: "no target neighbour surface is available".into(),
                });
                effective_projection = ProjectionMode::None;
            }
        }
    } else if projection.mode != ProjectionMode::None {
        effective_projection = ProjectionMode::None;
    }
    if !projection_requested {
        effective_projection = ProjectionMode::None;
    }

    let mut prepared: Vec<PreparedPoint> = Vec::new();
    let mut hard_new: Vec<HardRow> = Vec::new();

    let map_point = |p: Vec3,
                     template: &Template,
                     warnings: &mut Vec<Warning>,
                     projected_miss: &mut bool|
     -> (Vec3, f64, f64) {
        let mut q = p;
        if let Some(target) = target_surface {
            match &effective_projection {
                ProjectionMode::None => {}
                mode => match project_with_mode(target, p, mode) {
                    Some(x) if x.is_finite() => q = x,
                    _ => {
                        if !*projected_miss {
                            warnings.push(Warning::ProjectionUnavailable {
                                reason: "projection missed a point; kept the original point".into(),
                            });
                            *projected_miss = true;
                        }
                    }
                },
            }
        }
        let (u, v, _) = closest_point(&template.surface, q);
        (q, u, v)
    };

    // Interior points.
    let mut projected_miss = false;
    for (idx, ip) in spec.interior_points.iter().enumerate() {
        if !ip.point.is_finite() {
            return Err(PatchError::InvalidInput(format!(
                "interior point {idx} is non-finite"
            )));
        }
        if !ip.weight.is_finite() || ip.weight < 0.0 {
            return Err(PatchError::InvalidInput(format!(
                "interior point {idx} has invalid weight"
            )));
        }
        let (q, u, v) = map_point(ip.point, &template, &mut warnings, &mut projected_miss);
        let name = if ip.name.is_empty() {
            format!("point {idx}")
        } else {
            ip.name.clone()
        };
        let pp = PreparedPoint {
            label: name,
            origin: ip.point,
            target: q,
            u,
            v,
            weight: ip.weight,
            hard: ip.hard,
        };
        prepared.push(pp);
    }
    // Interior curves / guide curves.
    for (ci, ic) in spec.interior_curves.iter().enumerate() {
        ic.curve
            .validate()
            .map_err(|m| PatchError::InvalidInput(format!("interior curve {ci}: {m}")))?;
        if !ic.weight.is_finite() || ic.weight < 0.0 {
            return Err(PatchError::InvalidInput(format!(
                "interior curve {ci} has invalid weight"
            )));
        }
        if ic.hard && ic.mode == GuideMode::Curvature && settings.guide_sample_count > 0 {
            // hard guide curves are handled like dense point constraints
        }
        let factor = match ic.mode {
            GuideMode::Position => 1usize,
            GuideMode::Tangent => 2,
            GuideMode::Curvature => 4,
        };
        let count = (settings.guide_sample_count.max(4) * factor).clamp(4, 129);
        let samples = sample_curve(&ic.curve, count);
        let per_weight = ic.weight / count as f64;
        for (si, s) in samples.iter().enumerate() {
            if !s.is_finite() {
                continue;
            }
            let (q, u, v) = map_point(*s, &template, &mut warnings, &mut projected_miss);
            let label = if ic.name.is_empty() {
                format!("guide {ci} sample {si}")
            } else {
                format!("guide '{}' sample {si}", ic.name)
            };
            prepared.push(PreparedPoint {
                label,
                origin: *s,
                target: q,
                u,
                v,
                weight: per_weight,
                hard: ic.hard,
            });
        }
        // If trimming is requested, try to turn a closed interior curve into
        // a parameter-space trim loop on the patch.
        if settings.projection.use_as_trim {
            let params: Vec<(f64, f64)> = sample_curve(&ic.curve, 49)
                .iter()
                .map(|p| {
                    let q = if let Some(target) = target_surface {
                        project_with_mode(target, *p, &effective_projection).unwrap_or(*p)
                    } else {
                        *p
                    };
                    let (u, v, _) = closest_point(&template.surface, q);
                    let (u0, u1, v0, v1) = surface_domain(&template.surface);
                    (
                        ((u - u0) / (u1 - u0).max(1e-300)).clamp(0.0, 1.0),
                        ((v - v0) / (v1 - v0).max(1e-300)).clamp(0.0, 1.0),
                    )
                })
                .collect();
            match trim_loop_from_params(&params) {
                Some(l) => trim_loops.push(l),
                None => warnings.push(Warning::TrimLoopInvalid {
                    loop_index: trim_loops.len(),
                    reason: format!("interior curve {ci} does not close in patch parameter space"),
                }),
            }
        }
    }
    // Reference cloud proximity (soft).
    if let Some(ref cloud) = settings.reference {
        if cloud.weight.is_finite() && cloud.weight > 0.0 && !cloud.points.is_empty() {
            let n = cloud.points.len().min(2048);
            let w = cloud.weight / n as f64;
            for (ri, p) in cloud.points.iter().take(n).enumerate() {
                if !p.is_finite() {
                    continue;
                }
                let (u, v, _) = closest_point(&template.surface, *p);
                prepared.push(PreparedPoint {
                    label: format!("reference {ri}"),
                    origin: *p,
                    target: *p,
                    u,
                    v,
                    weight: w,
                    hard: false,
                });
            }
        }
    }

    // Add hard rows to the template.
    let mut hard_constraint_count = template.hard.len();
    for pp in &prepared {
        if !pp.hard {
            continue;
        }
        if pp.weight == 0.0 {
            continue;
        }
        if let Some(row) = hard_point_constraint(
            &template.surface,
            &template.unknown_of,
            pp.u,
            pp.v,
            pp.target,
            pp.label.clone(),
            fixed_tol,
        )? {
            hard_new.push(row);
            hard_constraint_count += 1;
        }
    }
    template.hard.extend(hard_new);

    // Assemble energy, add soft constraints, solve.
    let (mut h, mut rhs, _delta) = assemble_energy(
        template.surface.degree_u,
        &template.surface.knots_u,
        template.surface.nu(),
        template.surface.degree_v,
        &template.surface.knots_v,
        template.surface.nv(),
        &template.surface.control,
        &template.unknown_of,
        template.n_unknown,
        settings.fairness.clamp(0.0, 1.0),
        settings.regularization,
    )?;
    let energy_scale = if h.n > 0 {
        h.max_abs_diag().max(1e-12)
    } else {
        1.0
    };
    let mut soft_constraint_count = 0usize;
    for pp in &prepared {
        if pp.hard {
            continue;
        }
        if pp.weight <= 0.0 {
            continue;
        }
        add_soft_point(
            &template.surface,
            &template.unknown_of,
            &mut h,
            &mut rhs,
            pp.u,
            pp.v,
            pp.target,
            pp.weight * energy_scale,
        );
        soft_constraint_count += 1;
    }

    let kkt = solve_kkt(&h, &rhs, &template.hard, fixed_tol)?;

    // Apply solution to the control net.
    let nu = template.surface.nu();
    let nv = template.surface.nv();
    let mut control = template.surface.control.clone();
    for i in 0..nu {
        for j in 0..nv {
            let flat = i * nv + j;
            if let Some(k) = template.unknown_of[flat] {
                if k >= kkt.x.len() {
                    return Err(PatchError::Internal(
                        "unknown mapping exceeds solution vector".into(),
                    ));
                }
                control[i][j] = kkt.x[k];
            }
        }
    }
    let mut surface = NurbsSurface::new(
        template.surface.degree_u,
        template.surface.degree_v,
        template.surface.knots_u.clone(),
        template.surface.knots_v.clone(),
        control,
    );
    // Re-apply weights (template is polynomial; keep general).
    if !template.surface.weights.is_empty() && template.surface.is_rational() {
        surface.weights = template.surface.weights.clone();
    }
    surface
        .validate()
        .map_err(|m| PatchError::NonFinite(format!("solved surface invalid: {m}")))?;
    template.surface = surface.clone();

    let (em, eb) = energy_quadrature(&surface);
    let mut diagnostics = Diagnostics {
        solver: "direct banded Cholesky + Schur KKT".into(),
        log: Vec::new(),
        knot_spans_u: distinct_interior_knots(&surface.knots_u, surface.degree_u, 1e-12)
            .into_iter()
            .map(|(u, _)| u)
            .collect(),
        knot_spans_v: distinct_interior_knots(&surface.knots_v, surface.degree_v, 1e-12)
            .into_iter()
            .map(|(u, _)| u)
            .collect(),
        energy_membrane: em,
        energy_thin_plate: eb,
    };
    diagnostics.log.push(format!(
        "solve: {} unknown CVs, {} hard, {} soft, {} active KKT constraints, condition ~{:.3e}",
        template.n_unknown,
        hard_constraint_count,
        soft_constraint_count,
        kkt.active_constraints,
        kkt.condition_estimate
    ));
    if matches!(effective_projection, ProjectionMode::Directional { .. })
        && target_surface.is_some()
    {
        diagnostics
            .log
            .push("directional projection applied to interior constraints".into());
    }

    Ok(SolvedCore {
        template,
        surface,
        hard_residual: kkt.hard_residual,
        condition_estimate: kkt.condition_estimate,
        active_constraints: kkt.active_constraints,
        hard_constraint_count,
        soft_constraint_count,
        energy_membrane: em,
        energy_thin_plate: eb,
        warnings,
        trim_loops,
        prepared,
        refinement_iterations,
        diagnostics,
    })
}

/// Build the final [`PatchResult`] from a solved core and layout analysis.
pub fn finish_result(spec: &PatchSpec, core: SolvedCore) -> Result<PatchResult, PatchError> {
    let analysis = analyze(spec, &core)?;
    Ok(assemble_result(spec, core, analysis))
}

/// Assemble a [`PatchResult`], adding soft-constraint diagnostics.
pub fn assemble_result(
    spec: &PatchSpec,
    core: SolvedCore,
    analysis: crate::analyze::AnalysisOutput,
) -> PatchResult {
    let mut result = PatchResult {
        surface: core.surface.clone(),
        edges: analysis.edges,
        internal: analysis.internal,
        metrics: analysis.metrics,
        warnings: analysis.warnings,
        diagnostics: core.diagnostics,
        trim_loops: core.trim_loops.clone(),
        periodic_u: core.template.periodic_u,
    };
    // Soft constraint warnings, capped to keep status output readable.
    let fit_tol = spec.settings.fit_tolerance.max(1e-15);
    let mut soft_warned = 0usize;
    for pp in &core.prepared {
        if pp.hard || pp.weight <= 0.0 {
            continue;
        }
        let p = core.surface.eval(pp.u, pp.v);
        let dev = p.distance(pp.target);
        if dev.is_finite() && dev > fit_tol.max(1e-9) && soft_warned < 6 {
            result.warnings.push(Warning::SoftConstraintNotMet {
                label: pp.label.clone(),
                deviation: dev,
            });
            soft_warned += 1;
        }
    }
    result
}

fn knots_for_explicit(spec: &PatchSpec) -> Result<(Vec<f64>, Vec<f64>), PatchError> {
    let s = &spec.settings;
    let build = |degree: usize,
                 spans: usize,
                 fixed: &Option<Vec<f64>>,
                 label: &str|
     -> Result<Vec<f64>, PatchError> {
        if let Some(k) = fixed {
            if k.len() < 2 * (degree + 1) {
                return Err(PatchError::InvalidInput(format!(
                    "fixed_knots_{label} is too short"
                )));
            }
            if k.windows(2).any(|w| w[1] < w[0] - 1e-12) || k.iter().any(|v| !v.is_finite()) {
                return Err(PatchError::InvalidInput(format!(
                    "fixed_knots_{label} must be finite and non-decreasing"
                )));
            }
            Ok(k.clone())
        } else {
            Ok(uniform_clamped_knots(degree, spans))
        }
    };
    let ku = build(s.degree_u, s.spans_u, &s.fixed_knots_u, "u")?;
    let kv = build(s.degree_v, s.spans_v, &s.fixed_knots_v, "v")?;
    Ok((ku, kv))
}

/// Solve explicitly using the span counts / fixed knot vectors in settings.
pub fn solve_explicit(spec: &PatchSpec) -> Result<PatchResult, PatchError> {
    let start = std::time::Instant::now();
    let (ku, kv) = knots_for_explicit(spec)?;
    let core = solve_with_knots(spec, ku, kv, 0)?;
    let mut res = finish_result(spec, core)?;
    res.metrics.solve_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(res)
}

/// Whole-patch fit error used by the automatic refiner and the analyser.
pub fn measure_fit(
    spec: &PatchSpec,
    surface: &NurbsSurface,
    layout: &LoopLayout,
) -> FitMeasurement {
    crate::analyze::measure_fit(spec, surface, layout)
}

/// Public entry point.  Dispatches to auto refinement or explicit solve.
pub fn solve(spec: &PatchSpec) -> Result<PatchResult, PatchError> {
    if spec.settings.auto_fit {
        crate::refine::solve_auto(spec)
    } else {
        solve_explicit(spec)
    }
}

/// Convenience wrapper that solves and serialises the result.
pub fn solve_json(spec_json: &str) -> Result<String, PatchError> {
    let spec: PatchSpec = serde_json::from_str(spec_json)
        .map_err(|e| PatchError::InvalidInput(format!("spec JSON: {e}")))?;
    let result = solve(&spec)?;
    serde_json::to_string(&result)
        .map_err(|e| PatchError::Internal(format!("result serialisation: {e}")))
}
