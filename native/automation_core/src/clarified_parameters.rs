//! OURS: question-bearing draft parameter templates and typed answer binding.
//! Produces an ordinary validated `modeling::Batch` only when every required slot
//! has an explicit typed answer matching the current template revision and
//! explicit document units. Never guesses defaults, never parses natural-language
//! expressions, and never carries approval, Build, image or export authority.

use crate::modeling::{Action, Batch, BooleanKind, MAX_STEPS};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const MAX_SLOTS: usize = 16;
pub const MAX_CHOICES: usize = 16;
pub const MAX_CONSTRAINTS: usize = 32;
pub const MAX_BINDINGS: usize = 32;
pub const MAX_TEMPLATES: usize = 16;
pub const MAX_TEMPLATE_BYTES: usize = 65_536;
pub const MAX_REPLAY_IDS: usize = 64;
const MAX_ID_LEN: usize = 48;
const MAX_PROMPT_LEN: usize = 256;
const MAX_REASON_LEN: usize = 128;
const MAX_REQUEST_ID_LEN: usize = 96;
const MAX_COORD: f64 = 1e6;

fn default_scale() -> f64 {
    1.0
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_REQUEST_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_text(text: &str, max_len: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max_len && !text.chars().any(char::is_control)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ChoiceValue {
    Bool(bool),
    BooleanKind(BooleanKind),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnumChoice {
    pub name: String,
    pub value: ChoiceValue,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NumericBounds {
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub exclusive_min: Option<f64>,
    #[serde(default)]
    pub exclusive_max: Option<f64>,
}

impl NumericBounds {
    fn validate(
        &self,
        global_min: f64,
        global_max: f64,
        strictly_positive: bool,
    ) -> Result<f64, &'static str> {
        let mut lower = if strictly_positive { 1e-9 } else { global_min };
        let mut lower_exclusive = strictly_positive;
        let mut upper = global_max;
        let mut upper_exclusive = false;

        if let Some(v) = self.min {
            if !v.is_finite() || v < global_min || v > global_max {
                return Err("invalid_slot_bounds");
            }
            if v > lower || (v == lower && !lower_exclusive) {
                lower = v;
                lower_exclusive = false;
            }
        }
        if let Some(v) = self.exclusive_min {
            if !v.is_finite() || v < global_min || v > global_max {
                return Err("invalid_slot_bounds");
            }
            if v > lower || (v == lower && !lower_exclusive) {
                lower = v;
                lower_exclusive = true;
            }
        }
        if let Some(v) = self.max {
            if !v.is_finite() || v < global_min || v > global_max {
                return Err("invalid_slot_bounds");
            }
            if v < upper || (v == upper && !upper_exclusive) {
                upper = v;
                upper_exclusive = false;
            }
        }
        if let Some(v) = self.exclusive_max {
            if !v.is_finite() || v < global_min || v > global_max {
                return Err("invalid_slot_bounds");
            }
            if v < upper || (v == upper && !upper_exclusive) {
                upper = v;
                upper_exclusive = true;
            }
        }
        if lower > upper || (lower == upper && (lower_exclusive || upper_exclusive)) {
            return Err("invalid_slot_bounds");
        }
        // Compute a witness probe strictly for validating unbound Action fields.
        // This probe is never stored as an answer or returned in a Batch.
        let probe = if !lower_exclusive
            && lower >= 1.0
            && lower <= upper
            && (!upper_exclusive || lower < upper)
        {
            lower
        } else if lower < upper {
            let mid = lower + (upper - lower) * 0.5;
            if mid.is_finite() && mid > lower && mid < upper {
                mid
            } else {
                return Err("invalid_slot_bounds");
            }
        } else {
            lower
        };
        if !self.contains(probe, global_min, global_max, strictly_positive) {
            return Err("invalid_slot_bounds");
        }
        Ok(probe)
    }

    fn contains(
        &self,
        value: f64,
        global_min: f64,
        global_max: f64,
        strictly_positive: bool,
    ) -> bool {
        if !value.is_finite() || value < global_min || value > global_max {
            return false;
        }
        if strictly_positive && value <= 1e-9 {
            return false;
        }
        if let Some(min) = self.min
            && value < min
        {
            return false;
        }
        if let Some(ex_min) = self.exclusive_min
            && value <= ex_min
        {
            return false;
        }
        if let Some(max) = self.max
            && value > max
        {
            return false;
        }
        if let Some(ex_max) = self.exclusive_max
            && value >= ex_max
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SlotKind {
    Length(NumericBounds),
    Radius(NumericBounds),
    Angle(NumericBounds),
    Choice { choices: Vec<EnumChoice> },
}

impl SlotKind {
    fn is_numeric(&self) -> bool {
        matches!(self, Self::Length(_) | Self::Radius(_) | Self::Angle(_))
    }

    fn validate_and_probe(&self) -> Result<Value, &'static str> {
        match self {
            Self::Length(bounds) => {
                let probe = bounds.validate(-MAX_COORD, MAX_COORD, true)?;
                Ok(json!(probe))
            }
            Self::Radius(bounds) => {
                let probe = bounds.validate(0.0, MAX_COORD, true)?;
                Ok(json!(probe))
            }
            Self::Angle(bounds) => {
                let probe = bounds.validate(-720.0, 720.0, false)?;
                Ok(json!(probe))
            }
            Self::Choice { choices } => {
                if !(2..=MAX_CHOICES).contains(&choices.len()) {
                    return Err("invalid_choice_slot");
                }
                let mut seen = HashSet::with_capacity(choices.len());
                let mut expected_bool = None;
                for choice in choices {
                    if !valid_id(&choice.name) || !seen.insert(choice.name.as_str()) {
                        return Err("invalid_choice_slot");
                    }
                    let is_bool = matches!(choice.value, ChoiceValue::Bool(_));
                    match expected_bool {
                        None => expected_bool = Some(is_bool),
                        Some(prev) if prev != is_bool => return Err("mixed_choice_types"),
                        Some(_) => {}
                    }
                }
                let first = choices.first().ok_or("invalid_choice_slot")?;
                Ok(choice_to_json(&first.value))
            }
        }
    }

    fn check_answer(&self, answer: &AnswerValue) -> Result<(), &'static str> {
        match (self, answer) {
            (Self::Length(bounds), AnswerValue::Number(v)) => {
                if bounds.contains(*v, -MAX_COORD, MAX_COORD, true) {
                    Ok(())
                } else {
                    Err("range_violation")
                }
            }
            (Self::Radius(bounds), AnswerValue::Number(v)) => {
                if bounds.contains(*v, 0.0, MAX_COORD, true) {
                    Ok(())
                } else {
                    Err("range_violation")
                }
            }
            (Self::Angle(bounds), AnswerValue::Number(v)) => {
                if bounds.contains(*v, -720.0, 720.0, false) {
                    Ok(())
                } else {
                    Err("range_violation")
                }
            }
            (Self::Choice { choices }, AnswerValue::Choice(selected)) => {
                if choices.iter().any(|c| c.name == *selected) {
                    Ok(())
                } else {
                    Err("invalid_choice")
                }
            }
            _ => Err("invalid_slot_value"),
        }
    }

    fn resolve_value(&self, answer: &AnswerValue) -> Result<Value, &'static str> {
        self.check_answer(answer)?;
        match (self, answer) {
            (Self::Length(_) | Self::Radius(_) | Self::Angle(_), AnswerValue::Number(v)) => {
                Ok(json!(*v))
            }
            (Self::Choice { choices }, AnswerValue::Choice(selected)) => choices
                .iter()
                .find(|c| c.name == *selected)
                .map(|c| choice_to_json(&c.value))
                .ok_or("invalid_choice"),
            _ => Err("invalid_slot_value"),
        }
    }
}

fn choice_to_json(value: &ChoiceValue) -> Value {
    match value {
        ChoiceValue::Bool(b) => json!(*b),
        ChoiceValue::BooleanKind(k) => serde_json::to_value(k).unwrap_or(Value::Null),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ParameterSlot {
    pub name: String,
    pub prompt: String,
    pub spec: SlotKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AllowlistedField {
    Radius,
    Height,
    Distance,
    Size,
    SizeX,
    SizeY,
    SizeZ,
    StartDegrees,
    EndDegrees,
    RotationDegrees,
    Solid,
    Cap,
    Chamfer,
    Closed,
    Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedFieldType {
    Length,
    Radius,
    Angle,
    ChoiceBool,
    ChoiceBooleanKind,
}

fn allowlisted_field_type(op: &str, field: AllowlistedField) -> Option<ExpectedFieldType> {
    match (op, field) {
        ("circle" | "sphere" | "cylinder" | "cone" | "pipe", AllowlistedField::Radius) => {
            Some(ExpectedFieldType::Radius)
        }
        ("cylinder" | "cone", AllowlistedField::Height) => Some(ExpectedFieldType::Length),
        ("extrude" | "thickness", AllowlistedField::Distance) => Some(ExpectedFieldType::Length),
        ("bevel", AllowlistedField::Size) => Some(ExpectedFieldType::Length),
        ("box", AllowlistedField::SizeX | AllowlistedField::SizeY | AllowlistedField::SizeZ) => {
            Some(ExpectedFieldType::Length)
        }
        ("revolve", AllowlistedField::StartDegrees | AllowlistedField::EndDegrees) => {
            Some(ExpectedFieldType::Angle)
        }
        ("transform", AllowlistedField::RotationDegrees) => Some(ExpectedFieldType::Angle),
        ("extrude" | "revolve", AllowlistedField::Solid) => Some(ExpectedFieldType::ChoiceBool),
        ("pipe", AllowlistedField::Cap) => Some(ExpectedFieldType::ChoiceBool),
        ("bevel", AllowlistedField::Chamfer) => Some(ExpectedFieldType::ChoiceBool),
        ("curve", AllowlistedField::Closed) => Some(ExpectedFieldType::ChoiceBool),
        ("boolean", AllowlistedField::Kind) => Some(ExpectedFieldType::ChoiceBooleanKind),
        _ => None,
    }
}

fn slot_matches_expected(spec: &SlotKind, expected: ExpectedFieldType) -> bool {
    match (spec, expected) {
        (SlotKind::Length(_), ExpectedFieldType::Length)
        | (SlotKind::Radius(_), ExpectedFieldType::Radius)
        | (SlotKind::Angle(_), ExpectedFieldType::Angle) => true,
        (SlotKind::Choice { choices }, ExpectedFieldType::ChoiceBool) => {
            !choices.is_empty()
                && choices
                    .iter()
                    .all(|c| matches!(c.value, ChoiceValue::Bool(_)))
        }
        (SlotKind::Choice { choices }, ExpectedFieldType::ChoiceBooleanKind) => {
            !choices.is_empty()
                && choices
                    .iter()
                    .all(|c| matches!(c.value, ChoiceValue::BooleanKind(_)))
        }
        _ => false,
    }
}

fn field_json_key(field: AllowlistedField) -> &'static str {
    match field {
        AllowlistedField::Radius => "radius",
        AllowlistedField::Height => "height",
        AllowlistedField::Distance => "distance",
        AllowlistedField::Size => "size",
        AllowlistedField::SizeX | AllowlistedField::SizeY | AllowlistedField::SizeZ => "size",
        AllowlistedField::StartDegrees => "start_degrees",
        AllowlistedField::EndDegrees => "end_degrees",
        AllowlistedField::RotationDegrees => "rotation_degrees",
        AllowlistedField::Solid => "solid",
        AllowlistedField::Cap => "cap",
        AllowlistedField::Chamfer => "chamfer",
        AllowlistedField::Closed => "closed",
        AllowlistedField::Kind => "kind",
    }
}

fn box_size_index(field: AllowlistedField) -> Option<usize> {
    match field {
        AllowlistedField::SizeX => Some(0),
        AllowlistedField::SizeY => Some(1),
        AllowlistedField::SizeZ => Some(2),
        _ => None,
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FieldBinding {
    pub step_id: String,
    pub field: AllowlistedField,
    pub slot: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConstraintOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CrossFieldConstraint {
    pub left: String,
    pub op: ConstraintOp,
    pub right: String,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default)]
    pub offset: f64,
    pub reason: String,
}

impl CrossFieldConstraint {
    fn evaluate(&self, left_val: f64, right_val: f64) -> bool {
        let rhs = self.scale * right_val + self.offset;
        if !rhs.is_finite() {
            return false;
        }
        match self.op {
            ConstraintOp::Lt => left_val < rhs,
            ConstraintOp::Le => left_val <= rhs,
            ConstraintOp::Gt => left_val > rhs,
            ConstraintOp::Ge => left_val >= rhs,
            ConstraintOp::Eq => (left_val - rhs).abs() <= 1e-9,
            ConstraintOp::Ne => (left_val - rhs).abs() > 1e-9,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TemplateStep {
    pub id: String,
    pub name: String,
    pub publish: bool,
    pub replace: Option<String>,
    pub action: Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DraftTemplate {
    pub template_id: String,
    pub label: String,
    pub units: String,
    pub slots: Vec<ParameterSlot>,
    pub bindings: Vec<FieldBinding>,
    #[serde(default)]
    pub constraints: Vec<CrossFieldConstraint>,
    pub steps: Vec<TemplateStep>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum AnswerValue {
    Number(f64),
    Choice(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnswersRequest {
    pub template_id: String,
    pub template_revision: u64,
    pub units: String,
    pub answers: BTreeMap<String, AnswerValue>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExternalTemplateRequest {
    pub request_id: String,
    pub template: DraftTemplate,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExternalAnswersRequest {
    pub request_id: String,
    pub answers: AnswersRequest,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UnresolvedSlot {
    pub name: String,
    pub prompt: String,
    pub spec: SlotKind,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub template_id: String,
    pub template_revision: u64,
    pub units: String,
    pub answered: BTreeMap<String, AnswerValue>,
    pub unresolved: Vec<String>,
    pub questions: Vec<UnresolvedSlot>,
    pub invalidated_slots: Vec<String>,
    pub resolved: bool,
    pub batch: Option<Batch>,
    pub authority_carried: bool,
    pub approval_carried: bool,
    pub published: bool,
    pub undo_steps: u32,
}

impl DraftTemplate {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_id(&self.template_id)
            || !valid_text(&self.label, 128)
            || self.slots.is_empty()
            || self.slots.len() > MAX_SLOTS
            || self.bindings.is_empty()
            || self.bindings.len() > MAX_BINDINGS
            || self.constraints.len() > MAX_CONSTRAINTS
            || self.steps.is_empty()
            || self.steps.len() > MAX_STEPS
        {
            return Err("invalid_parameter_template");
        }
        if serde_json::to_vec(self)
            .map_err(|_| "invalid_parameter_template")?
            .len()
            > MAX_TEMPLATE_BYTES
        {
            return Err("template_budget");
        }
        if !crate::plan::fixed_scale_unit(&self.units) {
            return Err("unsupported_units");
        }

        let mut slot_map: HashMap<&str, (&ParameterSlot, Value)> =
            HashMap::with_capacity(self.slots.len());
        for slot in &self.slots {
            if !valid_id(&slot.name) || !valid_text(&slot.prompt, MAX_PROMPT_LEN) {
                return Err("invalid_parameter_slot");
            }
            let probe = slot.spec.validate_and_probe()?;
            if slot_map.insert(slot.name.as_str(), (slot, probe)).is_some() {
                return Err("duplicate_parameter_slot");
            }
        }

        for constraint in &self.constraints {
            if constraint.left == constraint.right
                || !constraint.scale.is_finite()
                || constraint.scale <= 0.0
                || constraint.scale > MAX_COORD
                || !constraint.offset.is_finite()
                || constraint.offset.abs() > MAX_COORD
                || !valid_text(&constraint.reason, MAX_REASON_LEN)
            {
                return Err("invalid_cross_field_constraint");
            }
            let Some((left_slot, _)) = slot_map.get(constraint.left.as_str()) else {
                return Err("unknown_constraint_slot");
            };
            let Some((right_slot, _)) = slot_map.get(constraint.right.as_str()) else {
                return Err("unknown_constraint_slot");
            };
            if !left_slot.spec.is_numeric() || !right_slot.spec.is_numeric() {
                return Err("non_numeric_constraint_slot");
            }
        }

        let mut step_ops: HashMap<&str, &str> = HashMap::with_capacity(self.steps.len());
        for step in &self.steps {
            if !valid_id(&step.id) || !valid_text(&step.name, 96) {
                return Err("invalid_template_step");
            }
            let op = step
                .action
                .get("op")
                .and_then(Value::as_str)
                .ok_or("invalid_template_step")?;
            if step_ops.insert(step.id.as_str(), op).is_some() {
                return Err("duplicate_modeling_step");
            }
        }

        let mut bound_targets: HashSet<(&str, AllowlistedField)> =
            HashSet::with_capacity(self.bindings.len());
        let mut bound_slots: HashSet<&str> = HashSet::with_capacity(self.slots.len());
        let mut bindings_by_step: HashMap<&str, Vec<&FieldBinding>> = HashMap::new();

        for binding in &self.bindings {
            let Some(&op) = step_ops.get(binding.step_id.as_str()) else {
                return Err("unknown_binding_step");
            };
            let Some((slot, _)) = slot_map.get(binding.slot.as_str()) else {
                return Err("unknown_slot");
            };
            let Some(expected) = allowlisted_field_type(op, binding.field) else {
                return Err("disallowed_binding_field");
            };
            if !slot_matches_expected(&slot.spec, expected) {
                return Err("binding_type_mismatch");
            }
            if !bound_targets.insert((binding.step_id.as_str(), binding.field)) {
                return Err("duplicate_field_binding");
            }
            bound_slots.insert(binding.slot.as_str());
            bindings_by_step
                .entry(binding.step_id.as_str())
                .or_default()
                .push(binding);
        }

        if bound_slots.len() != self.slots.len() {
            return Err("unbound_parameter_slot");
        }

        // Verify bound fields are absent (no hidden defaults) and unbound fields
        // form a valid Action/Batch structure via a transient witness.
        let mut probe_values: HashMap<&str, Value> = HashMap::with_capacity(self.slots.len());
        for (name, (_, probe)) in &slot_map {
            probe_values.insert(*name, probe.clone());
        }
        // For Revolve with both start_degrees and end_degrees bound, ensure witness
        // has end_degrees > start_degrees so Action::validate can verify unbound fields.
        let witness_steps = self.materialize_steps(&bindings_by_step, &probe_values, true)?;
        let witness = Batch {
            label: self.label.clone(),
            steps: witness_steps,
        };
        // Validate structural step references, IDs, publish flags, and unbound fields.
        witness.validate(0.0)?;
        Ok(())
    }

    fn materialize_steps(
        &self,
        bindings_by_step: &HashMap<&str, Vec<&FieldBinding>>,
        resolved_values: &HashMap<&str, Value>,
        is_witness: bool,
    ) -> Result<Vec<crate::modeling::Step>, &'static str> {
        let mut steps = Vec::with_capacity(self.steps.len());
        for step in &self.steps {
            let mut action_map = step.action.clone();
            if let Some(step_bindings) = bindings_by_step.get(step.id.as_str()) {
                let mut has_box_size_binding = false;
                for binding in step_bindings {
                    if let Some(idx) = box_size_index(binding.field) {
                        has_box_size_binding = true;
                        let size_arr = match action_map.get_mut("size") {
                            Some(Value::Array(arr)) if arr.len() == 3 => arr,
                            None => {
                                action_map.insert("size".into(), json!([null, null, null]));
                                match action_map.get_mut("size") {
                                    Some(Value::Array(arr)) => arr,
                                    _ => return Err("invalid_template_step"),
                                }
                            }
                            _ => return Err("invalid_template_step"),
                        };
                        let entry = size_arr.get_mut(idx).ok_or("invalid_template_step")?;
                        if !entry.is_null() {
                            return Err("bound_field_must_be_absent");
                        }
                        let val = resolved_values
                            .get(binding.slot.as_str())
                            .ok_or("unresolved_slot")?;
                        *entry = val.clone();
                    } else {
                        let key = field_json_key(binding.field);
                        if action_map.contains_key(key) {
                            return Err("bound_field_must_be_absent");
                        }
                        let val = resolved_values
                            .get(binding.slot.as_str())
                            .ok_or("unresolved_slot")?;
                        action_map.insert(key.into(), val.clone());
                    }
                }
                if has_box_size_binding
                    && let Some(Value::Array(arr)) = action_map.get("size")
                    && arr.iter().any(Value::is_null)
                {
                    return Err("invalid_template_step");
                }
                // Witness-only Revolve angle ordering adjustment when both angles are bound.
                if is_witness
                    && action_map.get("op").and_then(Value::as_str) == Some("revolve")
                    && let (Some(start), Some(end)) = (
                        action_map.get("start_degrees").and_then(Value::as_f64),
                        action_map.get("end_degrees").and_then(Value::as_f64),
                    )
                    && end <= start
                {
                    let adjusted = (start + 90.0).min(360.0);
                    if adjusted > start {
                        action_map.insert("end_degrees".into(), json!(adjusted));
                    } else {
                        action_map.insert("start_degrees".into(), json!(end - 90.0));
                    }
                }
            }
            let action: Action = serde_json::from_value(Value::Object(action_map))
                .map_err(|_| "invalid_template_step")?;
            let _ = action.references();
            steps.push(crate::modeling::Step {
                id: step.id.clone(),
                name: step.name.clone(),
                publish: step.publish,
                replace: step.replace.clone(),
                action,
            });
        }
        Ok(steps)
    }

    fn resolve_batch(
        &self,
        answers: &BTreeMap<String, AnswerValue>,
    ) -> Result<Option<Batch>, &'static str> {
        let mut resolved_values: HashMap<&str, Value> = HashMap::with_capacity(self.slots.len());
        for slot in &self.slots {
            let Some(answer) = answers.get(&slot.name) else {
                return Ok(None);
            };
            let value = slot.spec.resolve_value(answer)?;
            resolved_values.insert(slot.name.as_str(), value);
        }
        // Verify all cross-field constraints before materializing Batch.
        for constraint in &self.constraints {
            let Some(AnswerValue::Number(left)) = answers.get(&constraint.left) else {
                return Ok(None);
            };
            let Some(AnswerValue::Number(right)) = answers.get(&constraint.right) else {
                return Ok(None);
            };
            if !constraint.evaluate(*left, *right) {
                return Err("constraint_violation");
            }
        }
        let mut bindings_by_step: HashMap<&str, Vec<&FieldBinding>> = HashMap::new();
        for binding in &self.bindings {
            bindings_by_step
                .entry(binding.step_id.as_str())
                .or_default()
                .push(binding);
        }
        let steps = self.materialize_steps(&bindings_by_step, &resolved_values, false)?;
        let batch = Batch {
            label: self.label.clone(),
            steps,
        };
        batch.validate(0.0)?;
        Ok(Some(batch))
    }
}

#[derive(Clone, Debug)]
struct StoredTemplate {
    template: DraftTemplate,
    revision: u64,
    answers_by_revision: BTreeMap<u64, BTreeMap<String, AnswerValue>>,
}

#[derive(Default)]
pub struct Store {
    templates: BTreeMap<String, StoredTemplate>,
    replay_cache: BTreeMap<String, (Value, Value)>,
}

impl Store {
    pub fn clear(&mut self) {
        self.templates.clear();
        self.replay_cache.clear();
    }

    pub fn upsert_template(
        &mut self,
        template: DraftTemplate,
        document_units: Option<&str>,
    ) -> Result<Resolution, &'static str> {
        template.validate()?;
        require_document_units(document_units, &template.units)?;
        if !self.templates.contains_key(&template.template_id)
            && self.templates.len() >= MAX_TEMPLATES
        {
            return Err("template_limit");
        }

        let mut invalidated_slots = Vec::new();
        let (revision, carried_answers) =
            if let Some(prev) = self.templates.get(&template.template_id) {
                let next_rev = prev
                    .revision
                    .checked_add(1)
                    .ok_or("template_revision_overflow")?;
                let prev_answers = prev
                    .answers_by_revision
                    .get(&prev.revision)
                    .cloned()
                    .unwrap_or_default();
                let mut next_answers = BTreeMap::new();
                let units_changed = prev.template.units != template.units;

                if units_changed {
                    for name in prev_answers.keys() {
                        invalidated_slots.push(name.clone());
                    }
                } else {
                    let prev_slots: HashMap<&str, &ParameterSlot> = prev
                        .template
                        .slots
                        .iter()
                        .map(|s| (s.name.as_str(), s))
                        .collect();

                    for slot in &template.slots {
                        let Some(old_answer) = prev_answers.get(&slot.name) else {
                            continue;
                        };
                        let slot_unchanged = prev_slots
                            .get(slot.name.as_str())
                            .is_some_and(|old| old.spec == slot.spec);
                        let bindings_unchanged = slot_bindings(&prev.template, &slot.name)
                            == slot_bindings(&template, &slot.name);
                        let constraints_unchanged = slot_constraints(&prev.template, &slot.name)
                            == slot_constraints(&template, &slot.name);
                        if slot_unchanged
                            && bindings_unchanged
                            && constraints_unchanged
                            && slot.spec.check_answer(old_answer).is_ok()
                        {
                            next_answers.insert(slot.name.clone(), old_answer.clone());
                        } else {
                            invalidated_slots.push(slot.name.clone());
                        }
                    }
                    // Any previously answered slot removed from the new template is invalidated.
                    let new_slot_names: HashSet<&str> =
                        template.slots.iter().map(|s| s.name.as_str()).collect();
                    for old_name in prev_answers.keys() {
                        if !new_slot_names.contains(old_name.as_str()) {
                            invalidated_slots.push(old_name.clone());
                        }
                    }
                    // Re-check cross-field constraints across carried answers; if any fails,
                    // invalidate the participating slots.
                    let mut failed_constraint_slots = BTreeSet::new();
                    for constraint in &template.constraints {
                        if let (Some(AnswerValue::Number(l)), Some(AnswerValue::Number(r))) = (
                            next_answers.get(&constraint.left),
                            next_answers.get(&constraint.right),
                        ) && !constraint.evaluate(*l, *r)
                        {
                            failed_constraint_slots.insert(constraint.left.clone());
                            failed_constraint_slots.insert(constraint.right.clone());
                        }
                    }
                    for slot_name in failed_constraint_slots {
                        if next_answers.remove(&slot_name).is_some()
                            && !invalidated_slots.contains(&slot_name)
                        {
                            invalidated_slots.push(slot_name);
                        }
                    }
                }
                (next_rev, next_answers)
            } else {
                (1, BTreeMap::new())
            };

        let resolution =
            build_resolution(&template, revision, &carried_answers, invalidated_slots)?;
        let entry = self
            .templates
            .entry(template.template_id.clone())
            .or_insert_with(|| StoredTemplate {
                template: template.clone(),
                revision,
                answers_by_revision: BTreeMap::new(),
            });
        entry.template = template;
        entry.revision = revision;
        entry.answers_by_revision.insert(revision, carried_answers);
        // Keep revision history bounded per template while retaining latest revisions.
        while entry.answers_by_revision.len() > 16 {
            if let Some(oldest) = entry.answers_by_revision.keys().next().copied() {
                entry.answers_by_revision.remove(&oldest);
            } else {
                break;
            }
        }
        Ok(resolution)
    }

    pub fn apply_answers(
        &mut self,
        request: AnswersRequest,
        document_units: Option<&str>,
    ) -> Result<Resolution, &'static str> {
        let stored = self
            .templates
            .get_mut(&request.template_id)
            .ok_or("unknown_template")?;
        if request.template_revision != stored.revision {
            return Err("stale_template_revision");
        }
        if request.units != stored.template.units {
            return Err("units_mismatch");
        }
        require_document_units(document_units, &stored.template.units)?;

        let slot_map: HashMap<&str, &ParameterSlot> = stored
            .template
            .slots
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();

        let mut candidate = stored
            .answers_by_revision
            .get(&stored.revision)
            .cloned()
            .unwrap_or_default();

        for (slot_name, answer_val) in &request.answers {
            let slot = slot_map.get(slot_name.as_str()).ok_or("unknown_slot")?;
            slot.spec.check_answer(answer_val)?;
            candidate.insert(slot_name.clone(), answer_val.clone());
        }

        for constraint in &stored.template.constraints {
            if let (Some(AnswerValue::Number(l)), Some(AnswerValue::Number(r))) = (
                candidate.get(&constraint.left),
                candidate.get(&constraint.right),
            ) && !constraint.evaluate(*l, *r)
            {
                return Err("constraint_violation");
            }
        }

        let resolution =
            build_resolution(&stored.template, stored.revision, &candidate, Vec::new())?;
        stored
            .answers_by_revision
            .insert(stored.revision, candidate);
        Ok(resolution)
    }

    pub fn external_template(
        &mut self,
        request: ExternalTemplateRequest,
        document_units: Option<&str>,
    ) -> Result<Value, &'static str> {
        if !valid_request_id(&request.request_id) {
            return Err("invalid_arguments");
        }
        require_document_units(document_units, &request.template.units)?;
        let fingerprint =
            serde_json::to_value(&request).map_err(|_| "invalid_parameter_template")?;
        if let Some((prev_req, prev_res)) = self.replay_cache.get(&request.request_id) {
            let stored = self
                .templates
                .get(&request.template.template_id)
                .ok_or("unknown_template")?;
            if prev_res["template_revision"].as_u64() != Some(stored.revision) {
                return Err("stale_template_revision");
            }
            return if *prev_req == fingerprint {
                Ok(prev_res.clone())
            } else {
                Err("duplicate_request_id")
            };
        }
        if self.replay_cache.len() >= MAX_REPLAY_IDS {
            return Err("replay_budget_exceeded");
        }
        let resolution = self.upsert_template(request.template, document_units)?;
        let out = serde_json::to_value(&resolution).map_err(|_| "serialization_failed")?;
        self.replay_cache
            .insert(request.request_id, (fingerprint, out.clone()));
        Ok(out)
    }

    pub fn external_answers(
        &mut self,
        request: ExternalAnswersRequest,
        document_units: Option<&str>,
    ) -> Result<Value, &'static str> {
        if !valid_request_id(&request.request_id) {
            return Err("invalid_arguments");
        }
        require_document_units(document_units, &request.answers.units)?;
        let fingerprint =
            serde_json::to_value(&request).map_err(|_| "invalid_parameter_answers")?;
        if let Some((prev_req, prev_res)) = self.replay_cache.get(&request.request_id) {
            let stored = self
                .templates
                .get(&request.answers.template_id)
                .ok_or("unknown_template")?;
            if prev_res["template_revision"].as_u64() != Some(stored.revision) {
                return Err("stale_template_revision");
            }
            return if *prev_req == fingerprint {
                Ok(prev_res.clone())
            } else {
                Err("duplicate_request_id")
            };
        }
        if self.replay_cache.len() >= MAX_REPLAY_IDS {
            return Err("replay_budget_exceeded");
        }
        let resolution = self.apply_answers(request.answers, document_units)?;
        let out = serde_json::to_value(&resolution).map_err(|_| "serialization_failed")?;
        self.replay_cache
            .insert(request.request_id, (fingerprint, out.clone()));
        Ok(out)
    }
}

fn require_document_units(
    document_units: Option<&str>,
    template_units: &str,
) -> Result<(), &'static str> {
    match document_units {
        None => Err("document_units_unavailable"),
        Some(units) if units != template_units => Err("units_mismatch"),
        Some(_) => Ok(()),
    }
}

fn slot_bindings<'a>(template: &'a DraftTemplate, slot: &str) -> Vec<(&'a str, AllowlistedField)> {
    template
        .bindings
        .iter()
        .filter(|b| b.slot == slot)
        .map(|b| (b.step_id.as_str(), b.field))
        .collect()
}

fn slot_constraints<'a>(template: &'a DraftTemplate, slot: &str) -> Vec<&'a CrossFieldConstraint> {
    template
        .constraints
        .iter()
        .filter(|c| c.left == slot || c.right == slot)
        .collect()
}

fn build_resolution(
    template: &DraftTemplate,
    revision: u64,
    answers: &BTreeMap<String, AnswerValue>,
    invalidated_slots: Vec<String>,
) -> Result<Resolution, &'static str> {
    let mut unresolved = Vec::new();
    let mut questions = Vec::new();
    for slot in &template.slots {
        if !answers.contains_key(&slot.name) {
            let reason = if invalidated_slots.contains(&slot.name) {
                "invalidated_by_template_revision".to_owned()
            } else {
                "missing_required_answer".to_owned()
            };
            unresolved.push(slot.name.clone());
            questions.push(UnresolvedSlot {
                name: slot.name.clone(),
                prompt: slot.prompt.clone(),
                spec: slot.spec.clone(),
                reason,
            });
        }
    }
    let batch = template.resolve_batch(answers)?;
    let resolved = unresolved.is_empty() && batch.is_some();
    Ok(Resolution {
        template_id: template.template_id.clone(),
        template_revision: revision,
        units: template.units.clone(),
        answered: answers.clone(),
        unresolved,
        questions,
        invalidated_slots,
        resolved,
        batch,
        authority_carried: false,
        approval_carried: false,
        published: false,
        undo_steps: 0,
    })
}

pub fn template_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "template_id": {"type": "string", "maxLength": MAX_ID_LEN},
            "label": {"type": "string", "maxLength": 128},
            "units": {"type": "string", "maxLength": 32},
            "slots": {"type": "array", "minItems": 1, "maxItems": MAX_SLOTS, "items": {"type": "object"}},
            "bindings": {"type": "array", "minItems": 1, "maxItems": MAX_BINDINGS, "items": {"type": "object"}},
            "constraints": {"type": "array", "maxItems": MAX_CONSTRAINTS, "items": {"type": "object"}},
            "steps": {"type": "array", "minItems": 1, "maxItems": MAX_STEPS, "items": {"type": "object"}}
        },
        "required": ["template_id", "label", "units", "slots", "bindings", "steps"],
        "additionalProperties": false
    })
}

