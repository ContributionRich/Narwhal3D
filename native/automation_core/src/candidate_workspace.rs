//! Session-owned immutable-revision modeling draft workspace with compare-and-swap updates.
//! OURS: drafts are pure validated `modeling::Batch` values scoped to a single `Conversation`.
//! Editing, forking, inspecting, or discarding a draft never stages, approves, or publishes
//! document geometry, adds zero Undo, and carries zero tickets or consent flags.
use crate::modeling::{Action, Batch, BooleanKind, Step};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const MAX_DRAFTS: usize = 8;
pub const MAX_DRAFT_BYTES: usize = 48 * 1024;
pub const MAX_UPDATE_OPS: usize = 32;
pub const MAX_PROVIDER_RESULT_BYTES: usize = 12 * 1024;
const MAX_DRAFT_ID_LEN: usize = 48;
const MAX_DISCARDED_TRACKED: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DraftRequest {
    Create {
        #[serde(default)]
        draft_id: Option<String>,
        batch: Batch,
    },
    Fork {
        source_draft_id: String,
        #[serde(default)]
        draft_id: Option<String>,
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Update {
        draft_id: String,
        expected_revision: u64,
        operations: Vec<DraftOperation>,
    },
    Get {
        draft_id: String,
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    List {},
    Discard {
        draft_id: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DraftOperation {
    SetLabel {
        label: String,
    },
    AddStep {
        step: Step,
        #[serde(default)]
        index: Option<usize>,
    },
    ReplaceStep {
        step_id: String,
        step: Step,
    },
    RemoveStep {
        step_id: String,
    },
    UpdateStepMeta {
        step_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        publish: Option<bool>,
        #[serde(default)]
        set_replace: Option<String>,
        #[serde(default)]
        clear_replace: bool,
    },
    SetField {
        step_id: String,
        update: StepFieldUpdate,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "field", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepFieldUpdate {
    Radius { value: f64 },
    Height { value: f64 },
    Distance { value: f64 },
    Size { value: [f64; 3] },
    BevelSize { value: f64 },
    Center { value: [f64; 3] },
    Origin { value: [f64; 3] },
    Point { value: [f64; 3] },
    Direction { value: [f64; 3] },
    Translation { value: [f64; 3] },
    Scale { value: [f64; 3] },
    Axis { value: [f64; 3] },
    RotationDegrees { value: f64 },
    Solid { value: bool },
    Cap { value: bool },
    Chamfer { value: bool },
    Closed { value: bool },
    Source { value: String },
    Left { value: String },
    Right { value: String },
    BooleanKind { value: BooleanKind },
    Sections { value: Vec<String> },
    Sources { value: Vec<String> },
    StartDegrees { value: f64 },
    EndDegrees { value: f64 },
}

#[derive(Clone, Debug, PartialEq)]
struct DraftSlot {
    batch: Batch,
    revision: u64,
    parent_draft_id: Option<String>,
    parent_revision: Option<u64>,
    bytes: usize,
}

#[derive(Default)]
pub struct Store {
    drafts: BTreeMap<String, u64>,
    slots: BTreeMap<u64, DraftSlot>,
    next_slot: u64,
    next_auto_id: u64,
    retired_revisions: BTreeMap<String, u64>,
    retired_revision_floor: u64,
}

fn valid_draft_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_DRAFT_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn measure_batch_bytes(batch: &Batch) -> Result<usize, &'static str> {
    let bytes = serde_json::to_vec(batch)
        .map_err(|_| "invalid_modeling_batch")?
        .len();
    if bytes > MAX_DRAFT_BYTES {
        return Err("draft_budget");
    }
    Ok(bytes)
}

fn apply_field_update(action: &mut Action, update: StepFieldUpdate) -> Result<(), &'static str> {
    match (action, update) {
        (
            Action::Circle { radius, .. }
            | Action::Sphere { radius, .. }
            | Action::Cylinder { radius, .. }
            | Action::Cone { radius, .. }
            | Action::Pipe { radius, .. },
            StepFieldUpdate::Radius { value },
        ) => *radius = value,
        (
            Action::Cylinder { height, .. } | Action::Cone { height, .. },
            StepFieldUpdate::Height { value },
        ) => *height = value,
        (
            Action::Extrude { distance, .. }
            | Action::Thickness { distance, .. }
            | Action::OffsetCurve { distance, .. },
            StepFieldUpdate::Distance { value },
        ) => *distance = value,
        (Action::Box { size, .. }, StepFieldUpdate::Size { value }) => *size = value,
        (Action::Bevel { size, .. }, StepFieldUpdate::BevelSize { value }) => *size = value,
        (
            Action::Circle { center, .. }
            | Action::Sphere { center, .. }
            | Action::Cylinder { center, .. }
            | Action::Cone { center, .. }
            | Action::Transform { center, .. },
            StepFieldUpdate::Center { value },
        ) => *center = value,
        (Action::Box { origin, .. }, StepFieldUpdate::Origin { value }) => *origin = value,
        (Action::Point { point }, StepFieldUpdate::Point { value }) => *point = value,
        (Action::Extrude { direction, .. }, StepFieldUpdate::Direction { value }) => {
            *direction = value;
        }
        (Action::Transform { translation, .. }, StepFieldUpdate::Translation { value }) => {
            *translation = value;
        }
        (Action::Transform { scale, .. }, StepFieldUpdate::Scale { value }) => *scale = value,
        (Action::Transform { axis, .. }, StepFieldUpdate::Axis { value }) => *axis = value,
        (
            Action::Transform {
                rotation_degrees, ..
            },
            StepFieldUpdate::RotationDegrees { value },
        ) => *rotation_degrees = value,
        (
            Action::Extrude { solid, .. } | Action::Revolve { solid, .. },
            StepFieldUpdate::Solid { value },
        ) => *solid = value,
        (Action::Pipe { cap, .. }, StepFieldUpdate::Cap { value }) => *cap = value,
        (Action::Bevel { chamfer, .. }, StepFieldUpdate::Chamfer { value }) => *chamfer = value,
        (
            Action::Curve { closed, .. } | Action::Nurbs { closed, .. },
            StepFieldUpdate::Closed { value },
        ) => *closed = value,
        (
            Action::Transform { source, .. }
            | Action::Mirror { source, .. }
            | Action::Array { source, .. }
            | Action::Revolve { source, .. }
            | Action::Pipe { source, .. }
            | Action::Extrude { source, .. }
            | Action::Cap { source }
            | Action::Bevel { source, .. }
            | Action::Thickness { source, .. }
            | Action::Outline { source }
            | Action::OffsetCurve { source, .. }
            | Action::SplitCurve { source, .. }
            | Action::TrimCurve { source, .. }
            | Action::Attributes { source, .. },
            StepFieldUpdate::Source { value },
        ) => *source = value,
        (Action::Boolean { left, .. }, StepFieldUpdate::Left { value }) => *left = value,
        (Action::Boolean { right, .. }, StepFieldUpdate::Right { value }) => *right = value,
        (Action::Boolean { kind, .. }, StepFieldUpdate::BooleanKind { value }) => *kind = value,
        (Action::Loft { sections }, StepFieldUpdate::Sections { value }) => *sections = value,
        (Action::Join { sources }, StepFieldUpdate::Sources { value }) => *sources = value,
        (Action::Revolve { start_degrees, .. }, StepFieldUpdate::StartDegrees { value }) => {
            *start_degrees = value;
        }
        (Action::Revolve { end_degrees, .. }, StepFieldUpdate::EndDegrees { value }) => {
            *end_degrees = value;
        }
        _ => return Err("step_action_mismatch"),
    }
    Ok(())
}

fn apply_operation(batch: &mut Batch, op: DraftOperation) -> Result<(), &'static str> {
    match op {
        DraftOperation::SetLabel { label } => {
            batch.label = label;
            Ok(())
        }
        DraftOperation::AddStep { step, index } => {
            if let Some(pos) = index {
                if pos > batch.steps.len() {
                    return Err("invalid_step_index");
                }
                batch.steps.insert(pos, step);
            } else {
                batch.steps.push(step);
            }
            Ok(())
        }
        DraftOperation::ReplaceStep { step_id, step } => {
            let target = batch
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .ok_or("step_not_found")?;
            *target = step;
            Ok(())
        }
        DraftOperation::RemoveStep { step_id } => {
            let pos = batch
                .steps
                .iter()
                .position(|s| s.id == step_id)
                .ok_or("step_not_found")?;
            batch.steps.remove(pos);
            Ok(())
        }
        DraftOperation::UpdateStepMeta {
            step_id,
            name,
            publish,
            set_replace,
            clear_replace,
        } => {
            if (clear_replace && set_replace.is_some())
                || (name.is_none() && publish.is_none() && set_replace.is_none() && !clear_replace)
            {
                return Err("invalid_draft_request");
            }
            let target = batch
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .ok_or("step_not_found")?;
            if let Some(new_name) = name {
                target.name = new_name;
            }
            if let Some(new_publish) = publish {
                target.publish = new_publish;
            }
            if clear_replace {
                target.replace = None;
            } else if let Some(new_replace) = set_replace {
                target.replace = Some(new_replace);
            }
            Ok(())
        }
        DraftOperation::SetField { step_id, update } => {
            let target = batch
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .ok_or("step_not_found")?;
            apply_field_update(&mut target.action, update)
        }
    }
}

impl Store {
    pub fn clear(&mut self) {
        self.drafts.clear();
        self.slots.clear();
        self.next_slot = 0;
        self.next_auto_id = 0;
        self.retired_revisions.clear();
        self.retired_revision_floor = 0;
    }

    pub fn active_count(&self) -> usize {
        self.drafts.len()
    }

    fn alloc_slot(&mut self, slot: DraftSlot) -> Result<u64, &'static str> {
        let id = self
            .next_slot
            .checked_add(1)
            .ok_or("draft_revision_overflow")?;
        self.next_slot = id;
        self.slots.insert(id, slot);
        Ok(id)
    }

    fn next_revision_for(&self, draft_id: &str) -> Result<u64, &'static str> {
        let prev = self
            .retired_revisions
            .get(draft_id)
            .copied()
            .unwrap_or(0)
            .max(self.retired_revision_floor);
        prev.checked_add(1).ok_or("draft_revision_overflow")
    }

    fn record_retired_revision(&mut self, draft_id: String, revision: u64) {
        if let Some(existing) = self.retired_revisions.get_mut(&draft_id) {
            *existing = (*existing).max(revision);
            return;
        }
        if self.retired_revisions.len() >= MAX_DISCARDED_TRACKED
            && let Some(oldest) = self.retired_revisions.keys().next().cloned()
            && let Some(evicted_rev) = self.retired_revisions.remove(&oldest)
        {
            self.retired_revision_floor = self.retired_revision_floor.max(evicted_rev);
        }
        self.retired_revisions.insert(draft_id, revision);
    }

    fn resolve_new_id(&mut self, requested: Option<String>) -> Result<String, &'static str> {
        if let Some(id) = requested {
            if !valid_draft_id(&id) {
                return Err("invalid_draft_request");
            }
            if self.drafts.contains_key(&id) {
                return Err("draft_already_exists");
            }
            return Ok(id);
        }
        for _ in 0..1024 {
            let n = self
                .next_auto_id
                .checked_add(1)
                .ok_or("draft_revision_overflow")?;
            self.next_auto_id = n;
            let candidate = format!("d{n}");
            if !self.drafts.contains_key(&candidate)
                && !self.retired_revisions.contains_key(&candidate)
            {
                return Ok(candidate);
            }
        }
        Err("draft_limit_exceeded")
    }

    fn record_payload(op: &str, draft_id: &str, slot: &DraftSlot) -> Value {
        json!({
            "op": op,
            "status": "ok",
            "draft_id": draft_id,
            "revision": slot.revision,
            "parent_draft_id": slot.parent_draft_id,
            "parent_revision": slot.parent_revision,
            "bytes": slot.bytes,
            "batch": slot.batch,
            "applied": false,
            "staged": false,
            "approved": false,
            "authority_carried": false,
        })
    }

    pub fn apply(&mut self, request: DraftRequest, tolerance: f64) -> Result<Value, &'static str> {
        match request {
            DraftRequest::Create { draft_id, batch } => {
                if self.drafts.len() >= MAX_DRAFTS {
                    return Err("draft_limit_exceeded");
                }
                batch.validate(tolerance)?;
                let bytes = measure_batch_bytes(&batch)?;
                let id = self.resolve_new_id(draft_id)?;
                let revision = self.next_revision_for(&id)?;
                let slot = DraftSlot {
                    batch,
                    revision,
                    parent_draft_id: None,
                    parent_revision: None,
                    bytes,
                };
                let slot_id = self.alloc_slot(slot.clone())?;
                self.retired_revisions.remove(&id);
                self.drafts.insert(id.clone(), slot_id);
                Ok(Self::record_payload("create", &id, &slot))
            }
            DraftRequest::Fork {
                source_draft_id,
                draft_id,
                expected_revision,
            } => {
                if !valid_draft_id(&source_draft_id) {
                    return Err("invalid_draft_request");
                }
                let source_slot_id = *self.drafts.get(&source_draft_id).ok_or("draft_not_found")?;
                let source = self
                    .slots
                    .get(&source_slot_id)
                    .ok_or("draft_not_found")?
                    .clone();
                if let Some(expected) = expected_revision
                    && source.revision != expected
                {
                    return Err("stale_draft");
                }
                if self.drafts.len() >= MAX_DRAFTS {
                    return Err("draft_limit_exceeded");
                }
                let id = self.resolve_new_id(draft_id)?;
                let revision = self.next_revision_for(&id)?;
                let forked = DraftSlot {
                    batch: source.batch,
                    revision,
                    parent_draft_id: Some(source_draft_id),
                    parent_revision: Some(source.revision),
                    bytes: source.bytes,
                };
                let new_slot_id = self.alloc_slot(forked.clone())?;
                self.retired_revisions.remove(&id);
                self.drafts.insert(id.clone(), new_slot_id);
                Ok(Self::record_payload("fork", &id, &forked))
            }
            DraftRequest::Update {
                draft_id,
                expected_revision,
                operations,
            } => {
                if !valid_draft_id(&draft_id)
                    || operations.is_empty()
                    || operations.len() > MAX_UPDATE_OPS
                {
                    return Err("invalid_draft_request");
                }
                let slot_id = *self.drafts.get(&draft_id).ok_or("draft_not_found")?;
                let current = self.slots.get(&slot_id).ok_or("draft_not_found")?;
                if current.revision != expected_revision {
                    return Err("stale_draft");
                }
                let next_revision = expected_revision
                    .checked_add(1)
                    .ok_or("draft_revision_overflow")?;
                let mut candidate = current.batch.clone();
                for op in operations {
                    apply_operation(&mut candidate, op)?;
                }
                candidate.validate(tolerance)?;
                let bytes = measure_batch_bytes(&candidate)?;
                let slot = self.slots.get_mut(&slot_id).ok_or("draft_not_found")?;
                slot.batch = candidate;
                slot.revision = next_revision;
                slot.bytes = bytes;
                Ok(Self::record_payload("update", &draft_id, slot))
            }
            DraftRequest::Get {
                draft_id,
                expected_revision,
            } => {
                if !valid_draft_id(&draft_id) {
                    return Err("invalid_draft_request");
                }
                let slot_id = *self.drafts.get(&draft_id).ok_or("draft_not_found")?;
                let slot = self.slots.get(&slot_id).ok_or("draft_not_found")?;
                if let Some(expected) = expected_revision
                    && slot.revision != expected
                {
                    return Err("stale_draft");
                }
                Ok(Self::record_payload("get", &draft_id, slot))
            }
            DraftRequest::List {} => {
                let mut items = Vec::with_capacity(self.drafts.len());
                for (draft_id, slot_id) in &self.drafts {
                    if let Some(slot) = self.slots.get(slot_id) {
                        items.push(json!({
                            "draft_id": draft_id,
                            "revision": slot.revision,
                            "parent_draft_id": slot.parent_draft_id,
                            "parent_revision": slot.parent_revision,
                            "label": slot.batch.label,
                            "step_count": slot.batch.steps.len(),
                            "bytes": slot.bytes,
                        }));
                    }
                }
                Ok(json!({
                    "op": "list",
                    "status": "ok",
                    "drafts": items,
                    "count": items.len(),
                    "max_drafts": MAX_DRAFTS,
                    "max_draft_bytes": MAX_DRAFT_BYTES,
                    "applied": false,
                    "authority_carried": false,
                }))
            }
            DraftRequest::Discard { draft_id } => {
                if !valid_draft_id(&draft_id) {
                    return Err("invalid_draft_request");
                }
                let removed = self.drafts.remove(&draft_id);
                let already_discarded = removed.is_none();
                if let Some(slot_id) = removed {
                    let retired_revision = self
                        .slots
                        .get(&slot_id)
                        .map_or(self.retired_revision_floor.max(1), |slot| slot.revision);
                    let still_referenced = self.drafts.values().any(|&other| other == slot_id);
                    if !still_referenced {
                        self.slots.remove(&slot_id);
                    }
                    self.record_retired_revision(draft_id.clone(), retired_revision);
                }
                Ok(json!({
                    "op": "discard",
                    "status": "discarded",
                    "draft_id": draft_id,
                    "discarded": true,
                    "already_discarded": already_discarded,
                    "applied": false,
                    "authority_carried": false,
                }))
            }
        }
    }
}

