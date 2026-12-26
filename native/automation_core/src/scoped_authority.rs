//! OURS: Local-host-only least-authority modeling scope grant.
//!
//! A scope grant is strictly a restriction intersected with existing Review/Build
//! modeling authority; it never widens authority, never auto-approves Review
//! batches, never grants image/export permission, and can never be supplied by
//! a provider tool or imported transcript/capsule.

use crate::{
    catalog,
    modeling::{Batch, Context, MAX_STEPS, Mode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};

pub const MAX_SCOPE_SOURCES: usize = 64;
pub const MAX_SCOPE_REPLACEMENTS: usize = 64;
pub const MAX_SCOPE_OPERATIONS: usize = 32;
pub const MAX_SCOPE_OUTPUTS: usize = MAX_STEPS;

const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

/// Supported canonical `modeling::Action` operation names.
/// Deliberately excludes image capture and export operations.
pub const SUPPORTED_OPERATIONS: &[&str] = &[
    "undo",
    // Intentionally excludes `undo_to`: it can take back several records, whose objects a
    // `ScopeGrantSpec` does not name.
    "point",
    "circle",
    "curve",
    "nurbs",
    "nurbs_surface",
    "box",
    "sphere",
    "cylinder",
    "cone",
    "transform",
    "mirror",
    "array",
    "revolve",
    "pipe",
    "extrude",
    "boolean",
    "loft",
    "join",
    "cap",
    "bevel",
    "thickness",
    "outline",
    "attributes",
    "create_layer",
    // `update_layer` targets existing layer UUIDs rather than `ScopeGrantSpec.sources`/`replacements`,
    // so scoped grants fail closed until layer-target authority is modeled explicitly.
    // Intentionally excludes `document_settings`: `ScopeGrantSpec` only scopes
    // object UUIDs (`sources`/`replacements`), whereas `document_settings`
    // mutates whole-document units/tolerances and can scale all objects.
    "create_group",
    // Intentionally excludes `insert_block` and `create_block`: `ScopeGrantSpec` does not
    // scope the block definition table.
    // Intentionally excludes `update_group` and `ungroup`: `ScopeGrantSpec` only
    // scopes object UUIDs (`sources`/`replacements`), not group table UUIDs or
    // existing multi-member group memberships.
    "command",
];

pub fn is_supported_operation(op: &str) -> bool {
    SUPPORTED_OPERATIONS.contains(&op)
}

fn non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}

/// Trusted-host input specification for a modeling scope restriction grant.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScopeGrantSpec {
    pub sources: Vec<String>,
    pub replacements: Vec<String>,
    pub operations: Vec<String>,
    pub max_outputs: usize,
    pub context: Context,
}

impl ScopeGrantSpec {
    pub fn validate(self, revision: u64) -> Result<ScopeGrant, &'static str> {
        self.context.validate()?;
        if self.sources.len() > MAX_SCOPE_SOURCES {
            return Err("scope_source_limit");
        }
        if self.replacements.len() > MAX_SCOPE_REPLACEMENTS {
            return Err("scope_replacement_limit");
        }
        if self.operations.is_empty() {
            return Err("invalid_scope_operation");
        }
        if self.operations.len() > MAX_SCOPE_OPERATIONS {
            return Err("scope_operation_limit");
        }
        if self.max_outputs == 0 || self.max_outputs > MAX_SCOPE_OUTPUTS {
            return Err("invalid_scope_max_outputs");
        }

        let mut sources = BTreeSet::new();
        for raw in self.sources {
            if !non_nil_uuid(&raw) {
                return Err("invalid_scope_source");
            }
            let canon = raw.to_ascii_lowercase();
            if !sources.insert(canon) {
                return Err("duplicate_scope_source");
            }
        }

        let mut replacements = BTreeSet::new();
        for raw in self.replacements {
            if !non_nil_uuid(&raw) {
                return Err("invalid_scope_replacement");
            }
            let canon = raw.to_ascii_lowercase();
            if !sources.contains(&canon) {
                return Err("scope_replacement_not_in_sources");
            }
            if !replacements.insert(canon) {
                return Err("duplicate_scope_replacement");
            }
        }

