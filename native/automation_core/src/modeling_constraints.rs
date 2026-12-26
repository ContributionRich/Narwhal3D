//! OURS: optional typed exact-geometry constraint envelope bound to one
//! candidate modeling batch.
//!
//! Constraints target explicitly published geometry step IDs outside `Batch`
//! and are evaluated strictly against measured publication receipt scalars
//! before a transaction is finalized. Unsupported or unknown checks refuse by
//! name and are never silently downgraded.

use crate::modeling::{Action, Batch};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

pub const MAX_CONSTRAINTS: usize = 16;
pub const MAX_ENVELOPE_BYTES: usize = 8_192;
const MAX_DIMENSION: f64 = 1e6;
const MIN_CURVE_DEGREE: u64 = 1;
const MAX_CURVE_DEGREE: u64 = 7;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConstraintEnvelope {
    pub checks: Vec<StepConstraint>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StepConstraint {
    pub step_id: String,
    pub check: ConstraintCheck,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConstraintCheck {
    SolidAirtight {
        require_solid: bool,
        require_airtight: bool,
    },
    Curve {
        #[serde(default)]
        require_closed: Option<bool>,
        #[serde(default)]
        min_degree: Option<u64>,
        #[serde(default)]
        max_degree: Option<u64>,
    },
    AxisAlignedDimensions {
        expected: [f64; 3],
        #[serde(default)]
        tolerance: Option<f64>,
    },
    /// Explicitly recognized unsupported checks that require a separately
    /// qualified native query or are out of scope; always refused by name.
    Unavailable { unavailable_kind: String },
    /// Any unrecognized check kind; always refused by name.
    Unknown { unknown_kind: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SolidAirtightPayload {
    #[allow(dead_code)]
    kind: String,
    require_solid: bool,
    require_airtight: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CurvePayload {
    #[allow(dead_code)]
    kind: String,
    #[serde(default)]
    require_closed: Option<bool>,
    #[serde(default)]
    min_degree: Option<u64>,
    #[serde(default)]
    max_degree: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AxisAlignedDimensionsPayload {
    #[allow(dead_code)]
    kind: String,
    expected: [f64; 3],
    #[serde(default)]
    tolerance: Option<f64>,
}

impl<'de> Deserialize<'de> for ConstraintCheck {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        let map = raw
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("constraint check must be an object"))?;
        let kind = map
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| serde::de::Error::custom("constraint check requires string kind"))?;
        match kind {
            "solid_airtight" => {
                let p: SolidAirtightPayload =
                    serde_json::from_value(raw).map_err(serde::de::Error::custom)?;
                Ok(Self::SolidAirtight {
                    require_solid: p.require_solid,
                    require_airtight: p.require_airtight,
                })
            }
            "curve" => {
                let p: CurvePayload =
                    serde_json::from_value(raw).map_err(serde::de::Error::custom)?;
                Ok(Self::Curve {
                    require_closed: p.require_closed,
                    min_degree: p.min_degree,
                    max_degree: p.max_degree,
                })
            }
            "axis_aligned_dimensions" => {
                let p: AxisAlignedDimensionsPayload =
                    serde_json::from_value(raw).map_err(serde::de::Error::custom)?;
                Ok(Self::AxisAlignedDimensions {
                    expected: p.expected,
                    tolerance: p.tolerance,
                })
            }
            "minimum_wall_thickness" | "aesthetic" | "global_continuity" => Ok(Self::Unavailable {
                unavailable_kind: kind.to_string(),
            }),
            "unavailable" => {
                let uk = map
                    .get("unavailable_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("unavailable");
                Ok(Self::Unavailable {
                    unavailable_kind: uk.to_string(),
                })
            }
            other => Ok(Self::Unknown {
                unknown_kind: other.to_string(),
            }),
        }
    }
}

/// Deserializer helper for `Option<Option<ConstraintEnvelope>>` so callers can
/// distinguish omitted (`None`), explicit `null` (`Some(None)`), and an
/// explicit envelope (`Some(Some(env))`).
pub(crate) fn deserialize_optional_envelope<'de, D>(
    deserializer: D,
) -> Result<Option<Option<ConstraintEnvelope>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<ConstraintEnvelope>::deserialize(
        deserializer,
    )?))
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ConstraintReport {
    pub satisfied: bool,
    pub checks_passed: usize,
    pub scope: &'static str,
}

fn valid_step_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn published_geometry_step_ids(batch: &Batch) -> HashSet<&str> {
    batch
        .steps
        .iter()
        .filter(|s| {
            s.publish
                && !matches!(
                    s.action,
                    Action::Undo { .. }
                        | Action::UndoTo { .. }
                        | Action::CreateLayer { .. }
                        | Action::UpdateLayer { .. }
                        | Action::CreateGroup { .. }
                        | Action::UpdateGroup { .. }
                        | Action::Ungroup { .. }
                        | Action::InsertBlock { .. }
                        | Action::CreateBlock { .. }
                        | Action::DocumentSettings { .. }
                )
        })
        .map(|s| s.id.as_str())
        .collect()
}

impl ConstraintCheck {
    pub fn validate(&self, doc_tolerance: f64) -> Result<(), &'static str> {
        if !doc_tolerance.is_finite() || doc_tolerance <= 0.0 {
            return Err("invalid_tolerance");
        }
        match self {
            Self::Unavailable { unavailable_kind } => match unavailable_kind.as_str() {
                "minimum_wall_thickness" => Err("constraint_unavailable_minimum_wall_thickness"),
                "aesthetic" => Err("constraint_unavailable_aesthetic"),
                "global_continuity" => Err("constraint_unavailable_global_continuity"),
                _ => Err("unknown_constraint_check"),
            },
            Self::Unknown { .. } => Err("unknown_constraint_check"),
            Self::SolidAirtight {
                require_solid,
                require_airtight,
            } => {
                if !*require_solid && !*require_airtight {
                    return Err("invalid_constraint_spec");
                }
                Ok(())
            }
            Self::Curve {
                require_closed,
                min_degree,
                max_degree,
            } => {
                if require_closed.is_none() && min_degree.is_none() && max_degree.is_none() {
                    return Err("invalid_constraint_spec");
                }
                if let Some(min_d) = min_degree
                    && !(MIN_CURVE_DEGREE..=MAX_CURVE_DEGREE).contains(min_d)
                {
                    return Err("invalid_constraint_spec");
                }
                if let Some(max_d) = max_degree
                    && !(MIN_CURVE_DEGREE..=MAX_CURVE_DEGREE).contains(max_d)
                {
                    return Err("invalid_constraint_spec");
                }
                if let (Some(min_d), Some(max_d)) = (min_degree, max_degree)
                    && min_d > max_d
                {
                    return Err("invalid_constraint_spec");
                }
                Ok(())
            }
            Self::AxisAlignedDimensions {
                expected,
                tolerance,
            } => {
                if expected
                    .iter()
                    .any(|d| !d.is_finite() || *d < 0.0 || *d > MAX_DIMENSION)
                {
                    return Err("invalid_constraint_spec");
                }
                if let Some(tol) = tolerance
                    && (!tol.is_finite() || *tol <= 0.0 || *tol > MAX_DIMENSION)
                {
                    return Err("invalid_constraint_spec");
                }
                Ok(())
            }
        }
    }

    fn evaluate(&self, fact: &Value, doc_tolerance: f64) -> Result<(), &'static str> {
        self.validate(doc_tolerance)?;
        match self {
            Self::Unavailable { .. } | Self::Unknown { .. } => {
                // Already refused by validate() above; defense-in-depth.
                Err("unknown_constraint_check")
            }
            Self::SolidAirtight {
                require_solid,
                require_airtight,
            } => {
                if *require_solid {
                    let solid = fact.get("solid").and_then(Value::as_bool) == Some(true);
                    let volume_ok = fact
                        .get("volume")
                        .and_then(Value::as_f64)
                        .is_some_and(|v| v.is_finite() && v > 0.0);
                    if !solid || !volume_ok {
                        return Err("constraint_solid_unmet");
                    }
                }
                if *require_airtight {
                    let airtight = fact.get("airtight").and_then(Value::as_bool) == Some(true);
                    if !airtight {
                        return Err("constraint_airtight_unmet");
                    }
                }
                Ok(())
            }
            Self::Curve {
                require_closed,
                min_degree,
                max_degree,
            } => {
                if let Some(expected_closed) = require_closed {
                    let actual_closed = fact.get("closed").and_then(Value::as_bool);
                    if actual_closed != Some(*expected_closed) {
                        return Err("constraint_curve_closure_unmet");
                    }
                }
                if min_degree.is_some() || max_degree.is_some() {
                    let Some(actual_degree) = fact.get("degree").and_then(Value::as_u64) else {
                        return Err("constraint_curve_degree_unmet");
                    };
                    if let Some(min_d) = min_degree
                        && actual_degree < *min_d
                    {
                        return Err("constraint_curve_degree_unmet");
                    }
                    if let Some(max_d) = max_degree
                        && actual_degree > *max_d
                    {
                        return Err("constraint_curve_degree_unmet");
                    }
                }
                Ok(())
            }
            Self::AxisAlignedDimensions {
                expected,
                tolerance,
            } => {
                let bounds: [[f64; 3]; 2] =
                    serde_json::from_value(fact.get("bounds").cloned().unwrap_or(Value::Null))
                        .map_err(|_| "constraint_dimensions_unmet")?;
                let [min_pt, max_pt] = bounds;
                let tol = tolerance.unwrap_or(doc_tolerance);
                for ((&lo, &hi), &exp) in min_pt.iter().zip(max_pt.iter()).zip(expected.iter()) {
                    if !lo.is_finite() || !hi.is_finite() || lo > hi {
                        return Err("constraint_dimensions_unmet");
                    }
                    if ((hi - lo) - exp).abs() > tol {
                        return Err("constraint_dimensions_unmet");
                    }
                }
                Ok(())
            }
        }
    }
}

