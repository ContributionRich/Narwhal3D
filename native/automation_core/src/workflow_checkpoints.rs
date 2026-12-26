// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: Explicit multi-batch modeling workflow coordinator with owner-visible
//! checkpoints, publisher-confirmed cross-node output alias binding, and one
//! existing Undo record per committed node.
//!
//! Design policy:
//! - Bounded DAG of 1..=8 explicit nodes; cycles, duplicate IDs, unknown
//!   dependency aliases, export/image nodes, Undo steps, and arbitrary control-
//!   flow instructions are rejected up front.
//! - Each node wraps an ordinary validated `modeling::Batch` (plus optional
//!   `ConstraintEnvelope`) and executes through `modeling::Gate` (`stage`,
//!   `decide`, `consume`, `publication`).
//! - Cross-node aliases resolve ONLY from publisher-confirmed canonical
//!   receipts, never from `State::Consumed` alone.
//! - Every committed node pauses at an owner-visible checkpoint requiring a
//!   fresh `modeling::Context` read and explicit owner continuation approval
//!   (even when `Gate` was previously in `Mode::Build`).
//! - Lost publication replies (`State::Consumed` without canonical receipt)
//!   enter `NodeStatus::Unknown`, instruct the host to poll the original
//!   `request_id` only (`may_rerun: false`), never re-run the node, and never
//!   advance `ready` to descendants.
//! - Raw local document fingerprints stay internal to Rust and are never
//!   serialized into public workflow snapshots.

