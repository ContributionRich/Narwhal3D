//! OURS typed rail-and-pipe modeling packet compiler.
//!
//! Compiles either an explicit homogeneous cubic NURBS rail or a single-span
//! Hermite endpoint/handle rail together with constant pipe radius and explicit
//! open/capped intent into a validated two-step `modeling::Batch` (unpublished
//! rail by default, published pipe).
//!
//! Draft-only: produces zero document mutations, zero Undo records, and zero
//! approval/Build/image/export consent. Execution goes exclusively through the
//! existing `modeling::Gate` and exact host `_construct`/`publish_steps` route.

use crate::{
    modeling::{Action, Batch, Step},
    provider::ToolDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const DEGREE: usize = 3;
const MAX_POINTS: usize = 64;
const SAMPLE_COUNT_MIN: usize = 8;
const SAMPLE_COUNT_MAX: usize = 24;
const DEFAULT_SAMPLE_COUNT: usize = 8;
const MAX_PACKET_BYTES: usize = 14_500;
const COORD_LIMIT: f64 = 1e6;
const HOMOGENEOUS_LIMIT: f64 = 1e9;
const WEIGHT_MIN: f64 = 1e-9;
const WEIGHT_MAX: f64 = 1e9;
const RADIUS_MIN: f64 = 1e-6;
const HANDLE_NORM_SQ_MIN: f64 = 1e-18;
const ENDPOINT_EPS: f64 = 1e-6;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RailInput {
    Nurbs {
        degree: usize,
        points: Vec<[f64; 4]>,
        knots: Vec<f64>,
        closed: bool,
    },
    Hermite {
        p0: [f64; 3],
        p3: [f64; 3],
        start_handle: [f64; 3],
        end_handle: [f64; 3],
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RailPipeDesignRequest {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub rail_step_id: Option<String>,
    #[serde(default)]
    pub pipe_step_id: Option<String>,
    #[serde(default)]
    pub rail_name: Option<String>,
    #[serde(default)]
    pub pipe_name: Option<String>,
    pub rail: RailInput,
    pub radius: f64,
    pub cap: bool,
    #[serde(default)]
    pub publish_rail: Option<bool>,
    #[serde(default)]
    pub sample_count: Option<usize>,
}

struct NormalizedRail {
    authoring_form: &'static str,
    points: Vec<[f64; 4]>,
    knots: Vec<f64>,
    closed: bool,
    hermite_derivatives: Option<([f64; 3], [f64; 3])>,
}

fn bounded(v: f64) -> bool {
    v.is_finite() && v.abs() <= COORD_LIMIT
}

fn positive_radius(v: f64) -> bool {
    bounded(v) && v > RADIUS_MIN
}

fn valid_vec3(v: &[f64; 3]) -> bool {
    v.iter().all(|x| bounded(*x))
}

fn norm_sq(v: &[f64; 3]) -> f64 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

fn dist_sq(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn valid_step_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 128 && !label.chars().any(char::is_control)
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}

fn dehomogenize(p: &[f64; 4]) -> Option<[f64; 3]> {
    let w = p[3];
    if !w.is_finite() || !(WEIGHT_MIN..=WEIGHT_MAX).contains(&w) {
        return None;
    }
    let xyz = [p[0] / w, p[1] / w, p[2] / w];
    if valid_vec3(&xyz) { Some(xyz) } else { None }
}

/// Convert openNURBS knot vector (length `n + p - 1`) to standard Cox-de Boor
/// knot vector (length `n + p + 1`) by repeating the first and last knots once.
fn standard_knots(opennurbs_knots: &[f64]) -> Option<Vec<f64>> {
    let first = *opennurbs_knots.first()?;
    let last = *opennurbs_knots.last()?;
    let mut full = Vec::with_capacity(opennurbs_knots.len() + 2);
    full.push(first);
    full.extend_from_slice(opennurbs_knots);
    full.push(last);
    Some(full)
}

fn find_span(n: usize, p: usize, u: f64, knots: &[f64]) -> Option<usize> {
    let u_min = *knots.get(p)?;
    let u_max = *knots.get(n)?;
    if u >= u_max {
        let mut span = n.checked_sub(1)?;
        while span > p {
            let k = *knots.get(span)?;
            if k < u_max {
                break;
            }
            span -= 1;
        }
        return Some(span);
    }
    if u <= u_min {
        let mut span = p;
        while span + 1 < n {
            let k_next = *knots.get(span + 1)?;
            if k_next > u_min {
                break;
            }
            span += 1;
        }
        return Some(span);
    }
    let mut low = p;
    let mut high = n;
    let mut mid = (low + high) / 2;
    while low < high {
        let k_mid = *knots.get(mid)?;
        let k_next = *knots.get(mid + 1)?;
        if u < k_mid {
            high = mid;
        } else if u >= k_next {
            low = mid + 1;
        } else {
            return Some(mid);
        }
        mid = (low + high) / 2;
    }
    Some(mid)
}

/// Exact Cox-de Boor basis functions N_{i,p}(u) and first derivatives N'_{i,p}(u)
/// for degree `p = 3` at parameter `u` in span `span`.
fn basis_and_first_deriv_cubic(span: usize, u: f64, knots: &[f64]) -> Option<([f64; 4], [f64; 4])> {
    let mut ndu = [[0.0_f64; 4]; 4];
    let mut left = [0.0_f64; 4];
    let mut right = [0.0_f64; 4];
    ndu[0][0] = 1.0;

    for j in 1..=DEGREE {
        let k_left = *knots.get(span + 1 - j)?;
        let k_right = *knots.get(span + j)?;
        left[j] = u - k_left;
        right[j] = k_right - u;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let denom = ndu[j][r];
            if denom.abs() <= 1e-30 {
                return None;
            }
            let temp = ndu[r][j - 1] / denom;
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }

    let mut basis = [0.0_f64; 4];
    for j in 0..=DEGREE {
        basis[j] = ndu[j][DEGREE];
    }

    let mut deriv = [0.0_f64; 4];
    for r in 0..=DEGREE {
        let mut d = 0.0;
        if r >= 1 {
            let denom = ndu[DEGREE][r - 1];
            if denom.abs() <= 1e-30 {
                return None;
            }
            d += ndu[r - 1][DEGREE - 1] / denom;
        }
        if r < DEGREE {
            let denom = ndu[DEGREE][r];
            if denom.abs() <= 1e-30 {
                return None;
            }
            d -= ndu[r][DEGREE - 1] / denom;
        }
        deriv[r] = (DEGREE as f64) * d;
    }

    Some((basis, deriv))
}

/// Evaluate exact rational cubic NURBS point `C(u)` and first derivative `C'(u)`.
fn evaluate_rational_cubic(
    points: &[[f64; 4]],
    opennurbs_knots: &[f64],
    u: f64,
) -> Option<([f64; 3], [f64; 3])> {
    let n = points.len();
    let knots = standard_knots(opennurbs_knots)?;
    let span = find_span(n, DEGREE, u, &knots)?;
    let (basis, d_basis) = basis_and_first_deriv_cubic(span, u, &knots)?;

    let mut cw = [0.0_f64; 4];
    let mut dcw = [0.0_f64; 4];
    for j in 0..=DEGREE {
        let idx = (span + j).checked_sub(DEGREE)?;
        let cp = points.get(idx)?;
        for c in 0..4 {
            cw[c] += basis[j] * cp[c];
            dcw[c] += d_basis[j] * cp[c];
        }
    }

    let w = cw[3];
    if !w.is_finite() || w.abs() <= 1e-18 {
        return None;
    }
    let pt = [cw[0] / w, cw[1] / w, cw[2] / w];
    let deriv = [
        (dcw[0] - dcw[3] * pt[0]) / w,
        (dcw[1] - dcw[3] * pt[1]) / w,
        (dcw[2] - dcw[3] * pt[2]) / w,
    ];
    if pt.iter().all(|x| x.is_finite()) && deriv.iter().all(|x| x.is_finite()) {
        Some((pt, deriv))
    } else {
        None
    }
}

fn normalize_rail(rail: &RailInput) -> Result<NormalizedRail, &'static str> {
    match rail {
        RailInput::Nurbs {
            degree,
            points,
            knots,
            closed,
        } => {
            if *degree != DEGREE {
                return Err("cubic_nurbs_degree_required");
            }
            if points.len() <= DEGREE || points.len() > MAX_POINTS {
                return Err("invalid_rail_control_points");
            }
            if knots.len() != points.len() + DEGREE - 1
                || !knots.iter().all(|k| bounded(*k))
                || !knots.windows(2).all(|w| w[0] <= w[1])
            {
                return Err("invalid_rail_knots");
            }
            let domain_start = *knots.get(DEGREE - 1).ok_or("invalid_rail_knots")?;
            let domain_end = *knots.get(points.len() - 1).ok_or("invalid_rail_knots")?;
            if !matches!(
                domain_start.partial_cmp(&domain_end),
                Some(std::cmp::Ordering::Less)
            ) {
                return Err("invalid_rail_knots");
            }
            let mut cartesian = Vec::with_capacity(points.len());
            for p in points {
                if !p
                    .iter()
                    .all(|x| x.is_finite() && x.abs() <= HOMOGENEOUS_LIMIT)
                {
                    return Err("invalid_rail_control_points");
                }
                let xyz = dehomogenize(p).ok_or("invalid_rail_control_points")?;
                cartesian.push(xyz);
            }
            let first_xyz = cartesian.first().ok_or("invalid_rail_control_points")?;
            if cartesian
                .iter()
                .all(|p| dist_sq(first_xyz, p) <= HANDLE_NORM_SQ_MIN)
            {
                return Err("degenerate_rail_geometry");
            }
            let (start_pt, _) = evaluate_rational_cubic(points, knots, domain_start)
                .ok_or("rail_evaluation_failed")?;
            let (end_pt, _) = evaluate_rational_cubic(points, knots, domain_end)
                .ok_or("rail_evaluation_failed")?;
            if *closed && dist_sq(&start_pt, &end_pt) > ENDPOINT_EPS * ENDPOINT_EPS {
                return Err("closed_rail_endpoints_mismatch");
            }
            Ok(NormalizedRail {
                authoring_form: "nurbs",
                points: points.clone(),
                knots: knots.clone(),
                closed: *closed,
                hermite_derivatives: None,
            })
        }
        RailInput::Hermite {
            p0,
            p3,
            start_handle,
            end_handle,
        } => {
            if !valid_vec3(p0)
                || !valid_vec3(p3)
                || !valid_vec3(start_handle)
                || !valid_vec3(end_handle)
            {
                return Err("invalid_hermite_rail");
            }
            if norm_sq(start_handle) <= HANDLE_NORM_SQ_MIN
                || norm_sq(end_handle) <= HANDLE_NORM_SQ_MIN
            {
                return Err("zero_rail_handle");
            }
            if dist_sq(p0, p3) <= HANDLE_NORM_SQ_MIN {
                return Err("degenerate_hermite_rail");
            }
            let p1 = [
                p0[0] + start_handle[0],
                p0[1] + start_handle[1],
                p0[2] + start_handle[2],
            ];
            let p2 = [
                p3[0] - end_handle[0],
                p3[1] - end_handle[1],
                p3[2] - end_handle[2],
            ];
            if !valid_vec3(&p1) || !valid_vec3(&p2) {
                return Err("invalid_hermite_rail");
            }
            let points = vec![
                [p0[0], p0[1], p0[2], 1.0],
                [p1[0], p1[1], p1[2], 1.0],
                [p2[0], p2[1], p2[2], 1.0],
                [p3[0], p3[1], p3[2], 1.0],
            ];
            let knots = vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            let start_deriv = [
                3.0 * start_handle[0],
                3.0 * start_handle[1],
                3.0 * start_handle[2],
            ];
            let end_deriv = [
                3.0 * end_handle[0],
                3.0 * end_handle[1],
                3.0 * end_handle[2],
            ];
            Ok(NormalizedRail {
                authoring_form: "hermite",
                points,
                knots,
                closed: false,
                hermite_derivatives: Some((start_deriv, end_deriv)),
            })
        }
    }
}

pub fn schema() -> Value {
    let v3 = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let p4 = json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4});
    json!({
        "type": "object",
        "properties": {
            "label": {"type": "string", "maxLength": 128},
            "rail_step_id": {"type": "string", "maxLength": 48},
            "pipe_step_id": {"type": "string", "maxLength": 48},
            "rail_name": {"type": "string", "maxLength": 96},
            "pipe_name": {"type": "string", "maxLength": 96},
            "rail": {
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {
                            "kind": {"const": "nurbs"},
                            "degree": {"type": "integer", "minimum": 3, "maximum": 3},
                            "points": {"type": "array", "items": p4, "minItems": 4, "maxItems": 64},
                            "knots": {"type": "array", "items": {"type": "number"}, "minItems": 6, "maxItems": 66},
                            "closed": {"type": "boolean"}
                        },
                        "required": ["kind", "degree", "points", "knots", "closed"],
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "properties": {
                            "kind": {"const": "hermite"},
                            "p0": v3,
                            "p3": v3,
                            "start_handle": v3,
                            "end_handle": v3
                        },
                        "required": ["kind", "p0", "p3", "start_handle", "end_handle"],
                        "additionalProperties": false
                    }
                ]
            },
            "radius": {"type": "number", "exclusiveMinimum": 0},
            "cap": {"type": "boolean"},
            "publish_rail": {"type": "boolean"},
            "sample_count": {"type": "integer", "minimum": 8, "maximum": 24}
        },
        "required": ["rail", "radius", "cap"],
        "additionalProperties": false
    })
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "narwhal_rail_pipe_design".into(),
        description: "Compile a draft cubic-NURBS or Hermite rail-and-pipe two-step batch (unpublished rail by default) with explicit radius/cap constraints. Draft-only; execute via narwhal_model.".into(),
        parameters: schema(),
    }
}