impl ConstraintEnvelope {
    pub fn validate(&self, batch: &Batch, doc_tolerance: f64) -> Result<(), &'static str> {
        if !doc_tolerance.is_finite() || doc_tolerance <= 0.0 {
            return Err("invalid_tolerance");
        }
        if self.checks.is_empty() {
            return Err("empty_constraint_envelope");
        }
        if self.checks.len() > MAX_CONSTRAINTS {
            return Err("constraint_budget");
        }
        if serde_json::to_vec(self)
            .map_err(|_| "invalid_constraint_spec")?
            .len()
            > MAX_ENVELOPE_BYTES
        {
            return Err("constraint_budget");
        }
        let published = published_geometry_step_ids(batch);
        for item in &self.checks {
            item.check.validate(doc_tolerance)?;
            if !valid_step_id(&item.step_id) || !published.contains(item.step_id.as_str()) {
                return Err("constraint_target_not_published");
            }
        }
        Ok(())
    }

    pub fn evaluate(
        &self,
        batch: &Batch,
        output: &Value,
        doc_tolerance: f64,
    ) -> Result<ConstraintReport, &'static str> {
        self.validate(batch, doc_tolerance)?;
        let objects = output
            .get("objects")
            .and_then(Value::as_array)
            .ok_or("modeling_receipt_invalid")?;
        let mut by_step: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for fact in objects {
            let Some(step_id) = fact.get("step").and_then(Value::as_str) else {
                return Err("modeling_receipt_invalid");
            };
            by_step.entry(step_id).or_default().push(fact);
        }
        for item in &self.checks {
            let Some(facts) = by_step.get(item.step_id.as_str()) else {
                return Err("constraint_receipt_missing_step");
            };
            for &fact in facts {
                if fact.get("valid").and_then(Value::as_bool) != Some(true) {
                    return Err("modeling_receipt_invalid");
                }
                item.check.evaluate(fact, doc_tolerance)?;
            }
        }
        Ok(ConstraintReport {
            satisfied: true,
            checks_passed: self.checks.len(),
            scope: "publication_receipt_scalars_only",
        })
    }
}

