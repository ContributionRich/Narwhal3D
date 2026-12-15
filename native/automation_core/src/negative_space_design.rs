//! OURS: bounded analytic negative-space cutter motif compiler.
//!
//! Compiles 1..=8 explicitly dimensioned world-Z cylindrical cutters in an
//! existing analytic solid into an ordinary reviewable `modeling::Batch`
//! (`Cylinder`, optional `Transform`, `Boolean::Difference`) with source-preserving
//! copy or explicit same-UUID replace semantics. No collision solver, implicit
//! arbitrary arrays, kernel calls, or direct publication live here.
use crate::{
    catalog,
    modeling::{Action, Batch, BooleanKind, MAX_STEPS, Step},
    provider::ToolDefinition,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const TOOL_NAME: &str = "narwhal_negative_space_design";
pub const MCP_TOOL_NAME: &str = "narwhal.negative_space_design";
pub const MIN_CUTTERS: usize = 1;
pub const MAX_CUTTERS: usize = 8;
pub const MAX_EXPANDED_STEPS: usize = MAX_STEPS;

const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
const WORLD_Z_AXIS: [f64; 3] = [0.0, 0.0, 1.0];
const AXIS_EPSILON: f64 = 1e-12;

fn world_z_axis() -> [f64; 3] {
    WORLD_Z_AXIS
}

fn bounded(v: f64) -> bool {
    v.is_finite() && v.abs() <= 1e6
}

fn positive(v: f64, tol: f64) -> bool {
    bounded(v) && v > tol.max(1e-9)
}

fn vector(v: &[f64; 3]) -> bool {
    v.iter().all(|x| bounded(*x))
}

fn is_world_z_axis(axis: &[f64; 3]) -> bool {
    axis.iter().all(|x| x.is_finite())
        && axis[0].abs() <= AXIS_EPSILON
        && axis[1].abs() <= AXIS_EPSILON
        && (axis[2] - 1.0).abs() <= AXIS_EPSILON
}

fn has_nonzero_translation(translation: &[f64; 3]) -> bool {
    translation.iter().any(|v| *v != 0.0)
}

fn valid_text(value: &str, max_len: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

fn non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// Keep the source solid intact and publish one new Boolean result (`replace: null`).
    Copy,
    /// Replace the source solid in place, preserving its stable UUID (`replace: Some(source_id)`).
    Replace,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CutterSpec {
    /// Explicit cutter type; only `"cylinder"` is supported.
    pub kind: String,
    /// Optional human-readable name for the unpublished cutter step.
    #[serde(default)]
    pub name: Option<String>,
    /// Cylinder base center in document units.
    pub center: [f64; 3],
    /// Cylinder axis; limited to existing world +Z cylinders `[0, 0, 1]`.
    #[serde(default = "world_z_axis")]
    pub axis: [f64; 3],
    /// Positive cylinder radius in document units.
    pub radius: f64,
    /// Positive cylinder height along world +Z in document units.
    pub height: f64,
    /// Optional per-cutter translation emitted as an explicit `Transform` step when non-zero.
    #[serde(default)]
    pub translation: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NegativeSpaceDesign {
    /// Human-readable label for the compiled modeling batch.
    pub label: String,
    /// Existing analytic source solid UUID (non-nil).
    pub source_id: String,
    /// Name for the final published Boolean result step.
    pub output_name: String,
    /// Source-preserving copy (`replace: null`) versus explicit same-UUID replace.
    pub output_mode: OutputMode,
    /// 1..=8 explicitly dimensioned cylindrical cutters applied in caller order.
    pub cutters: Vec<CutterSpec>,
}

impl NegativeSpaceDesign {
    /// Compile this negative-space motif into a validated, reviewable `modeling::Batch`.
    pub fn compile(&self, tolerance: f64) -> Result<Batch, &'static str> {
        self.compile_with_step_limit(tolerance, MAX_EXPANDED_STEPS)
    }

    /// Compile with an explicit upper bound on emitted steps (always capped at `MAX_EXPANDED_STEPS`).
    pub fn compile_with_step_limit(
        &self,
        tolerance: f64,
        max_steps: usize,
    ) -> Result<Batch, &'static str> {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err("invalid_tolerance");
        }
        if !valid_text(&self.label, 128) {
            return Err("invalid_negative_space_label");
        }
        if !non_nil_uuid(&self.source_id) {
            return Err("invalid_source_uuid");
        }
        if !valid_text(&self.output_name, 96) {
            return Err("invalid_negative_space_output_name");
        }
        if self.cutters.is_empty() {
            return Err("empty_cutter_motif");
        }
        let step_cap = max_steps.min(MAX_EXPANDED_STEPS);
        let mut expanded_steps: usize = 0;
        for cutter in &self.cutters {
            let per_cutter = if has_nonzero_translation(&cutter.translation) {
                3
            } else {
                2
            };
            expanded_steps = expanded_steps.saturating_add(per_cutter);
        }
        if expanded_steps > step_cap {
            return Err("negative_space_step_limit_exceeded");
        }
        if self.cutters.len() > MAX_CUTTERS {
            return Err("cutter_count_out_of_bounds");
        }

        let mut steps = Vec::with_capacity(expanded_steps);
        let mut current_solid = self.source_id.clone();
        let last_index = self.cutters.len() - 1;

        for (index, cutter) in self.cutters.iter().enumerate() {
            if cutter.kind != "cylinder" {
                return Err("unsupported_cutter_type");
            }
            if !is_world_z_axis(&cutter.axis) {
                return Err("unsupported_cutter_axis");
            }
            if !vector(&cutter.center)
                || !positive(cutter.radius, tolerance)
                || !positive(cutter.height, tolerance)
            {
                return Err("invalid_cutter_dimensions");
            }
            if !vector(&cutter.translation) {
                return Err("invalid_cutter_translation");
            }
            if let Some(name) = &cutter.name
                && !valid_text(name, 96)
            {
                return Err("invalid_cutter_name");
            }

            let ordinal = index + 1;
            let cutter_id = format!("cutter_{ordinal}");
            let cutter_name = cutter
                .name
                .clone()
                .unwrap_or_else(|| format!("Cutter {ordinal}"));

            steps.push(Step {
                id: cutter_id.clone(),
                name: cutter_name,
                publish: false,
                replace: None,
                action: Action::Cylinder {
                    center: cutter.center,
                    radius: cutter.radius,
                    height: cutter.height,
                },
            });

            let active_cutter_id = if has_nonzero_translation(&cutter.translation) {
                let xform_id = format!("cutter_{ordinal}_xform");
                steps.push(Step {
                    id: xform_id.clone(),
                    name: format!("Cutter {ordinal} Transform"),
                    publish: false,
                    replace: None,
                    action: Action::Transform {
                        source: cutter_id,
                        translation: cutter.translation,
                        scale: [1.0, 1.0, 1.0],
                        center: cutter.center,
                        rotation_degrees: 0.0,
                        axis: WORLD_Z_AXIS,
                    },
                });
                xform_id
            } else {
                cutter_id
            };

            let is_last = index == last_index;
            let diff_id = format!("diff_{ordinal}");
            let diff_name = if is_last {
                self.output_name.clone()
            } else {
                format!("Difference {ordinal}")
            };
            let replace = if is_last && self.output_mode == OutputMode::Replace {
                Some(self.source_id.clone())
            } else {
                None
            };

            steps.push(Step {
                id: diff_id.clone(),
                name: diff_name,
                publish: is_last,
                replace,
                action: Action::Boolean {
                    left: current_solid,
                    right: active_cutter_id,
                    kind: BooleanKind::Difference,
                },
            });
            current_solid = diff_id;
        }

        if steps.len() > step_cap {
            return Err("negative_space_step_limit_exceeded");
        }

        let batch = Batch {
            label: self.label.clone(),
            steps,
        };
        batch.validate(tolerance)?;
        Ok(batch)
    }
}