pub fn bound_provider_result(output: Value) -> Value {
    if serde_json::to_vec(&output).is_ok_and(|bytes| bytes.len() <= MAX_PROVIDER_RESULT_BYTES) {
        return output;
    }
    let step_ids: Vec<Value> = output["batch"]["steps"]
        .as_array()
        .map(|steps| steps.iter().map(|s| s["id"].clone()).collect())
        .unwrap_or_default();
    json!({
        "op": output["op"],
        "status": output["status"],
        "draft_id": output["draft_id"],
        "revision": output["revision"],
        "parent_draft_id": output["parent_draft_id"],
        "parent_revision": output["parent_revision"],
        "label": output["batch"]["label"],
        "step_count": step_ids.len(),
        "step_ids": step_ids,
        "bytes": output["bytes"],
        "batch_omitted": true,
        "batch_omitted_reason": "provider_tool_result_budget",
        "applied": false,
        "staged": false,
        "approved": false,
        "authority_carried": false,
    })
}

pub fn validate_call(args: &Map<String, Value>) -> Result<(), &'static str> {
    let request: DraftRequest =
        serde_json::from_value(Value::Object(args.clone())).map_err(|_| "invalid_draft_request")?;
    match &request {
        DraftRequest::Create { draft_id, batch } => {
            if let Some(id) = draft_id
                && !valid_draft_id(id)
            {
                return Err("invalid_draft_request");
            }
            batch.validate(0.)?;
            measure_batch_bytes(batch)?;
        }
        DraftRequest::Fork {
            source_draft_id,
            draft_id,
            ..
        } => {
            if !valid_draft_id(source_draft_id) {
                return Err("invalid_draft_request");
            }
            if let Some(id) = draft_id
                && !valid_draft_id(id)
            {
                return Err("invalid_draft_request");
            }
        }
        DraftRequest::Update {
            draft_id,
            operations,
            ..
        } => {
            if !valid_draft_id(draft_id)
                || operations.is_empty()
                || operations.len() > MAX_UPDATE_OPS
            {
                return Err("invalid_draft_request");
            }
        }
        DraftRequest::Get { draft_id, .. } | DraftRequest::Discard { draft_id } => {
            if !valid_draft_id(draft_id) {
                return Err("invalid_draft_request");
            }
        }
        DraftRequest::List {} => {}
    }
    Ok(())
}

pub fn validate_mcp(args: &Map<String, Value>) -> Result<(), &'static str> {
    let request_id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if !valid_request_id(request_id) || args.len() != 2 {
        return Err("invalid_arguments");
    }
    let draft = args
        .get("draft")
        .and_then(Value::as_object)
        .ok_or("invalid_draft_request")?;
    validate_call(draft)
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "op": {"type": "string", "enum": ["create", "fork", "update", "get", "list", "discard"]},
            "draft_id": {"type": "string", "minLength": 1, "maxLength": MAX_DRAFT_ID_LEN},
            "source_draft_id": {"type": "string", "minLength": 1, "maxLength": MAX_DRAFT_ID_LEN},
            "expected_revision": {"type": "integer", "minimum": 1},
            "batch": {"type": "object"},
            "operations": {"type": "array", "minItems": 1, "maxItems": MAX_UPDATE_OPS, "items": {"type": "object"}}
        },
        "required": ["op"],
        "additionalProperties": false
    })
}

pub fn mcp_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "request_id": {"type": "string", "minLength": 1, "maxLength": 96},
            "draft": schema()
        },
        "required": ["request_id", "draft"],
        "additionalProperties": false
    })
}
