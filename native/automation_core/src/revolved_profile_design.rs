//! OURS: exact degree-3 rational meridian-to-revolve authoring compiler.
//!
//! Compiles an explicit radius/height degree-3 NURBS meridian control polygon,
//! weights, knots, axis frame, sweep, and open/solid intent into a validated
//! `modeling::Batch` (`Action::Nurbs` followed by dependent `Action::Revolve`)
//! plus full derivation metadata.
//!
//! No curve fitting, no fairness/G2 claim, no invented wall thickness or end
//! caps, and no document mutation or approval authority live in this module.

use crate::{
    modeling::{Action, Batch, Step},
    provider::ToolDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const TOOL_NAME: &str = "narwhal_revolved_profile_design";
pub const MCP_TOOL_NAME: &str = "narwhal.revolved_profile_design";
pub const MERIDIAN_DEGREE: usize = 3;
pub const MIN_CONTROLS: usize = MERIDIAN_DEGREE + 1;
pub const MAX_CONTROLS: usize = 32;
pub const MAX_DRAFT_BYTES: usize = 15_360;
pub const PROFILE_STEP_ID: &str = "meridian_profile";
pub const REVOLVE_STEP_ID: &str = "revolved_vessel";

const COORD_LIMIT: f64 = 1e6;
const HOMOGENEOUS_LIMIT: f64 = 1e9;
const MIN_WEIGHT: f64 = 1e-9;
const MAX_WEIGHT: f64 = 1e9;
const MIN_AXIS_LEN: f64 = 1e-9;
const DEFAULT_TOLERANCE: f64 = 1e-6;
const EXACTNESS_NOTE: &str = "Exactness refers strictly to the specified rational NURBS meridian and revolved surface; no curve fitting, fairness, G2 continuity, wall thickness, or invented end caps are claimed.";
const NEXT_STEP_NOTE: &str = "Draft only (not staged or applied). Stage `batch` through `narwhal_model` (in-app) or `narwhal.model` (MCP) for explicit human Review or user-enabled Build execution.";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RevolvedProfileDesign {
    pub label: String,
    pub name: String,
    pub meridian_controls: Vec<[f64; 2]>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub closed: bool,
    pub axis_origin: [f64; 3],
    pub axis_direction: [f64; 3],
    #[serde(default)]
    pub radial_direction: Option<[f64; 3]>,
    pub start_degrees: f64,
    pub end_degrees: f64,
    pub solid: bool,
    #[serde(default)]
    pub tolerance: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeridianFrameDerivation {
    pub origin: [f64; 3],
    pub axis_unit: [f64; 3],
    pub radial_unit: [f64; 3],
    pub transverse_unit: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RevolvedProfileDerivation {
    pub degree: usize,
    pub frame: MeridianFrameDerivation,
    pub meridian_controls: Vec<[f64; 2]>,
    pub weights: Vec<f64>,
    pub knots: Vec<f64>,
    pub domain: [f64; 2],
    pub cartesian_world_controls: Vec<[f64; 3]>,
    pub homogeneous_world_controls: Vec<[f64; 4]>,
    pub start_point: [f64; 3],
    pub midpoint: [f64; 3],
    pub end_point: [f64; 3],
    pub midsection_start_point: [f64; 3],
    pub midsection_quarter_turn_point: Option<[f64; 3]>,
    pub start_degrees: f64,
    pub end_degrees: f64,
    pub sweep_degrees: f64,
    pub full_turn: bool,
    pub closed_meridian: bool,
    pub solid_intent: bool,
    pub profile_step_id: String,
    pub revolve_step_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CompiledRevolvedProfileDraft {
    pub status: String,
    pub applied: bool,
    pub staged: bool,
    pub batch: Batch,
    pub derivation: RevolvedProfileDerivation,
    pub exactness_note: String,
    pub next_step: String,
}

fn bounded(v: f64) -> bool {
    v.is_finite() && v.abs() <= COORD_LIMIT
}

fn bounded_vec3(v: [f64; 3]) -> bool {
    v.iter().all(|c| bounded(*c))
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = norm3(v);
    if !len.is_finite() || len <= MIN_AXIS_LEN {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

fn valid_label(s: &str, max_len: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max_len && !s.chars().any(char::is_control)
}

fn profile_step_name(vessel_name: &str) -> String {
    let suffix = " Meridian Profile";
    let mut name = format!("{vessel_name}{suffix}");
    if name.len() <= 96 {
        return name;
    }
    let budget = 96usize.saturating_sub(suffix.len());
    let mut end = 0;
    for (idx, ch) in vessel_name.char_indices() {
        let next = idx + ch.len_utf8();
        if next > budget {
            break;
        }
        end = next;
    }
    name.clear();
    name.push_str(&vessel_name[..end]);
    name.push_str(suffix);
    name
}

fn build_frame(
    origin: [f64; 3],
    axis_direction: [f64; 3],
    radial_direction: Option<[f64; 3]>,
) -> Result<MeridianFrameDerivation, &'static str> {
    if !bounded_vec3(origin) {
        return Err("invalid_axis_origin");
    }
    if !bounded_vec3(axis_direction) {
        return Err("invalid_axis_direction");
    }
    let axis_unit = normalize3(axis_direction).ok_or("zero_axis")?;
    let radial_unit = match radial_direction {
        Some(raw) => {
            if !bounded_vec3(raw) {
                return Err("invalid_radial_direction");
            }
            let proj = dot3(raw, axis_unit);
            let ortho = [
                raw[0] - proj * axis_unit[0],
                raw[1] - proj * axis_unit[1],
                raw[2] - proj * axis_unit[2],
            ];
            normalize3(ortho).ok_or("collinear_radial_direction")?
        }
        None => {
            // OURS: deterministic right-handed meridian frame when radial_direction is omitted.
            let candidate = if dot3(axis_unit, [1.0, 0.0, 0.0]).abs() < 0.9 {
                [1.0, 0.0, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            let proj = dot3(candidate, axis_unit);
            let ortho = [
                candidate[0] - proj * axis_unit[0],
                candidate[1] - proj * axis_unit[1],
                candidate[2] - proj * axis_unit[2],
            ];
            normalize3(ortho).ok_or("zero_axis")?
        }
    };
    let transverse_unit = normalize3(cross3(axis_unit, radial_unit)).ok_or("zero_axis")?;
    Ok(MeridianFrameDerivation {
        origin,
        axis_unit,
        radial_unit,
        transverse_unit,
    })
}

/// Rodrigues' rotation formula for rotating `point` around `(origin, axis_unit)`
/// by `degrees` following the right-hand rule.
pub fn rotate_point_around_axis(
    point: [f64; 3],
    origin: [f64; 3],
    axis_unit: [f64; 3],
    degrees: f64,
) -> [f64; 3] {
    let rad = degrees.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let rel = [
        point[0] - origin[0],
        point[1] - origin[1],
        point[2] - origin[2],
    ];
    let k_cross_v = cross3(axis_unit, rel);
    let k_dot_v = dot3(axis_unit, rel);
    let one_minus_cos = 1.0 - cos_a;
    [
        origin[0] + rel[0] * cos_a + k_cross_v[0] * sin_a + axis_unit[0] * k_dot_v * one_minus_cos,
        origin[1] + rel[1] * cos_a + k_cross_v[1] * sin_a + axis_unit[1] * k_dot_v * one_minus_cos,
        origin[2] + rel[2] * cos_a + k_cross_v[2] * sin_a + axis_unit[2] * k_dot_v * one_minus_cos,
    ]
}

/// Exact rational De Boor evaluation for an openNURBS-style knot vector of length
/// `points.len() + degree - 1` (which omits the two superfluous outer knots).
pub fn evaluate_world_nurbs(
    degree: usize,
    points: &[[f64; 4]],
    knots: &[f64],
    t: f64,
) -> Result<[f64; 3], &'static str> {
    let n = points.len();
    if degree == 0
        || n <= degree
        || knots.len() != n + degree - 1
        || !t.is_finite()
        || knots.iter().any(|k| !k.is_finite())
        || !knots.windows(2).all(|w| w[0] <= w[1])
    {
        return Err("invalid_nurbs_evaluation");
    }
    let u_min = *knots.get(degree - 1).ok_or("invalid_nurbs_evaluation")?;
    let u_max = *knots.get(n - 1).ok_or("invalid_nurbs_evaluation")?;
    if u_min >= u_max || t < u_min - 1e-12 || t > u_max + 1e-12 {
        return Err("parameter_out_of_domain");
    }
    let u_eval = t.clamp(u_min, u_max);

    // Pad with the two outer knots to form the standard length (n + degree + 1) knot vector.
    let first_knot = *knots.first().ok_or("invalid_nurbs_evaluation")?;
    let last_knot = *knots.last().ok_or("invalid_nurbs_evaluation")?;
    let mut padded = Vec::with_capacity(n + degree + 1);
    padded.push(first_knot);
    padded.extend_from_slice(knots);
    padded.push(last_knot);

    // Find knot span k in [degree, n - 1] such that padded[k] <= u_eval < padded[k + 1]
    // (or k = n - 1 when u_eval == u_max).
    let span = if (u_eval - u_max).abs() <= 1e-15 {
        n - 1
    } else {
        let mut chosen = degree;
        for idx in degree..n {
            let left = *padded.get(idx).ok_or("invalid_nurbs_evaluation")?;
            let right = *padded.get(idx + 1).ok_or("invalid_nurbs_evaluation")?;
            if u_eval >= left && u_eval < right {
                chosen = idx;
                break;
            }
        }
        chosen
    };

    let mut d: Vec<[f64; 4]> = Vec::with_capacity(degree + 1);
    for j in 0..=degree {
        let pt = *points
            .get(span - degree + j)
            .ok_or("invalid_nurbs_evaluation")?;
        d.push(pt);
    }

    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i = span - degree + j;
            let left = *padded.get(i).ok_or("invalid_nurbs_evaluation")?;
            let right = *padded
                .get(i + 1 + degree - r)
                .ok_or("invalid_nurbs_evaluation")?;
            let denom = right - left;
            let alpha = if denom.abs() <= 1e-15 {
                0.0
            } else {
                (u_eval - left) / denom
            };
            let prev = *d.get(j - 1).ok_or("invalid_nurbs_evaluation")?;
            let curr = *d.get(j).ok_or("invalid_nurbs_evaluation")?;
            if let Some(slot) = d.get_mut(j) {
                *slot = [
                    (1.0 - alpha) * prev[0] + alpha * curr[0],
                    (1.0 - alpha) * prev[1] + alpha * curr[1],
                    (1.0 - alpha) * prev[2] + alpha * curr[2],
                    (1.0 - alpha) * prev[3] + alpha * curr[3],
                ];
            }
        }
    }

    let h = *d.get(degree).ok_or("invalid_nurbs_evaluation")?;
    if !h[3].is_finite() || h[3] <= MIN_WEIGHT {
        return Err("invalid_homogeneous_weight");
    }
    Ok([h[0] / h[3], h[1] / h[3], h[2] / h[3]])
}

impl RevolvedProfileDesign {
    pub fn compile(&self) -> Result<CompiledRevolvedProfileDraft, &'static str> {
        if !valid_label(&self.label, 128) {
            return Err("invalid_label");
        }
        if !valid_label(&self.name, 96) {
            return Err("invalid_vessel_name");
        }
        let tol = match self.tolerance {
            Some(t) if t.is_finite() && t > 0.0 && t <= 1.0 => t,
            Some(_) => return Err("invalid_tolerance"),
            None => DEFAULT_TOLERANCE,
        };
        let n = self.meridian_controls.len();
        if !(MIN_CONTROLS..=MAX_CONTROLS).contains(&n) {
            return Err("invalid_control_count");
        }
        if self.weights.len() != n {
            return Err("weight_count_mismatch");
        }
        if self.knots.len() != n + MERIDIAN_DEGREE - 1 {
            return Err("knot_count_mismatch");
        }
        if !self.knots.iter().all(|k| bounded(*k)) || !self.knots.windows(2).all(|w| w[0] <= w[1]) {
            return Err("invalid_knots");
        }
        let u_min = *self.knots.get(MERIDIAN_DEGREE - 1).ok_or("invalid_knots")?;
        let u_max = *self.knots.get(n - 1).ok_or("invalid_knots")?;
        if u_min >= u_max {
            return Err("degenerate_knot_domain");
        }

        let first_ctrl = *self
            .meridian_controls
            .first()
            .ok_or("invalid_control_count")?;
        let mut any_positive_radius = false;
        let mut any_extent = false;
        for &[radius, height] in &self.meridian_controls {
            if !radius.is_finite() || !height.is_finite() {
                return Err("invalid_meridian_control");
            }
            if radius < 0.0 {
                return Err("negative_radius");
            }
            if !bounded(radius) || !bounded(height) {
                return Err("meridian_control_out_of_bounds");
            }
            if radius > MIN_AXIS_LEN {
                any_positive_radius = true;
            }
            let dr = radius - first_ctrl[0];
            let dh = height - first_ctrl[1];
            if (dr * dr + dh * dh).sqrt() > MIN_AXIS_LEN {
                any_extent = true;
            }
        }
        if !any_positive_radius || !any_extent {
            return Err("degenerate_meridian");
        }

        for &w in &self.weights {
            if !w.is_finite() || !(MIN_WEIGHT..=MAX_WEIGHT).contains(&w) {
                return Err("invalid_weight");
            }
        }

        if self.closed {
            let first = *self
                .meridian_controls
                .first()
                .ok_or("invalid_control_count")?;
            let last = *self
                .meridian_controls
                .last()
                .ok_or("invalid_control_count")?;
            let dr = first[0] - last[0];
            let dh = first[1] - last[1];
            if (dr * dr + dh * dh).sqrt() > 1e-9 {
                return Err("open_meridian_marked_closed");
            }
        }

        if !self.start_degrees.is_finite()
            || !self.end_degrees.is_finite()
            || self.start_degrees.abs() > 360.0
            || self.end_degrees.abs() > 720.0
        {
            return Err("invalid_sweep");
        }
        let sweep_degrees = self.end_degrees - self.start_degrees;
        if !(sweep_degrees > 1e-6 && sweep_degrees <= 360.0) {
            return Err("invalid_sweep");
        }
        let full_turn = (sweep_degrees - 360.0).abs() <= 1e-6;

        // Require explicit open/solid intent; never invent wall thickness or end caps.
        if self.solid {
            if !self.closed {
                return Err("open_profile_cannot_prove_solid");
            }
            if !full_turn {
                return Err("partial_sweep_cannot_prove_solid");
            }
        }

        let frame = build_frame(self.axis_origin, self.axis_direction, self.radial_direction)?;
        let axis_end = [
            frame.origin[0] + frame.axis_unit[0],
            frame.origin[1] + frame.axis_unit[1],
            frame.origin[2] + frame.axis_unit[2],
        ];
        if !bounded_vec3(axis_end) {
            return Err("invalid_axis_origin");
        }

        let mut cartesian_world_controls = Vec::with_capacity(n);
        let mut homogeneous_world_controls = Vec::with_capacity(n);
        for (&[radius, height], &weight) in self.meridian_controls.iter().zip(self.weights.iter()) {
            let world = [
                frame.origin[0] + radius * frame.radial_unit[0] + height * frame.axis_unit[0],
                frame.origin[1] + radius * frame.radial_unit[1] + height * frame.axis_unit[1],
                frame.origin[2] + radius * frame.radial_unit[2] + height * frame.axis_unit[2],
            ];
            if !bounded_vec3(world) {
                return Err("world_control_out_of_bounds");
            }
            let homogeneous = [
                weight * world[0],
                weight * world[1],
                weight * world[2],
                weight,
            ];
            if !homogeneous
                .iter()
                .all(|c| c.is_finite() && c.abs() <= HOMOGENEOUS_LIMIT)
            {
                return Err("homogeneous_control_out_of_bounds");
            }
            cartesian_world_controls.push(world);
            homogeneous_world_controls.push(homogeneous);
        }

        let start_point = evaluate_world_nurbs(
            MERIDIAN_DEGREE,
            &homogeneous_world_controls,
            &self.knots,
            u_min,
        )?;
        let midpoint = evaluate_world_nurbs(
            MERIDIAN_DEGREE,
            &homogeneous_world_controls,
            &self.knots,
            0.5 * (u_min + u_max),
        )?;
        let end_point = evaluate_world_nurbs(
            MERIDIAN_DEGREE,
            &homogeneous_world_controls,
            &self.knots,
            u_max,
        )?;
        if self.closed {
            let gap = norm3([
                start_point[0] - end_point[0],
                start_point[1] - end_point[1],
                start_point[2] - end_point[2],
            ]);
            if !gap.is_finite() || gap > 1e-9 {
                return Err("open_meridian_marked_closed");
            }
        }
        let midsection_start_point =
            rotate_point_around_axis(midpoint, frame.origin, frame.axis_unit, self.start_degrees);
        let midsection_quarter_turn_point = if sweep_degrees >= 90.0 - 1e-6 {
            Some(rotate_point_around_axis(
                midpoint,
                frame.origin,
                frame.axis_unit,
                self.start_degrees + 90.0,
            ))
        } else {
            None
        };

        let profile_step = Step {
            id: PROFILE_STEP_ID.into(),
            name: profile_step_name(&self.name),
            publish: false,
            replace: None,
            action: Action::Nurbs {
                degree: MERIDIAN_DEGREE,
                points: homogeneous_world_controls.clone(),
                knots: self.knots.clone(),
                closed: self.closed,
            },
        };
        let revolve_step = Step {
            id: REVOLVE_STEP_ID.into(),
            name: self.name.clone(),
            publish: true,
            replace: None,
            action: Action::Revolve {
                source: PROFILE_STEP_ID.into(),
                axis_start: frame.origin,
                axis_end,
                start_degrees: self.start_degrees,
                end_degrees: self.end_degrees,
                solid: self.solid,
            },
        };
        let batch = Batch {
            label: self.label.clone(),
            steps: vec![profile_step, revolve_step],
        };
        batch.validate(tol)?;

        let draft = CompiledRevolvedProfileDraft {
            status: "revolved_profile_draft".into(),
            applied: false,
            staged: false,
            batch,
            derivation: RevolvedProfileDerivation {
                degree: MERIDIAN_DEGREE,
                frame,
                meridian_controls: self.meridian_controls.clone(),
                weights: self.weights.clone(),
                knots: self.knots.clone(),
                domain: [u_min, u_max],
                cartesian_world_controls,
                homogeneous_world_controls,
                start_point,
                midpoint,
                end_point,
                midsection_start_point,
                midsection_quarter_turn_point,
                start_degrees: self.start_degrees,
                end_degrees: self.end_degrees,
                sweep_degrees,
                full_turn,
                closed_meridian: self.closed,
                solid_intent: self.solid,
                profile_step_id: PROFILE_STEP_ID.into(),
                revolve_step_id: REVOLVE_STEP_ID.into(),
            },
            exactness_note: EXACTNESS_NOTE.into(),
            next_step: NEXT_STEP_NOTE.into(),
        };
        let serialized_len = serde_json::to_vec(&draft)
            .map_err(|_| "revolved_profile_serialization_failed")?
            .len();
        if serialized_len > MAX_DRAFT_BYTES {
            return Err("revolved_profile_draft_budget");
        }
        Ok(draft)
    }
}

pub fn schema() -> Value {
    let vec3 = json!({"type":"array","items":{"type":"number","minimum":-1e6,"maximum":1e6},"minItems":3,"maxItems":3});
    json!({
        "type":"object",
        "properties":{
            "label":{"type":"string","minLength":1,"maxLength":128},
            "name":{"type":"string","minLength":1,"maxLength":96},
            "meridian_controls":{"type":"array","minItems":MIN_CONTROLS,"maxItems":MAX_CONTROLS,"items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-1e6,"maximum":1e6}}},
            "weights":{"type":"array","minItems":MIN_CONTROLS,"maxItems":MAX_CONTROLS,"items":{"type":"number","minimum":1e-9,"maximum":1e9}},
            "knots":{"type":"array","minItems":MIN_CONTROLS+MERIDIAN_DEGREE-1,"maxItems":MAX_CONTROLS+MERIDIAN_DEGREE-1,"items":{"type":"number","minimum":-1e6,"maximum":1e6}},
            "closed":{"type":"boolean"},
            "axis_origin":vec3,
            "axis_direction":vec3,
            "radial_direction":vec3,
            "start_degrees":{"type":"number","minimum":-360,"maximum":360},
            "end_degrees":{"type":"number","minimum":-720,"maximum":720},
            "solid":{"type":"boolean"},
            "tolerance":{"type":"number","exclusiveMinimum":0,"maximum":1}
        },
        "required":["label","name","meridian_controls","weights","knots","closed","axis_origin","axis_direction","start_degrees","end_degrees","solid"],
        "additionalProperties":false
    })
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_NAME.into(),
        description: "Compile an explicit degree-3 rational meridian ([radius,height], weights, knots, axis frame, sweep, open/solid intent) into a validated narwhal_model draft batch (nurbs + revolve) with derivation metadata. Draft-only; never executes or invents caps.".into(),
        parameters: schema(),
    }
}

pub fn parse_and_compile(
    args: &Map<String, Value>,
) -> Result<CompiledRevolvedProfileDraft, &'static str> {
    let design: RevolvedProfileDesign = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_revolved_profile_design")?;
    design.compile()
}

pub fn validate(args: &Map<String, Value>) -> Result<(), &'static str> {
    parse_and_compile(args).map(|_| ())
}

pub fn compile_value(args: &Map<String, Value>) -> Result<Value, &'static str> {
    let draft = parse_and_compile(args)?;
    serde_json::to_value(draft).map_err(|_| "revolved_profile_serialization_failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vessel_design() -> RevolvedProfileDesign {
        RevolvedProfileDesign {
            label: "Compile revolved vessel".into(),
            name: "Exact Vessel".into(),
            meridian_controls: vec![[2.0, 0.0], [3.0, 1.0], [1.0, 3.0], [2.0, 4.0]],
            weights: vec![1.0, 1.0, 1.0, 1.0],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            closed: false,
            axis_origin: [0.0, 0.0, 0.0],
            axis_direction: [0.0, 0.0, 1.0],
            radial_direction: None,
            start_degrees: 0.0,
            end_degrees: 360.0,
            solid: false,
            tolerance: None,
        }
    }

    #[test]
    fn unit_weight_vessel_compiles_with_exact_midpoint_and_quarter_turn() {
        let draft = vessel_design().compile().unwrap();
        assert_eq!(draft.status, "revolved_profile_draft");
        assert!(!draft.applied);
        assert!(!draft.staged);
        assert_eq!(draft.batch.steps.len(), 2);
        assert_eq!(draft.batch.steps[0].id, PROFILE_STEP_ID);
        assert!(!draft.batch.steps[0].publish);
        assert_eq!(draft.batch.steps[1].id, REVOLVE_STEP_ID);
        assert!(draft.batch.steps[1].publish);
        assert_eq!(
            draft.batch.steps[1].action.references(),
            vec![PROFILE_STEP_ID]
        );
        for (got, want) in draft.derivation.midpoint.iter().zip([2.0, 0.0, 2.0]) {
            assert!((got - want).abs() < 1e-12);
        }
        let quarter = draft.derivation.midsection_quarter_turn_point.unwrap();
        for (got, want) in quarter.iter().zip([0.0, 2.0, 2.0]) {
            assert!((got - want).abs() < 1e-12);
        }
        for (got, want) in draft.derivation.start_point.iter().zip([2.0, 0.0, 0.0]) {
            assert!((got - want).abs() < 1e-12);
        }
        for (got, want) in draft.derivation.end_point.iter().zip([2.0, 0.0, 4.0]) {
            assert!((got - want).abs() < 1e-12);
        }
    }

    #[test]
    fn nonunit_weight_scales_homogeneous_coordinates() {
        let mut design = vessel_design();
        design.weights[1] = 2.0;
        let draft = design.compile().unwrap();
        assert_eq!(
            draft.derivation.homogeneous_world_controls[1],
            [6.0, 0.0, 2.0, 2.0]
        );
    }

    #[test]
    fn negative_radius_zero_axis_and_open_solid_refuse_by_name() {
        let mut neg = vessel_design();
        neg.meridian_controls[2][0] = -0.1;
        assert_eq!(neg.compile().unwrap_err(), "negative_radius");

        let mut zero_ax = vessel_design();
        zero_ax.axis_direction = [0.0, 0.0, 0.0];
        assert_eq!(zero_ax.compile().unwrap_err(), "zero_axis");

        let mut open_solid = vessel_design();
        open_solid.solid = true;
        assert_eq!(
            open_solid.compile().unwrap_err(),
            "open_profile_cannot_prove_solid"
        );
    }
}