        let mut operations = BTreeSet::new();
        for op in self.operations {
            if !is_supported_operation(&op) {
                return Err("invalid_scope_operation");
            }
            if !operations.insert(op) {
                return Err("duplicate_scope_operation");
            }
        }

        Ok(ScopeGrant {
            revision,
            sources,
            replacements,
            operations,
            max_outputs: self.max_outputs,
            context: self.context,
        })
    }
}

/// Exact refusal payload identifying the offending step, UUID, operation, or count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScopeViolation {
    pub code: &'static str,
    pub offending_step: Option<String>,
    pub offending_uuid: Option<String>,
    pub offending_operation: Option<String>,
    pub output_count: Option<usize>,
    pub max_outputs: Option<usize>,
    pub scope_revision: u64,
}

impl ScopeViolation {
    pub fn context_mismatch(scope_revision: u64) -> Self {
        Self {
            code: "modeling_scope_context_mismatch",
            offending_step: None,
            offending_uuid: None,
            offending_operation: None,
            output_count: None,
            max_outputs: None,
            scope_revision,
        }
    }

    pub fn revoked(scope_revision: u64) -> Self {
        Self {
            code: "modeling_scope_revoked",
            offending_step: None,
            offending_uuid: None,
            offending_operation: None,
            output_count: None,
            max_outputs: None,
            scope_revision,
        }
    }

    pub fn revision_changed(scope_revision: u64) -> Self {
        Self {
            code: "modeling_scope_revision_changed",
            offending_step: None,
            offending_uuid: None,
            offending_operation: None,
            output_count: None,
            max_outputs: None,
            scope_revision,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "offending_step": self.offending_step,
            "offending_uuid": self.offending_uuid,
            "offending_operation": self.offending_operation,
            "output_count": self.output_count,
            "max_outputs": self.max_outputs,
            "scope_revision": self.scope_revision,
        })
    }

    pub fn to_tool_output(&self) -> Value {
        json!({
            "code": self.code,
            "applied": false,
            "offending_step": self.offending_step,
            "offending_uuid": self.offending_uuid,
            "offending_operation": self.offending_operation,
            "output_count": self.output_count,
            "max_outputs": self.max_outputs,
            "scope_revision": self.scope_revision,
            "guidance": "Batch exceeds the active local modeling scope grant; narrow the batch or request a new local scope grant.",
        })
    }
}

/// Active validated local-host modeling scope grant.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScopeGrant {
    pub revision: u64,
    pub sources: BTreeSet<String>,
    pub replacements: BTreeSet<String>,
    pub operations: BTreeSet<String>,
    pub max_outputs: usize,
    pub context: Context,
}

impl ScopeGrant {
    /// Checks a validated modeling batch against this scope grant.
    /// Build mode never widens or bypasses any restriction in this envelope.
    pub fn check_batch(
        &self,
        batch: &Batch,
        current: &Context,
        mode: Mode,
    ) -> Result<(), Box<ScopeViolation>> {
        let _ = mode;
        if current != &self.context {
            return Err(Box::new(ScopeViolation::context_mismatch(self.revision)));
        }

        let mut prior_step_ids: HashSet<&str> = HashSet::new();
        let mut published_outputs: usize = 0;

        for step in &batch.steps {
            let op = step.action.op_name();
            if !self.operations.contains(op) {
                return Err(Box::new(ScopeViolation {
                    code: "modeling_scope_operation_denied",
                    offending_step: Some(step.id.clone()),
                    offending_uuid: None,
                    offending_operation: Some(op.to_string()),
                    output_count: None,
                    max_outputs: None,
                    scope_revision: self.revision,
                }));
            }

            for reference in step.action.references() {
                if !prior_step_ids.contains(reference) && catalog::uuid(reference) {
                    let canon = reference.to_ascii_lowercase();
                    if !self.sources.contains(&canon) {
                        return Err(Box::new(ScopeViolation {
                            code: "modeling_scope_source_denied",
                            offending_step: Some(step.id.clone()),
                            offending_uuid: Some(reference.to_string()),
                            offending_operation: Some(op.to_string()),
                            output_count: None,
                            max_outputs: None,
                            scope_revision: self.revision,
                        }));
                    }
                }
            }

            if let Some(target) = &step.replace {
                let canon = target.to_ascii_lowercase();
                if !self.replacements.contains(&canon) {
                    return Err(Box::new(ScopeViolation {
                        code: "modeling_scope_replacement_denied",
                        offending_step: Some(step.id.clone()),
                        offending_uuid: Some(target.clone()),
                        offending_operation: Some(op.to_string()),
                        output_count: None,
                        max_outputs: None,
                        scope_revision: self.revision,
                    }));
                }
            }

            if step.is_published_geometry_output() {
                published_outputs += step.published_output_count();
                if published_outputs > self.max_outputs {
                    return Err(Box::new(ScopeViolation {
                        code: "modeling_scope_output_limit",
                        offending_step: Some(step.id.clone()),
                        offending_uuid: None,
                        offending_operation: Some(op.to_string()),
                        output_count: Some(published_outputs),
                        max_outputs: Some(self.max_outputs),
                        scope_revision: self.revision,
                    }));
                }
            }

            prior_step_ids.insert(step.id.as_str());
        }

        Ok(())
    }