use crate::{
    catalog,
    conversation::Token,
    modeling::{Action, Batch, Context, Gate, Mode, Step, Ticket},
    modeling_constraints::ConstraintEnvelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

pub const SCHEMA: &str = "narwhal.ai.workflow_checkpoints.v1";
pub const MAX_NODES: usize = 8;
pub const MAX_WORKFLOWS: usize = 16;
pub const MAX_RETIRED_WORKFLOWS: usize = 256;
pub const MAX_ALIASES_PER_NODE: usize = 16;
pub const MAX_WORKFLOW_BYTES: usize = 128 * 1024;
const MAX_ID_LEN: usize = 48;
const MAX_REQUEST_ID_LEN: usize = 96;
const MAX_LABEL_LEN: usize = 128;
const MAX_NOTE_LEN: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OutputAlias {
    pub alias: String,
    pub from_node: String,
    pub from_step: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WorkflowNodeSpec {
    pub id: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<OutputAlias>,
    pub batch: Batch,
    #[serde(default)]
    pub constraints: Option<ConstraintEnvelope>,
    #[serde(default)]
    pub checkpoint_note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSpec {
    pub workflow_id: String,
    pub label: String,
    pub nodes: Vec<WorkflowNodeSpec>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Ready,
    AwaitingApproval,
    Approved,
    Unknown,
    Committed,
    Failed,
    Denied,
    Blocked,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    AwaitingCheckpoint,
    NodeAwaitingApproval,
    NodeApproved,
    UnknownAwaitingPoll,
    Completed,
    Stopped,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRecord {
    pub node_id: String,
    pub request_id: String,
    pub undo_serial: Option<u64>,
    pub published_object_ids: Vec<String>,
    pub owner_continued: bool,
    pub continued_node_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UndoRecord {
    pub node_id: String,
    pub request_id: String,
    pub undo_serial: Option<u64>,
}

#[derive(Clone, Debug)]
struct NodeState {
    spec: WorkflowNodeSpec,
    effective_deps: Vec<String>,
    status: NodeStatus,
    execution_count: u64,
    request_id: Option<String>,
    ticket: Option<Ticket>,
    staged_context: Option<Context>,
    owner_approved: bool,
    published_outputs: BTreeMap<String, String>,
    undo_serial: Option<u64>,
    error_code: Option<String>,
    canonical_receipt: Option<Value>,
}

#[derive(Clone, Debug)]
struct Workflow {
    spec: WorkflowSpec,
    nodes: Vec<NodeState>,
    node_index: BTreeMap<String, usize>,
    pinned_context: Option<Context>,
    last_committed_pre_context: Option<Context>,
    requires_fresh_reads: bool,
    stale_reason: Option<&'static str>,
    status: WorkflowStatus,
    checkpoints: Vec<CheckpointRecord>,
    undo_records: Vec<UndoRecord>,
}

#[derive(Default)]
pub struct Coordinator {
    workflows: BTreeMap<String, Workflow>,
    retired_workflow_ids: HashSet<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_REQUEST_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_text(text: &str, max_len: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max_len && !text.chars().any(char::is_control)
}

fn synthetic_validation_uuid(index: usize, forbidden: &HashSet<String>) -> String {
    let mut candidate_num = index.saturating_add(1);
    loop {
        let candidate = format!("10000000-0000-4000-8000-{candidate_num:012x}");
        if !forbidden.contains(&candidate) {
            return candidate;
        }
        candidate_num = candidate_num.saturating_add(1);
    }
}

fn resolve_action_references(action: &mut Action, map: &BTreeMap<String, String>) {
    let replace_one = |value: &mut String| {
        if let Some(bound) = map.get(value.as_str()) {
            *value = bound.clone();
        }
    };
    match action {
        Action::Transform { source, .. }
        | Action::Extrude { source, .. }
        | Action::Bevel { source, .. }
        | Action::Thickness { source, .. }
        | Action::Outline { source }
        | Action::Attributes { source, .. }
        | Action::Pipe { source, .. }
        | Action::Revolve { source, .. }
        | Action::Cap { source }
        | Action::Mirror { source, .. }
        | Action::Array { source, .. }
        | Action::OffsetCurve { source, .. }
        | Action::SplitCurve { source, .. } => replace_one(source),
        Action::TrimCurve { source, cutter, .. } => {
            replace_one(source);
            replace_one(cutter);
        }
        Action::Boolean { left, right, .. } => {
            replace_one(left);
            replace_one(right);
        }
        Action::Loft { sections } => {
            for section in sections {
                replace_one(section);
            }
        }
        Action::Join { sources } => {
            for source in sources {
                replace_one(source);
            }
        }
        Action::CreateGroup { object_ids, .. } | Action::CreateBlock { object_ids, .. } => {
            for id in object_ids {
                replace_one(id);
            }
        }
        Action::Command { objects, .. } => {
            for id in objects {
                replace_one(id);
            }
        }
        Action::UpdateGroup { add, remove, .. } => {
            for id in add.iter_mut().chain(remove.iter_mut()) {
                replace_one(id);
            }
        }
        Action::Undo { .. }
        | Action::UndoTo { .. }
        | Action::Point { .. }
        | Action::Circle { .. }
        | Action::Curve { .. }
        | Action::Nurbs { .. }
        | Action::NurbsSurface { .. }
        | Action::Box { .. }
        | Action::Sphere { .. }
        | Action::Cylinder { .. }
        | Action::Cone { .. }
        | Action::CreateLayer { .. }
        | Action::UpdateLayer { .. }
        | Action::Ungroup { .. }
        | Action::InsertBlock { .. }
        | Action::DocumentSettings { .. } => {}
    }
}

fn materialize_batch(
    batch: &Batch,
    alias_map: &BTreeMap<String, String>,
) -> Result<Batch, &'static str> {
    let mut materialized = batch.clone();
    for step in &mut materialized.steps {
        resolve_action_references(&mut step.action, alias_map);
        if let Some(ref mut target) = step.replace
            && let Some(bound) = alias_map.get(target.as_str())
        {
            *target = bound.clone();
        }
    }
    Ok(materialized)
}

fn has_forbidden_control_key(key: &str) -> bool {
    matches!(
        key,
        "instructions"
            | "control_flow"
            | "script"
            | "python"
            | "eval"
            | "command"
            | "condition"
            | "loop"
            | "while"
            | "branch"
            | "if"
    )
}

fn has_forbidden_node_kind(value: &str) -> bool {
    matches!(
        value,
        "export" | "narwhal_export" | "capture_view" | "narwhal_capture_view" | "image" | "visual"
    )
}

impl WorkflowSpec {
    /// Strictly parse a raw JSON value into a `WorkflowSpec`, rejecting
    /// export/image nodes and arbitrary control-flow instructions before typed
    /// validation.
    pub fn parse_json(value: &Value) -> Result<Self, &'static str> {
        let obj = value.as_object().ok_or("invalid_workflow_spec")?;
        for key in obj.keys() {
            if has_forbidden_control_key(key) {
                return Err("workflow_forbidden_control_flow");
            }
        }
        if let Some(nodes) = obj.get("nodes").and_then(Value::as_array) {
            for node in nodes {
                let Some(node_obj) = node.as_object() else {
                    return Err("invalid_workflow_spec");
                };
                for (key, val) in node_obj {
                    if has_forbidden_control_key(key) {
                        return Err("workflow_forbidden_control_flow");
                    }
                    if matches!(key.as_str(), "kind" | "tool" | "op") {
                        if val.as_str().is_some_and(has_forbidden_node_kind) {
                            return Err("workflow_forbidden_node_kind");
                        }
                        return Err("invalid_workflow_spec");
                    }
                }
                if let Some(steps) = node_obj
                    .get("batch")
                    .and_then(|b| b.get("steps"))
                    .and_then(Value::as_array)
                {
                    for step in steps {
                        if let Some(op) = step
                            .get("action")
                            .and_then(|a| a.get("op"))
                            .and_then(Value::as_str)
                        {
                            if has_forbidden_node_kind(op) {
                                return Err("workflow_forbidden_node_kind");
                            }
                            if has_forbidden_control_key(op) {
                                return Err("workflow_forbidden_control_flow");
                            }
                            if matches!(op, "undo" | "undo_to") {
                                return Err("workflow_forbidden_action");
                            }
                        }
                    }
                }
            }
        }
        serde_json::from_value::<Self>(value.clone()).map_err(|_| "invalid_workflow_spec")
    }

    /// Validate graph bounds (`1..=8` nodes), uniqueness, acyclicity,
    /// cross-node alias declarations, and each node's `modeling::Batch`.
    pub fn validate(&self, tolerance: f64) -> Result<(), &'static str> {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err("invalid_tolerance");
        }
        if !valid_id(&self.workflow_id) || !valid_text(&self.label, MAX_LABEL_LEN) {
            return Err("invalid_workflow_spec");
        }
        if self.nodes.is_empty() {
            return Err("empty_workflow");
        }
        if self.nodes.len() > MAX_NODES {
            return Err("workflow_node_limit");
        }
        let encoded_len = serde_json::to_vec(self)
            .map_err(|_| "invalid_workflow_spec")?
            .len();
        if encoded_len > MAX_WORKFLOW_BYTES {
            return Err("workflow_budget");
        }

        let mut node_index: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, node) in self.nodes.iter().enumerate() {
            if !valid_id(&node.id) {
                return Err("invalid_workflow_node_id");
            }
            if node_index.insert(node.id.as_str(), idx).is_some() {
                return Err("duplicate_workflow_node");
            }
            if let Some(ref note) = node.checkpoint_note
                && !valid_text(note, MAX_NOTE_LEN)
            {
                return Err("invalid_workflow_spec");
            }
            if node
                .batch
                .steps
                .iter()
                .any(|step| matches!(step.action, Action::Undo { .. } | Action::UndoTo { .. }))
            {
                return Err("workflow_forbidden_action");
            }
        }

        // Validate dependencies, aliases, and each node's Batch.
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        let mut indegree: Vec<usize> = vec![0; self.nodes.len()];

        for (idx, node) in self.nodes.iter().enumerate() {
            let mut dep_set: BTreeSet<usize> = BTreeSet::new();
            let mut seen_explicit: HashSet<&str> = HashSet::new();
            for dep in &node.depends_on {
                if !seen_explicit.insert(dep.as_str()) {
                    return Err("duplicate_dependency");
                }
                if dep == &node.id {
                    return Err("workflow_cycle");
                }
                let dep_idx = *node_index.get(dep.as_str()).ok_or("unknown_dependency")?;
                dep_set.insert(dep_idx);
            }

            if node.aliases.len() > MAX_ALIASES_PER_NODE {
                return Err("workflow_alias_limit");
            }
            let step_ids: HashSet<&str> = node.batch.steps.iter().map(|s| s.id.as_str()).collect();
            let mut forbidden_uuids: HashSet<String> = HashSet::new();
            for step in &node.batch.steps {
                if let Some(ref target) = step.replace {
                    forbidden_uuids.insert(target.to_ascii_lowercase());
                }
            }

            let mut seen_aliases: HashSet<&str> = HashSet::new();
            let mut validation_alias_map: BTreeMap<String, String> = BTreeMap::new();
            for (alias_idx, binding) in node.aliases.iter().enumerate() {
                if !valid_id(&binding.alias) || catalog::uuid(&binding.alias) {
                    return Err("invalid_dependency_alias");
                }
                if !seen_aliases.insert(binding.alias.as_str()) {
                    return Err("duplicate_dependency_alias");
                }
                if step_ids.contains(binding.alias.as_str()) {
                    return Err("alias_collides_with_step_id");
                }
                if binding.from_node == node.id {
                    return Err("workflow_cycle");
                }
                let src_idx = *node_index
                    .get(binding.from_node.as_str())
                    .ok_or("unknown_dependency_alias")?;
                let src_node = self.nodes.get(src_idx).ok_or("unknown_dependency_alias")?;
                if !src_node
                    .batch
                    .steps
                    .iter()
                    .any(|s| s.id == binding.from_step && s.is_published_geometry_output())
                {
                    return Err("unknown_dependency_alias");
                }
                dep_set.insert(src_idx);
                let synth = synthetic_validation_uuid(alias_idx, &forbidden_uuids);
                forbidden_uuids.insert(synth.clone());
                validation_alias_map.insert(binding.alias.clone(), synth);
            }

            let validation_batch = materialize_batch(&node.batch, &validation_alias_map)?;
            validation_batch.validate(tolerance)?;
            if let Some(ref envelope) = node.constraints {
                envelope.validate(&validation_batch, tolerance)?;
            }

            if let Some(slot) = indegree.get_mut(idx) {
                *slot = dep_set.len();
            }
            for dep_idx in dep_set {
                if let Some(children) = dependents.get_mut(dep_idx) {
                    children.push(idx);
                }
            }
        }

        // Kahn's topological sort to prove acyclicity.
        let mut queue: VecDeque<usize> = indegree
            .iter()
            .enumerate()
            .filter_map(|(idx, deg)| (*deg == 0).then_some(idx))
            .collect();
        let mut visited = 0usize;
        while let Some(curr) = queue.pop_front() {
            visited = visited.saturating_add(1);
            if let Some(children) = dependents.get(curr) {
                for &child in children {
                    if let Some(deg) = indegree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            queue.push_back(child);
                        }
                    }
                }
            }
        }
        if visited != self.nodes.len() {
            return Err("workflow_cycle");
        }
        Ok(())
    }
}