pub fn answers_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "template_id": {"type": "string", "maxLength": MAX_ID_LEN},
            "template_revision": {"type": "integer", "minimum": 1},
            "units": {"type": "string", "maxLength": 32},
            "answers": {"type": "object"}
        },
        "required": ["template_id", "template_revision", "units", "answers"],
        "additionalProperties": false
    })
}

pub fn mcp_template_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {"type": "string", "minLength": 1, "maxLength": MAX_REQUEST_ID_LEN},
            "template": template_schema()
        },
        "required": ["request_id", "template"],
        "additionalProperties": false
    })
}

pub fn mcp_answers_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {"type": "string", "minLength": 1, "maxLength": MAX_REQUEST_ID_LEN},
            "answers": answers_schema()
        },
        "required": ["request_id", "answers"],
        "additionalProperties": false
    })
}

pub fn validate_template_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    let template: DraftTemplate = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_parameter_template")?;
    template.validate()
}

pub fn validate_answers_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    let req: AnswersRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_parameter_answers")?;
    if !valid_id(&req.template_id)
        || req.template_revision == 0
        || !crate::plan::fixed_scale_unit(&req.units)
        || req.answers.len() > MAX_SLOTS
    {
        return Err("invalid_parameter_answers");
    }
    for (name, value) in &req.answers {
        if !valid_id(name) {
            return Err("unknown_slot");
        }
        match value {
            AnswerValue::Number(v) => {
                if !v.is_finite() || v.abs() > MAX_COORD {
                    return Err("invalid_slot_value");
                }
            }
            AnswerValue::Choice(choice) => {
                if !valid_id(choice) {
                    return Err("invalid_slot_value");
                }
            }
        }
    }
    Ok(())
}

pub fn validate_mcp(name: &str, args: &Map<String, Value>) -> Result<(), &'static str> {
    match name {
        "narwhal.parameter_template" => {
            let req: ExternalTemplateRequest = serde_json::from_value(Value::Object(args.clone()))
                .map_err(|_| "invalid_parameter_template")?;
            if !valid_request_id(&req.request_id) {
                return Err("invalid_arguments");
            }
            req.template.validate()
        }
        "narwhal.parameter_answers" => {
            let req: ExternalAnswersRequest = serde_json::from_value(Value::Object(args.clone()))
                .map_err(|_| "invalid_parameter_answers")?;
            if !valid_request_id(&req.request_id) {
                return Err("invalid_arguments");
            }
            let answers_val =
                serde_json::to_value(&req.answers).map_err(|_| "invalid_parameter_answers")?;
            let answers_map = answers_val.as_object().ok_or("invalid_parameter_answers")?;
            validate_answers_args(answers_map)
        }
        _ => Err("tool_not_allowed"),
    }
}