pub fn validate(args: &Map<String, Value>) -> Result<(), &'static str> {
    let request: RailPipeDesignRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_rail_pipe_design")?;
    compile(&request).map(|_| ())
}

pub fn compile_from_args(args: &Map<String, Value>) -> Result<Value, &'static str> {
    let request: RailPipeDesignRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_rail_pipe_design")?;
    compile(&request)
}

pub fn compile(request: &RailPipeDesignRequest) -> Result<Value, &'static str> {
    if !positive_radius(request.radius) {
        return Err("invalid_pipe_radius");
    }
    let label = request
        .label
        .as_deref()
        .unwrap_or("Rail pipe design")
        .to_owned();
    if !valid_label(&label) {
        return Err("invalid_rail_pipe_label");
    }
    let rail_step_id = request.rail_step_id.as_deref().unwrap_or("rail").to_owned();
    let pipe_step_id = request.pipe_step_id.as_deref().unwrap_or("pipe").to_owned();
    if !valid_step_id(&rail_step_id) || !valid_step_id(&pipe_step_id) {
        return Err("invalid_rail_pipe_step_id");
    }
    if rail_step_id == pipe_step_id {
        return Err("duplicate_modeling_step");
    }
    let rail_name = request.rail_name.as_deref().unwrap_or("Rail").to_owned();
    let pipe_name = request.pipe_name.as_deref().unwrap_or("Pipe").to_owned();
    if !valid_name(&rail_name) || !valid_name(&pipe_name) {
        return Err("invalid_rail_pipe_name");
    }
    let sample_count = request.sample_count.unwrap_or(DEFAULT_SAMPLE_COUNT);
    if !(SAMPLE_COUNT_MIN..=SAMPLE_COUNT_MAX).contains(&sample_count) {
        return Err("invalid_sample_count");
    }

    let normalized = normalize_rail(&request.rail)?;
    let publish_rail = request.publish_rail.unwrap_or(false);

    let rail_step = Step {
        id: rail_step_id.clone(),
        name: rail_name,
        action: Action::Nurbs {
            degree: DEGREE,
            points: normalized.points.clone(),
            knots: normalized.knots.clone(),
            closed: normalized.closed,
        },
        publish: publish_rail,
        replace: None,
    };
    let pipe_step = Step {
        id: pipe_step_id.clone(),
        name: pipe_name,
        action: Action::Pipe {
            source: rail_step_id.clone(),
            radius: request.radius,
            cap: request.cap,
        },
        publish: true,
        replace: None,
    };

    let pipe_references: Vec<String> = pipe_step
        .action
        .references()
        .into_iter()
        .map(str::to_owned)
        .collect();

    let batch = Batch {
        label,
        steps: vec![rail_step, pipe_step],
    };
    batch.validate(0.0)?;

    let domain_start = *normalized
        .knots
        .get(DEGREE - 1)
        .ok_or("invalid_rail_knots")?;
    let domain_end = *normalized
        .knots
        .get(normalized.points.len() - 1)
        .ok_or("invalid_rail_knots")?;
    let domain_span = domain_end - domain_start;

    let (start_point, eval_start_deriv) =
        evaluate_rational_cubic(&normalized.points, &normalized.knots, domain_start)
            .ok_or("rail_evaluation_failed")?;
    let (midpoint, _) = evaluate_rational_cubic(
        &normalized.points,
        &normalized.knots,
        domain_start + 0.5 * domain_span,
    )
    .ok_or("rail_evaluation_failed")?;
    let (end_point, eval_end_deriv) =
        evaluate_rational_cubic(&normalized.points, &normalized.knots, domain_end)
            .ok_or("rail_evaluation_failed")?;

    let (start_derivative, end_derivative) = normalized
        .hermite_derivatives
        .unwrap_or((eval_start_deriv, eval_end_deriv));

    let mut samples = Vec::with_capacity(sample_count);
    let denom = (sample_count - 1) as f64;
    for i in 0..sample_count {
        let fraction = (i as f64) / denom;
        let parameter = domain_start + fraction * domain_span;
        let (point, derivative) =
            evaluate_rational_cubic(&normalized.points, &normalized.knots, parameter)
                .ok_or("rail_evaluation_failed")?;
        samples.push(json!({
            "fraction": fraction,
            "parameter": parameter,
            "point": point,
            "derivative": derivative
        }));
    }

    let published_steps: Vec<&str> = batch
        .steps
        .iter()
        .filter(|s| s.publish)
        .map(|s| s.id.as_str())
        .collect();
    let unpublished_steps: Vec<&str> = batch
        .steps
        .iter()
        .filter(|s| !s.publish)
        .map(|s| s.id.as_str())
        .collect();

    let packet = json!({
        "schema": "narwhal.rail_pipe_design.v1",
        "draft_only": true,
        "applied": false,
        "requires_review": true,
        "batch": batch,
        "dependencies": {
            "rail_step_id": rail_step_id,
            "pipe_step_id": pipe_step_id,
            "pipe_references": pipe_references,
            "published_steps": published_steps,
            "unpublished_steps": unpublished_steps,
            "rail_published": publish_rail
        },
        "pipe_constraints": {
            "radius": request.radius,
            "cap": request.cap,
            "effective_cap_on_closed_rail": if normalized.closed { false } else { request.cap },
            "constant_radius_only": true,
            "kernel_refusal_authoritative": true,
            "control_polygon_curvature_safe_claim": false
        },
        "rail_summary": {
            "authoring_form": normalized.authoring_form,
            "degree": DEGREE,
            "control_point_count": normalized.points.len(),
            "knot_count": normalized.knots.len(),
            "closed": normalized.closed,
            "domain": [domain_start, domain_end],
            "start_point": start_point,
            "midpoint_normalized_domain": midpoint,
            "end_point": end_point,
            "start_derivative": start_derivative,
            "end_derivative": end_derivative,
            "authored_constraints_only": true,
            "global_curvature_bound_claimed": false,
            "global_clearance_proof_claimed": false
        },
        "sampling": {
            "parameterization": "normalized_domain_not_arc_length",
            "sample_count": sample_count,
            "certified_global_clearance": false,
            "samples": samples,
            "post_publication_inspection": {
                "tool": "narwhal_curve_samples",
                "mcp_tool": "narwhal.curve_samples",
                "available_only_when_rail_published": true,
                "rail_published": publish_rail,
                "recommended_arguments_template": {
                    "sample_count": 24,
                    "from_fraction": 0.0,
                    "to_fraction": 1.0
                }
            }
        }
    });
    if serde_json::to_vec(&packet)
        .map_err(|_| "rail_pipe_packet_budget")?
        .len()
        > MAX_PACKET_BYTES
    {
        return Err("rail_pipe_packet_budget");
    }
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx3(actual: &[Value], expected: [f64; 3]) {
        assert_eq!(actual.len(), 3);
        for (i, exp) in expected.iter().enumerate() {
            let v = actual[i].as_f64().unwrap();
            assert!((v - exp).abs() < 1e-12, "coord {i}: {v} != {exp}");
        }
    }

    #[test]
    fn literal_cubic_bezier_and_hermite_equivalence() {
        let nurbs_req = RailPipeDesignRequest {
            label: None,
            rail_step_id: None,
            pipe_step_id: None,
            rail_name: None,
            pipe_name: None,
            rail: RailInput::Nurbs {
                degree: 3,
                points: vec![
                    [0.0, 0.0, 0.0, 1.0],
                    [0.0, 0.0, 1.0, 1.0],
                    [2.0, 0.0, 1.0, 1.0],
                    [2.0, 0.0, 2.0, 1.0],
                ],
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                closed: false,
            },
            radius: 0.1,
            cap: true,
            publish_rail: None,
            sample_count: None,
        };
        let hermite_req = RailPipeDesignRequest {
            rail: RailInput::Hermite {
                p0: [0.0, 0.0, 0.0],
                p3: [2.0, 0.0, 2.0],
                start_handle: [0.0, 0.0, 1.0],
                end_handle: [0.0, 0.0, 1.0],
            },
            ..nurbs_req.clone()
        };

        let nurbs_out = compile(&nurbs_req).unwrap();
        let hermite_out = compile(&hermite_req).unwrap();

        assert_eq!(nurbs_out["batch"], hermite_out["batch"]);
        assert_eq!(nurbs_out["batch"]["steps"][0]["publish"], false);
        assert_eq!(nurbs_out["batch"]["steps"][1]["publish"], true);
        assert_eq!(nurbs_out["batch"]["steps"][1]["action"]["source"], "rail");
        assert_eq!(nurbs_out["batch"]["steps"][1]["action"]["radius"], 0.1);
        assert_eq!(nurbs_out["batch"]["steps"][1]["action"]["cap"], true);
        assert_eq!(
            nurbs_out["dependencies"]["published_steps"],
            json!(["pipe"])
        );
        approx3(
            nurbs_out["rail_summary"]["start_point"].as_array().unwrap(),
            [0.0, 0.0, 0.0],
        );
        approx3(
            nurbs_out["rail_summary"]["midpoint_normalized_domain"]
                .as_array()
                .unwrap(),
            [1.0, 0.0, 1.0],
        );
        approx3(
            nurbs_out["rail_summary"]["end_point"].as_array().unwrap(),
            [2.0, 0.0, 2.0],
        );
        approx3(
            hermite_out["rail_summary"]["start_derivative"]
                .as_array()
                .unwrap(),
            [0.0, 0.0, 3.0],
        );
        approx3(
            hermite_out["rail_summary"]["end_derivative"]
                .as_array()
                .unwrap(),
            [0.0, 0.0, 3.0],
        );
    }
}