impl Workflow {
    fn node_by_id(&self, node_id: &str) -> Result<&NodeState, &'static str> {
        let idx = *self
            .node_index
            .get(node_id)
            .ok_or("unknown_workflow_node")?;
        self.nodes.get(idx).ok_or("unknown_workflow_node")
    }

    fn node_by_id_mut(&mut self, node_id: &str) -> Result<&mut NodeState, &'static str> {
        let idx = *self
            .node_index
            .get(node_id)
            .ok_or("unknown_workflow_node")?;
        self.nodes.get_mut(idx).ok_or("unknown_workflow_node")
    }

    fn has_unknown_node(&self) -> bool {
        self.nodes.iter().any(|n| n.status == NodeStatus::Unknown)
    }

    fn has_in_flight_node(&self) -> bool {
        self.nodes.iter().any(|n| {
            matches!(
                n.status,
                NodeStatus::AwaitingApproval | NodeStatus::Approved | NodeStatus::Unknown
            )
        })
    }

    fn ready_node_ids(&self) -> Vec<String> {
        // Never surface any ready descendant or sibling while a node has an
        // unconfirmed consumed publication (`Unknown`) or active ticket.
        if self.has_in_flight_node() {
            return Vec::new();
        }
        self.nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Ready)
            .map(|n| n.spec.id.clone())
            .collect()
    }

    fn published_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Committed)
            .count()
    }

    fn recompute_readiness_and_status(&mut self) {
        let committed_ids: HashSet<String> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Committed)
            .map(|n| n.spec.id.clone())
            .collect();

        for node in &mut self.nodes {
            if node.status == NodeStatus::Pending
                && node
                    .effective_deps
                    .iter()
                    .all(|dep| committed_ids.contains(dep))
            {
                node.status = NodeStatus::Ready;
            }
        }

        if self.nodes.iter().any(|n| n.status == NodeStatus::Unknown) {
            self.status = WorkflowStatus::UnknownAwaitingPoll;
        } else if self
            .nodes
            .iter()
            .any(|n| n.status == NodeStatus::AwaitingApproval)
        {
            self.status = WorkflowStatus::NodeAwaitingApproval;
        } else if self.nodes.iter().any(|n| n.status == NodeStatus::Approved) {
            self.status = WorkflowStatus::NodeApproved;
        } else if self.nodes.iter().all(|n| n.status == NodeStatus::Committed) {
            self.status = WorkflowStatus::Completed;
        } else if self.nodes.iter().any(|n| n.status == NodeStatus::Cancelled)
            && !self.nodes.iter().any(|n| n.status == NodeStatus::Ready)
        {
            self.status = WorkflowStatus::Cancelled;
        } else if self.nodes.iter().any(|n| n.status == NodeStatus::Ready) {
            self.status = WorkflowStatus::AwaitingCheckpoint;
        } else {
            self.status = WorkflowStatus::Stopped;
        }
    }

    fn block_descendants(&mut self, failed_node_id: &str) {
        let mut blocked_set: HashSet<String> = HashSet::new();
        blocked_set.insert(failed_node_id.to_owned());
        loop {
            let mut changed = false;
            for node in &mut self.nodes {
                if matches!(node.status, NodeStatus::Pending | NodeStatus::Ready)
                    && node
                        .effective_deps
                        .iter()
                        .any(|dep| blocked_set.contains(dep))
                {
                    node.status = NodeStatus::Blocked;
                    node.error_code = Some("upstream_node_failed_or_denied".to_owned());
                    blocked_set.insert(node.spec.id.clone());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn snapshot_json(&self) -> Value {
        let ready = self.ready_node_ids();
        let committed_nodes: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Committed)
            .map(|n| n.spec.id.as_str())
            .collect();
        let blocked_nodes: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Blocked)
            .map(|n| n.spec.id.as_str())
            .collect();
        let unknown_nodes: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Unknown)
            .map(|n| n.spec.id.as_str())
            .collect();
        let failed_nodes: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Failed)
            .map(|n| n.spec.id.as_str())
            .collect();
        let denied_nodes: Vec<&str> = self
            .nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Denied)
            .map(|n| n.spec.id.as_str())
            .collect();
        let mut published_outputs = BTreeMap::new();
        for node in &self.nodes {
            if node.status == NodeStatus::Committed && !node.published_outputs.is_empty() {
                published_outputs.insert(node.spec.id.clone(), node.published_outputs.clone());
            }
        }
        let node_summaries: Vec<Value> = self
            .nodes
            .iter()
            .map(|node| {
                json!({
                    "id": node.spec.id,
                    "status": node.status,
                    "depends_on": node.effective_deps,
                    "execution_count": node.execution_count,
                    "request_id": node.request_id,
                    "undo_serial": node.undo_serial,
                    "published_outputs": node.published_outputs,
                    "error_code": node.error_code,
                    "awaiting_poll": node.status == NodeStatus::Unknown,
                    "may_rerun": false,
                })
            })
            .collect();
        let requires_owner_continuation =
            self.status == WorkflowStatus::AwaitingCheckpoint && !ready.is_empty();
        let requires_new_approval = self.stale_reason.is_some()
            || (!ready.is_empty() && (self.requires_fresh_reads || requires_owner_continuation));
        json!({
            "schema": SCHEMA,
            "workflow_id": self.spec.workflow_id,
            "label": self.spec.label,
            "status": self.status,
            "ready": ready,
            "published_count": self.published_count(),
            "committed_nodes": committed_nodes,
            "blocked_nodes": blocked_nodes,
            "unknown_nodes": unknown_nodes,
            "failed_nodes": failed_nodes,
            "denied_nodes": denied_nodes,
            "published_outputs": published_outputs,
            "checkpoints": self.checkpoints,
            "undo_records": self.undo_records,
            "undo_count": self.undo_records.len(),
            "requires_fresh_reads": self.requires_fresh_reads,
            "requires_new_approval": requires_new_approval,
            "requires_owner_continuation": requires_owner_continuation,
            "stale_reason": self.stale_reason,
            "authority_carried": false,
            "single_transaction": false,
            "one_undo_per_committed_node": true,
            "nodes": node_summaries,
        })
    }
}