/// JSON Schema fragment for the optional constraint envelope outside `Batch`.
pub fn schema() -> Value {
    let dim = json!({"type": "number", "minimum": 0, "maximum": MAX_DIMENSION});
    let tol = json!({"type": ["number", "null"], "exclusiveMinimum": 0, "maximum": MAX_DIMENSION});
    let check_variants = json!([
        {
            "type": "object",
            "properties": {
                "kind": {"const": "solid_airtight"},
                "require_solid": {"type": "boolean"},
                "require_airtight": {"type": "boolean"}
            },
            "required": ["kind", "require_solid", "require_airtight"],
            "additionalProperties": false
        },
        {
            "type": "object",
            "properties": {
                "kind": {"const": "curve"},
                "require_closed": {"type": ["boolean", "null"]},
                "min_degree": {"type": ["integer", "null"], "minimum": MIN_CURVE_DEGREE, "maximum": MAX_CURVE_DEGREE},
                "max_degree": {"type": ["integer", "null"], "minimum": MIN_CURVE_DEGREE, "maximum": MAX_CURVE_DEGREE}
            },
            "required": ["kind"],
            "additionalProperties": false
        },
        {
            "type": "object",
            "properties": {
                "kind": {"const": "axis_aligned_dimensions"},
                "expected": {"type": "array", "items": dim, "minItems": 3, "maxItems": 3},
                "tolerance": tol
            },
            "required": ["kind", "expected"],
            "additionalProperties": false
        }
    ]);
    json!({
        "type": "object",
        "properties": {
            "checks": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_CONSTRAINTS,
                "items": {
                    "type": "object",
                    "properties": {
                        "step_id": {"type": "string", "minLength": 1, "maxLength": 48, "pattern": "^[A-Za-z0-9_-]+$"},
                        "check": {"oneOf": check_variants}
                    },
                    "required": ["step_id", "check"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["checks"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modeling::{Action, Step};

    #[test]
    fn split_curve_multi_piece_constraint_evaluation() {
        let batch = Batch {
            label: "split-constraints".into(),
            steps: vec![
                Step {
                    id: "c".into(),
                    name: "C".into(),
                    publish: false,
                    replace: None,
                    action: Action::Curve {
                        points: vec![
                            [0.0, 0.0, 0.0],
                            [2.0, 3.0, 0.0],
                            [5.0, 2.0, 0.0],
                            [8.0, 0.0, 0.0],
                        ],
                        closed: false,
                    },
                },
                Step {
                    id: "sp".into(),
                    name: "Sp".into(),
                    publish: true,
                    replace: None,
                    action: Action::SplitCurve {
                        source: "c".into(),
                        parameters: vec![0.5],
                    },
                },
            ],
        };
        let env = ConstraintEnvelope {
            checks: vec![StepConstraint {
                step_id: "sp".into(),
                check: ConstraintCheck::Curve {
                    require_closed: Some(false),
                    min_degree: Some(3),
                    max_degree: None,
                },
            }],
        };
        let output = json!({
            "applied": true,
            "objects": [
                {"step": "sp", "valid": true, "type": "NurbsCurve", "degree": 3, "closed": false},
                {"step": "sp", "valid": true, "type": "NurbsCurve", "degree": 3, "closed": false}
            ]
        });
        assert!(env.evaluate(&batch, &output, 0.001).is_ok());

        let mut bad_piece = output;
        bad_piece["objects"][1]["closed"] = json!(true);
        assert_eq!(
            env.evaluate(&batch, &bad_piece, 0.001),
            Err("constraint_curve_closure_unmet")
        );
    }
}