    pub fn summary_json(&self) -> Value {
        json!({
            "revision": self.revision,
            "sources": self.sources.iter().collect::<Vec<_>>(),
            "replacements": self.replacements.iter().collect::<Vec<_>>(),
            "operations": self.operations.iter().collect::<Vec<_>>(),
            "max_outputs": self.max_outputs,
            "document_session": self.context.document_session,
            "fingerprint": self.context.fingerprint,
            "new_construction_only": self.sources.is_empty(),
            "image_permission": false,
            "export_permission": false,
        })
    }
}

/// Monotonic scope state owned by `modeling::Gate`.
#[derive(Default)]
pub struct ScopeState {
    revision: u64,
    active: Option<ScopeGrant>,
}

impl ScopeState {
    pub fn set(&mut self, spec: ScopeGrantSpec) -> Result<Value, &'static str> {
        let next_revision = self
            .revision
            .checked_add(1)
            .ok_or("modeling_scope_revision_overflow")?;
        let grant = spec.validate(next_revision)?;
        let summary = grant.summary_json();
        self.revision = next_revision;
        self.active = Some(grant);
        Ok(json!({
            "status": "modeling_scope_set",
            "revision": self.revision,
            "grant": summary,
        }))
    }

    pub fn revoke(&mut self) -> Value {
        let was_active = self.active.take().is_some();
        if was_active {
            self.revision = self.revision.saturating_add(1);
        }
        json!({
            "status": "modeling_scope_revoked",
            "revoked": was_active,
            "revision": self.revision,
        })
    }

    pub fn clear(&mut self) {
        if self.active.take().is_some() {
            self.revision = self.revision.saturating_add(1);
        }
    }

    pub fn state_json(&self) -> Value {
        json!({
            "status": "modeling_scope_state",
            "active": self.active.is_some(),
            "revision": self.revision,
            "grant": self.active.as_ref().map(ScopeGrant::summary_json),
        })
    }

    pub fn check_stage(
        &self,
        batch: &Batch,
        current: &Context,
        mode: Mode,
    ) -> Result<Option<u64>, Box<ScopeViolation>> {
        let Some(grant) = &self.active else {
            return Ok(None);
        };
        grant.check_batch(batch, current, mode)?;
        Ok(Some(grant.revision))
    }

    pub fn check_bound(
        &self,
        staged_revision: Option<u64>,
        batch: &Batch,
        current: &Context,
        mode: Mode,
    ) -> Result<(), Box<ScopeViolation>> {
        match (staged_revision, &self.active) {
            (None, None) => Ok(()),
            (None, Some(grant)) => Err(Box::new(ScopeViolation::revision_changed(grant.revision))),
            (Some(rev), None) => Err(Box::new(ScopeViolation::revoked(rev))),
            (Some(rev), Some(grant)) => {
                if grant.revision != rev {
                    return Err(Box::new(ScopeViolation::revision_changed(grant.revision)));
                }
                grant.check_batch(batch, current, mode)
            }
        }
    }
}