fn check_published_geometry_receipt(
    batch: &Batch,
    output: &Value,
) -> Result<BTreeMap<String, String>, &'static str> {
    let objects = output
        .get("objects")
        .and_then(Value::as_array)
        .ok_or("modeling_receipt_invalid")?;
    let published_steps: Vec<&Step> = batch
        .steps
        .iter()
        .filter(|s| s.is_published_geometry_output())
        .collect();
    if objects.len() != published_steps.len() {
        return Err("modeling_receipt_invalid");
    }
    let mut outputs = BTreeMap::new();
    for (fact, step) in objects.iter().zip(published_steps) {
        let step_name = fact
            .get("step")
            .and_then(Value::as_str)
            .ok_or("modeling_receipt_invalid")?;
        let object_id = fact
            .get("object_id")
            .and_then(Value::as_str)
            .filter(|id| catalog::uuid(id))
            .ok_or("modeling_receipt_invalid")?;
        if step_name != step.id {
            return Err("modeling_receipt_invalid");
        }
        outputs.insert(step.id.clone(), object_id.to_ascii_lowercase());
    }
    Ok(outputs)
}

impl Coordinator {
    pub fn clear(&mut self) {
        self.workflows.clear();
        self.retired_workflow_ids.clear();
    }

    pub fn retire_active(&mut self) {
        for workflow_id in self.workflows.keys() {
            if self.retired_workflow_ids.len() < MAX_RETIRED_WORKFLOWS {
                self.retired_workflow_ids.insert(workflow_id.clone());
            }
        }
        self.workflows.clear();
    }

    pub fn create(&mut self, spec: WorkflowSpec, context: Context) -> Result<Value, &'static str> {
        context.validate()?;
        spec.validate(context.tolerance)?;
        if self.workflows.len() >= MAX_WORKFLOWS
            || self.retired_workflow_ids.len() >= MAX_RETIRED_WORKFLOWS
        {
            return Err("workflow_limit");
        }
        if self.retired_workflow_ids.contains(&spec.workflow_id) {
            return Err("workflow_id_replayed");
        }
        if self.workflows.contains_key(&spec.workflow_id) {
            return Err("workflow_already_exists");
        }