/// Verify a post-publication modeling receipt for a compiled negative-space batch.
///
/// Absent subtraction is never silently reported as a hole: if the published
/// solid's volume did not strictly decrease relative to `source_volume` beyond
/// tolerance, this returns `Err("absent_subtraction_not_reported_as_hole")`.
pub fn verify_subtraction_receipt(
    batch: &Batch,
    source_volume: f64,
    output: &Value,
    tolerance: f64,
) -> Result<Value, &'static str> {
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err("invalid_tolerance");
    }
    if !source_volume.is_finite() || source_volume <= tolerance {
        return Err("invalid_source_volume");
    }
    batch.validate(tolerance)?;
    batch.check_output_with_source_volume(output, tolerance, Some(source_volume))?;

    let objects = output["objects"]
        .as_array()
        .ok_or("modeling_receipt_invalid")?;
    if objects.len() != 1 {
        return Err("modeling_receipt_invalid");
    }
    let Some(fact) = objects.first() else {
        return Err("modeling_receipt_invalid");
    };
    if fact["solid"] != true || fact["airtight"] != true {
        return Err("solid_validation_failed");
    }
    let result_volume = fact["volume"].as_f64().ok_or("modeling_receipt_invalid")?;
    if !result_volume.is_finite() || result_volume <= 0.0 {
        return Err("solid_validation_failed");
    }
    let removed_volume = source_volume - result_volume;
    let min_removal = tolerance.max(1e-7).max(source_volume * 1e-7);
    if removed_volume <= min_removal {
        return Err("absent_subtraction_not_reported_as_hole");
    }
    Ok(json!({
        "verified": true,
        "source_volume": source_volume,
        "result_volume": result_volume,
        "removed_volume": removed_volume,
        "airtight": true,
    }))
}