        let mut node_index = BTreeMap::new();
        let mut nodes = Vec::with_capacity(spec.nodes.len());
        for (idx, node_spec) in spec.nodes.iter().enumerate() {
            let mut dep_set: BTreeSet<String> = node_spec.depends_on.iter().cloned().collect();
            for alias in &node_spec.aliases {
                dep_set.insert(alias.from_node.clone());
            }
            let effective_deps: Vec<String> = dep_set.into_iter().collect();
            let status = if effective_deps.is_empty() {
                NodeStatus::Ready
            } else {
                NodeStatus::Pending
            };
            node_index.insert(node_spec.id.clone(), idx);
            nodes.push(NodeState {
                spec: node_spec.clone(),
                effective_deps,
                status,
                execution_count: 0,
                request_id: None,
                ticket: None,
                staged_context: None,
                owner_approved: false,
                published_outputs: BTreeMap::new(),
                undo_serial: None,
                error_code: None,
                canonical_receipt: None,
            });
        }

        let workflow = Workflow {
            spec: spec.clone(),
            nodes,
            node_index,
            pinned_context: Some(context),
            last_committed_pre_context: None,
            requires_fresh_reads: false,
            stale_reason: None,
            status: WorkflowStatus::AwaitingCheckpoint,
            checkpoints: Vec::new(),
            undo_records: Vec::new(),
        };
        let snapshot = workflow.snapshot_json();
        self.workflows.insert(spec.workflow_id, workflow);
        Ok(snapshot)
    }

    pub fn status(&self, workflow_id: &str) -> Result<Value, &'static str> {
        let wf = self.workflows.get(workflow_id).ok_or("unknown_workflow")?;
        Ok(wf.snapshot_json())
    }

    pub fn refresh_checkpoint(
        &mut self,
        gate: &mut Gate,
        conversation_id: u64,
        generation: u64,
        workflow_id: &str,
        current: Context,
    ) -> Result<Value, &'static str> {
        current.validate()?;
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;
        if wf.has_unknown_node() {
            return Err("workflow_node_unknown_poll_required");
        }
        if wf.last_committed_pre_context.as_ref() == Some(&current) {
            wf.pinned_context = None;
            wf.requires_fresh_reads = true;
            wf.stale_reason = Some("pre_commit_context_reused");
            return Err("stale_context");
        }
        // Any unconsumed staged/approved ticket under an older context must be
        // invalidated before re-pinning the checkpoint to the freshly read context.
        for node in &mut wf.nodes {
            if matches!(
                node.status,
                NodeStatus::AwaitingApproval | NodeStatus::Approved
            ) {
                if let Some(ref req_id) = node.request_id {
                    let _ = gate.cancel_pending(conversation_id, generation, req_id);
                }
                node.status = NodeStatus::Ready;
                node.request_id = None;
                node.ticket = None;
                node.staged_context = None;
                node.owner_approved = false;
            }
        }
        wf.pinned_context = Some(current);
        wf.requires_fresh_reads = false;
        wf.stale_reason = None;
        wf.recompute_readiness_and_status();
        Ok(wf.snapshot_json())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stage_node(
        &mut self,
        gate: &mut Gate,
        request_token: Token,
        used_call_ids: &mut HashSet<String>,
        workflow_id: &str,
        node_id: &str,
        request_id: String,
        current: Context,
    ) -> Result<Value, &'static str> {
        if !valid_request_id(&request_id) {
            return Err("invalid_modeling_request_id");
        }
        current.validate()?;
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;

        // Check target node state before checking cross-node flight rules so
        // polling an unknown node returns the clearest refusal code.
        let target_status = wf.node_by_id(node_id)?.status;
        match target_status {
            NodeStatus::Unknown => return Err("workflow_node_unknown_poll_required"),
            NodeStatus::Blocked => return Err("workflow_node_blocked"),
            NodeStatus::Denied => return Err("workflow_node_denied"),
            NodeStatus::Failed => return Err("workflow_node_failed"),
            NodeStatus::Committed => return Err("workflow_node_already_committed"),
            NodeStatus::AwaitingApproval | NodeStatus::Approved => {
                return Err("workflow_node_already_staged");
            }
            NodeStatus::Pending => return Err("workflow_node_not_ready"),
            NodeStatus::Cancelled => return Err("workflow_cancelled"),
            NodeStatus::Ready => {}
        }
        if wf.has_unknown_node() {
            return Err("workflow_node_unknown_poll_required");
        }
        if wf.has_in_flight_node() {
            return Err("workflow_node_in_flight");
        }
        if gate.has_in_flight() {
            return Err("modeling_pending");
        }
        if used_call_ids.contains(&request_id) {
            return Err("modeling_call_replayed");
        }
        if wf.requires_fresh_reads
            || wf.pinned_context.as_ref() != Some(&current)
            || wf.last_committed_pre_context.as_ref() == Some(&current)
        {
            wf.pinned_context = None;
            wf.requires_fresh_reads = true;
            wf.stale_reason = Some("stale_context");
            return Err("stale_context");
        }

        // Resolve cross-node aliases exclusively from publisher-confirmed
        // committed upstream nodes.
        let aliases = wf.node_by_id(node_id)?.spec.aliases.clone();
        let mut alias_map = BTreeMap::new();
        for binding in &aliases {
            let upstream = wf.node_by_id(&binding.from_node)?;
            if upstream.status != NodeStatus::Committed {
                return Err("unresolved_workflow_alias");
            }
            let bound_uuid = upstream
                .published_outputs
                .get(&binding.from_step)
                .ok_or("unresolved_workflow_alias")?;
            alias_map.insert(binding.alias.clone(), bound_uuid.clone());
        }

        let (raw_batch, constraints) = {
            let node = wf.node_by_id(node_id)?;
            (node.spec.batch.clone(), node.spec.constraints.clone())
        };
        let materialized_batch = materialize_batch(&raw_batch, &alias_map)?;
        materialized_batch.validate(current.tolerance)?;

        // Always enforce per-node owner checkpoint review, even if Gate was in Build mode.
        gate.set_mode(Mode::Review)?;
        let staged = gate.stage_with_constraints(
            request_token,
            request_id.clone(),
            materialized_batch,
            current.clone(),
            constraints,
        )?;
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone())
            .map_err(|_| "invalid_modeling_ticket")?;
        used_call_ids.insert(request_id.clone());

        let node = wf.node_by_id_mut(node_id)?;
        node.status = NodeStatus::AwaitingApproval;
        node.request_id = Some(request_id);
        node.ticket = Some(ticket);
        node.staged_context = Some(current);
        node.owner_approved = false;
        wf.recompute_readiness_and_status();

        let mut response = wf.snapshot_json();
        if let Some(obj) = response.as_object_mut() {
            obj.insert("node_id".into(), json!(node_id));
            obj.insert("ticket".into(), staged["ticket"].clone());
            obj.insert("batch".into(), staged["batch"].clone());
            obj.insert("gate_status".into(), staged["status"].clone());
        }
        Ok(response)
    }

    pub fn decide_node(
        &mut self,
        gate: &mut Gate,
        workflow_id: &str,
        node_id: &str,
        ticket: Option<&Ticket>,
        current: Context,
        allow: bool,
    ) -> Result<Value, &'static str> {
        current.validate()?;
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;

        let (status, ticket_opt, staged_ctx_opt, constraints) = {
            let node = wf.node_by_id(node_id)?;
            (
                node.status,
                node.ticket.clone(),
                node.staged_context.clone(),
                node.spec.constraints.clone(),
            )
        };

        match status {
            NodeStatus::Ready if !allow => {
                if ticket.is_some() {
                    return Err("stale_modeling_ticket");
                }
                if wf.requires_fresh_reads || wf.pinned_context.as_ref() != Some(&current) {
                    wf.pinned_context = None;
                    wf.requires_fresh_reads = true;
                    wf.stale_reason = Some("stale_context");
                    return Err("stale_context");
                }
                let node = wf.node_by_id_mut(node_id)?;
                node.status = NodeStatus::Denied;
                node.owner_approved = false;
                node.error_code = Some("workflow_continuation_denied".to_owned());
                wf.block_descendants(node_id);
                wf.recompute_readiness_and_status();
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("decision".into(), json!("denied"));
                    obj.insert("advanced".into(), json!(true));
                    obj.insert("idempotent_replay".into(), json!(false));
                }
                Ok(response)
            }
            NodeStatus::Approved if allow => {
                let staged_ticket = ticket_opt.ok_or("unknown_modeling_ticket")?;
                if ticket != Some(&staged_ticket) {
                    return Err("stale_modeling_ticket");
                }
                if !wf.requires_fresh_reads
                    && wf.pinned_context.as_ref() == Some(&current)
                    && staged_ctx_opt.as_ref() == Some(&current)
                {
                    let mut response = wf.snapshot_json();
                    if let Some(obj) = response.as_object_mut() {
                        obj.insert("node_id".into(), json!(node_id));
                        obj.insert("decision".into(), json!("approved"));
                        obj.insert("advanced".into(), json!(false));
                        obj.insert("idempotent_replay".into(), json!(true));
                    }
                    return Ok(response);
                }
                let _ = gate.decide_with_constraints(
                    &staged_ticket,
                    &current,
                    false,
                    Some(&constraints),
                );
                let node = wf.node_by_id_mut(node_id)?;
                node.status = NodeStatus::Ready;
                node.request_id = None;
                node.ticket = None;
                node.staged_context = None;
                node.owner_approved = false;
                wf.pinned_context = None;
                wf.requires_fresh_reads = true;
                wf.stale_reason = Some("stale_context");
                wf.recompute_readiness_and_status();
                Err("stale_context")
            }
            NodeStatus::AwaitingApproval => {
                let staged_ticket = ticket_opt.ok_or("unknown_modeling_ticket")?;
                if ticket != Some(&staged_ticket) {
                    return Err("stale_modeling_ticket");
                }
                if wf.requires_fresh_reads
                    || wf.pinned_context.as_ref() != Some(&current)
                    || staged_ctx_opt.as_ref() != Some(&current)
                {
                    let _ = gate.decide_with_constraints(
                        &staged_ticket,
                        &current,
                        false,
                        Some(&constraints),
                    );
                    let node = wf.node_by_id_mut(node_id)?;
                    node.status = NodeStatus::Ready;
                    node.request_id = None;
                    node.ticket = None;
                    node.staged_context = None;
                    node.owner_approved = false;
                    wf.pinned_context = None;
                    wf.requires_fresh_reads = true;
                    wf.stale_reason = Some("stale_context");
                    wf.recompute_readiness_and_status();
                    return Err("stale_context");
                }
                let gate_reply = gate.decide_with_constraints(
                    &staged_ticket,
                    &current,
                    allow,
                    Some(&constraints),
                )?;
                let node = wf.node_by_id_mut(node_id)?;
                if allow {
                    node.status = NodeStatus::Approved;
                    node.owner_approved = true;
                } else {
                    node.status = NodeStatus::Denied;
                    node.owner_approved = false;
                    node.error_code = Some("modeling_rejected".to_owned());
                    wf.block_descendants(node_id);
                }
                wf.recompute_readiness_and_status();
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert(
                        "decision".into(),
                        json!(if allow { "approved" } else { "denied" }),
                    );
                    obj.insert("gate_status".into(), gate_reply["status"].clone());
                    obj.insert("advanced".into(), json!(true));
                    obj.insert("idempotent_replay".into(), json!(false));
                }
                Ok(response)
            }
            NodeStatus::Unknown => Err("workflow_node_unknown_poll_required"),
            NodeStatus::Blocked => Err("workflow_node_blocked"),
            NodeStatus::Denied => Err("workflow_node_denied"),
            NodeStatus::Committed => Err("workflow_node_already_committed"),
            _ => Err("modeling_decision_spent"),
        }
    }

    pub fn consume_node(
        &mut self,
        gate: &mut Gate,
        workflow_id: &str,
        node_id: &str,
        ticket: &Ticket,
        current: Context,
    ) -> Result<Value, &'static str> {
        current.validate()?;
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;
        let (status, owner_approved, ticket_opt, staged_ctx_opt, constraints) = {
            let node = wf.node_by_id(node_id)?;
            (
                node.status,
                node.owner_approved,
                node.ticket.clone(),
                node.staged_context.clone(),
                node.spec.constraints.clone(),
            )
        };
        if status == NodeStatus::Unknown {
            return Err("workflow_node_unknown_poll_required");
        }
        if status != NodeStatus::Approved || !owner_approved {
            return Err("modeling_approval_required");
        }
        let staged_ticket = ticket_opt.ok_or("unknown_modeling_ticket")?;
        if ticket != &staged_ticket {
            return Err("stale_modeling_ticket");
        }
        if wf.requires_fresh_reads
            || wf.pinned_context.as_ref() != Some(&current)
            || staged_ctx_opt.as_ref() != Some(&current)
        {
            let _ = gate.consume_with_constraints(&staged_ticket, &current, Some(&constraints));
            let node = wf.node_by_id_mut(node_id)?;
            node.status = NodeStatus::Ready;
            node.request_id = None;
            node.ticket = None;
            node.staged_context = None;
            node.owner_approved = false;
            wf.pinned_context = None;
            wf.requires_fresh_reads = true;
            wf.stale_reason = Some("stale_context");
            wf.recompute_readiness_and_status();
            return Err("stale_context");
        }

        let consumed =
            gate.consume_with_constraints(&staged_ticket, &current, Some(&constraints))?;
        let request_id = staged_ticket.call_id.clone();
        let node = wf.node_by_id_mut(node_id)?;
        node.execution_count = node.execution_count.saturating_add(1);
        node.status = NodeStatus::Unknown;
        wf.recompute_readiness_and_status();

        let mut response = wf.snapshot_json();
        if let Some(obj) = response.as_object_mut() {
            obj.insert("node_id".into(), json!(node_id));
            obj.insert("node_status".into(), json!("unknown"));
            obj.insert("awaiting_poll".into(), json!(true));
            obj.insert("recovery_action".into(), json!("poll_original"));
            obj.insert("poll_tool".into(), json!("narwhal.model_result"));
            obj.insert("may_rerun".into(), json!(false));
            obj.insert("request_id".into(), json!(request_id));
            obj.insert("consumed".into(), consumed);
        }
        Ok(response)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_publication(
        &mut self,
        gate: &mut Gate,
        workflow_id: &str,
        node_id: &str,
        request_id: &str,
        output: Value,
        is_error: bool,
        post_context: Option<Context>,
    ) -> Result<Value, &'static str> {
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;
        let (status, recorded_req_id, recorded_receipt, ticket_opt, staged_ctx_opt, batch) = {
            let node = wf.node_by_id(node_id)?;
            (
                node.status,
                node.request_id.clone(),
                node.canonical_receipt.clone(),
                node.ticket.clone(),
                node.staged_context.clone(),
                node.spec.batch.clone(),
            )
        };

        // Idempotent duplicate acknowledgement / receipt advances at most once.
        if status == NodeStatus::Committed && recorded_req_id.as_deref() == Some(request_id) {
            if !is_error && recorded_receipt.as_ref() == Some(&output) {
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("node_status".into(), json!("committed"));
                    obj.insert("idempotent_replay".into(), json!(true));
                    obj.insert("advanced".into(), json!(false));
                }
                return Ok(response);
            }
            return Err("modeling_publication_mismatch");
        }
        if status == NodeStatus::Failed && recorded_req_id.as_deref() == Some(request_id) {
            if is_error {
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("node_status".into(), json!("failed"));
                    obj.insert("idempotent_replay".into(), json!(true));
                    obj.insert("advanced".into(), json!(false));
                }
                return Ok(response);
            }
            return Err("modeling_publication_mismatch");
        }

        if status != NodeStatus::Unknown || recorded_req_id.as_deref() != Some(request_id) {
            return Err("modeling_publication_spent");
        }
        if !is_error && let Some(ref next_ctx) = post_context {
            next_ctx.validate()?;
            if output.get("undo_performed") != Some(&json!(true))
                && staged_ctx_opt.as_ref() == Some(next_ctx)
            {
                return Err("stale_context");
            }
        }

        let ticket = ticket_opt.ok_or("unknown_modeling_ticket")?;
        let pub_res = gate.publication(&ticket, output, is_error)?;
        let tool_result = gate.result(&ticket)?;

        if !is_error {
            let published_outputs = check_published_geometry_receipt(&batch, &tool_result.output)?;
            let undo_serial = tool_result
                .output
                .get("undo_serial")
                .and_then(Value::as_u64);
            let published_object_ids: Vec<String> = published_outputs.values().cloned().collect();
            if let Some(last_cp) = wf.checkpoints.last_mut()
                && !last_cp.owner_continued
            {
                last_cp.owner_continued = true;
                last_cp.continued_node_id = Some(node_id.to_owned());
            }
            wf.checkpoints.push(CheckpointRecord {
                node_id: node_id.to_owned(),
                request_id: request_id.to_owned(),
                undo_serial,
                published_object_ids,
                owner_continued: false,
                continued_node_id: None,
            });
            wf.undo_records.push(UndoRecord {
                node_id: node_id.to_owned(),
                request_id: request_id.to_owned(),
                undo_serial,
            });
            wf.last_committed_pre_context = staged_ctx_opt;
            if let Some(next_ctx) = post_context {
                wf.pinned_context = Some(next_ctx);
                wf.requires_fresh_reads = false;
            } else {
                wf.pinned_context = None;
                wf.requires_fresh_reads = true;
            }
            wf.stale_reason = None;

            let node = wf.node_by_id_mut(node_id)?;
            node.published_outputs = published_outputs;
            node.undo_serial = undo_serial;
            node.canonical_receipt = Some(tool_result.output.clone());
            node.staged_context = None;
            node.status = NodeStatus::Committed;
            wf.recompute_readiness_and_status();

            let mut response = wf.snapshot_json();
            if let Some(obj) = response.as_object_mut() {
                obj.insert("node_id".into(), json!(node_id));
                obj.insert("node_status".into(), json!("committed"));
                obj.insert("idempotent_replay".into(), json!(false));
                obj.insert("advanced".into(), json!(true));
                obj.insert("publication".into(), pub_res);
                obj.insert("result".into(), json!(tool_result));
            }
            Ok(response)
        } else {
            let code = tool_result
                .output
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("modeling_publication_failed")
                .to_owned();
            let node = wf.node_by_id_mut(node_id)?;
            node.status = NodeStatus::Failed;
            node.error_code = Some(code);
            node.canonical_receipt = Some(tool_result.output.clone());
            node.staged_context = None;
            wf.block_descendants(node_id);
            wf.recompute_readiness_and_status();

            let mut response = wf.snapshot_json();
            if let Some(obj) = response.as_object_mut() {
                obj.insert("node_id".into(), json!(node_id));
                obj.insert("node_status".into(), json!("failed"));
                obj.insert("idempotent_replay".into(), json!(false));
                obj.insert("advanced".into(), json!(true));
                obj.insert("may_rerun".into(), json!(false));
                obj.insert("publication".into(), pub_res);
                obj.insert("result".into(), json!(tool_result));
            }
            Ok(response)
        }
    }

    pub fn poll_node(
        &mut self,
        gate: &mut Gate,
        workflow_id: &str,
        node_id: &str,
    ) -> Result<Value, &'static str> {
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;
        let (status, req_id_opt) = {
            let node = wf.node_by_id(node_id)?;
            (node.status, node.request_id.clone())
        };
        match status {
            NodeStatus::Unknown => {
                let req_id = req_id_opt.ok_or("unknown_modeling_ticket")?;
                let lookup = gate.lookup(&req_id)?;
                if lookup.get("status").and_then(Value::as_str) == Some("finished") {
                    let code = lookup["result"]["output"]
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("modeling_expired")
                        .to_owned();
                    let node = wf.node_by_id_mut(node_id)?;
                    node.status = NodeStatus::Failed;
                    node.error_code = Some(code);
                    node.canonical_receipt = Some(lookup["result"]["output"].clone());
                    wf.block_descendants(node_id);
                    wf.recompute_readiness_and_status();
                    let mut response = wf.snapshot_json();
                    if let Some(obj) = response.as_object_mut() {
                        obj.insert("node_id".into(), json!(node_id));
                        obj.insert("node_status".into(), json!("failed"));
                        obj.insert("awaiting_poll".into(), json!(false));
                        obj.insert("may_rerun".into(), json!(false));
                        obj.insert("request_id".into(), json!(req_id));
                        obj.insert("lookup".into(), lookup);
                    }
                    Ok(response)
                } else {
                    let mut response = wf.snapshot_json();
                    if let Some(obj) = response.as_object_mut() {
                        obj.insert("node_id".into(), json!(node_id));
                        obj.insert("node_status".into(), json!("unknown"));
                        obj.insert("awaiting_poll".into(), json!(true));
                        obj.insert("recovery_action".into(), json!("poll_original"));
                        obj.insert("poll_tool".into(), json!("narwhal.model_result"));
                        obj.insert("may_rerun".into(), json!(false));
                        obj.insert("request_id".into(), json!(req_id));
                        obj.insert("lookup".into(), lookup);
                    }
                    Ok(response)
                }
            }
            NodeStatus::Committed => {
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("node_status".into(), json!("committed"));
                    obj.insert("awaiting_poll".into(), json!(false));
                    obj.insert("idempotent_replay".into(), json!(true));
                    obj.insert("advanced".into(), json!(false));
                }
                Ok(response)
            }
            NodeStatus::AwaitingApproval | NodeStatus::Approved => {
                let req_id = req_id_opt.ok_or("unknown_modeling_ticket")?;
                let lookup = gate.lookup(&req_id)?;
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("node_status".into(), json!(status));
                    obj.insert("awaiting_poll".into(), json!(false));
                    obj.insert("request_id".into(), json!(req_id));
                    obj.insert("lookup".into(), lookup);
                }
                Ok(response)
            }
            other => {
                let mut response = wf.snapshot_json();
                if let Some(obj) = response.as_object_mut() {
                    obj.insert("node_id".into(), json!(node_id));
                    obj.insert("node_status".into(), json!(other));
                    obj.insert("awaiting_poll".into(), json!(false));
                    obj.insert("may_rerun".into(), json!(false));
                }
                Ok(response)
            }
        }
    }

    pub fn cancel(
        &mut self,
        gate: &mut Gate,
        conversation_id: u64,
        generation: u64,
        workflow_id: &str,
    ) -> Result<Value, &'static str> {
        let wf = self
            .workflows
            .get_mut(workflow_id)
            .ok_or("unknown_workflow")?;
        let mut too_late_consumed = Vec::new();
        for node in &mut wf.nodes {
            match node.status {
                NodeStatus::AwaitingApproval | NodeStatus::Approved => {
                    if let Some(ref req_id) = node.request_id {
                        let _ = gate.cancel_pending(conversation_id, generation, req_id);
                    }
                    node.status = NodeStatus::Cancelled;
                    node.owner_approved = false;
                    node.staged_context = None;
                }
                NodeStatus::Pending | NodeStatus::Ready => {
                    node.status = NodeStatus::Cancelled;
                }
                NodeStatus::Unknown => {
                    too_late_consumed.push(node.spec.id.clone());
                }
                NodeStatus::Committed
                | NodeStatus::Failed
                | NodeStatus::Denied
                | NodeStatus::Blocked
                | NodeStatus::Cancelled => {}
            }
        }
        wf.pinned_context = None;
        wf.recompute_readiness_and_status();
        let mut response = wf.snapshot_json();
        if let Some(obj) = response.as_object_mut() {
            obj.insert("too_late_consumed_nodes".into(), json!(too_late_consumed));
        }
        Ok(response)
    }
}