pub fn schema() -> Value {
    let pt = json!({"type":"array","items":{"type":"number","minimum":-1e6,"maximum":1e6},"minItems":3,"maxItems":3});
    let len = json!({"type":"number","exclusiveMinimum":0,"maximum":1e6});
    let cutter = json!({
        "type":"object",
        "properties":{
            "kind":{"type":"string","const":"cylinder"},
            "name":{"type":["string","null"],"minLength":1,"maxLength":96},
            "center":pt,
            "axis":{"type":"array","items":{"type":"number","minimum":-1,"maximum":1},"minItems":3,"maxItems":3},
            "radius":len,
            "height":len,
            "translation":pt
        },
        "required":["kind","center","radius","height"],
        "additionalProperties":false
    });
    json!({
        "type":"object",
        "properties":{
            "label":{"type":"string","minLength":1,"maxLength":128},
            "source_id":{"type":"string","format":"uuid","minLength":36,"maxLength":36},
            "output_name":{"type":"string","minLength":1,"maxLength":96},
            "output_mode":{"type":"string","enum":["copy","replace"]},
            "cutters":{"type":"array","minItems":MIN_CUTTERS,"maxItems":MAX_CUTTERS,"items":cutter}
        },
        "required":["label","source_id","output_name","output_mode","cutters"],
        "additionalProperties":false
    })
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_NAME.into(),
        description: "Compile 1-8 world-Z cylindrical cutters in an existing solid into a reviewable Boolean Difference batch (copy or same-UUID replace).".into(),
        parameters: schema(),
    }
}

pub fn mcp_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {"type": "string", "minLength": 1, "maxLength": 96},
            "design": schema()
        },
        "required": ["request_id", "design"],
        "additionalProperties": false
    })
}

pub fn validate_mcp(args: &Map<String, Value>) -> Result<(), &'static str> {
    let id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if id.is_empty()
        || id.len() > 96
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err("invalid_arguments");
    }
    if args.len() != 2 {
        return Err("invalid_arguments");
    }
    let Some(design_val) = args.get("design") else {
        return Err("invalid_arguments");
    };
    let design: NegativeSpaceDesign =
        serde_json::from_value(design_val.clone()).map_err(|_| "invalid_negative_space_design")?;
    design.compile(0.0).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE_ID: &str = "11111111-1111-4111-8111-111111111111";

    fn sample_two_holes(mode: OutputMode) -> NegativeSpaceDesign {
        NegativeSpaceDesign {
            label: "Two through holes".into(),
            source_id: SOURCE_ID.into(),
            output_name: "Drilled Block".into(),
            output_mode: mode,
            cutters: vec![
                CutterSpec {
                    kind: "cylinder".into(),
                    name: None,
                    center: [3.0, 5.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    radius: 1.0,
                    height: 4.0,
                    translation: [0.0, 0.0, 0.0],
                },
                CutterSpec {
                    kind: "cylinder".into(),
                    name: None,
                    center: [7.0, 5.0, 0.0],
                    axis: [0.0, 0.0, 1.0],
                    radius: 1.0,
                    height: 4.0,
                    translation: [0.0, 0.0, 0.0],
                },
            ],
        }
    }

    #[test]
    fn compiles_copy_and_replace_modes_deterministically() {
        let copy_batch = sample_two_holes(OutputMode::Copy).compile(0.001).unwrap();
        assert_eq!(copy_batch.steps.len(), 4);
        assert_eq!(copy_batch.targets(), vec![SOURCE_ID.to_string()]);
        assert!(!copy_batch.steps[0].publish);
        assert!(!copy_batch.steps[1].publish);
        assert!(!copy_batch.steps[2].publish);
        assert!(copy_batch.steps[3].publish);
        assert_eq!(copy_batch.steps[3].replace, None);

        let replace_batch = sample_two_holes(OutputMode::Replace)
            .compile(0.001)
            .unwrap();
        assert_eq!(replace_batch.steps[3].replace, Some(SOURCE_ID.to_string()));
    }
}
