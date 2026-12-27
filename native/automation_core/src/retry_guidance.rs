//! Structured recovery advice for typed modeling, export, visual and read results.
//!
//! OURS: policy classification for Narwhal3D AI/MCP results. Advice is pure data:
//! it never retries automatically, never mutates or invents a request ID, and
//! never lets untrusted provider text override a host refusal or publication state.

use crate::provider::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_REQUEST_ID_BYTES: usize = 96;
const MAX_CODE_BYTES: usize = 128;
const MAX_PROVIDER_HINT_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Modeling,
    Export,
    FileAction,
    Visual,
    Read,
}

impl Domain {
    pub fn poll_tool(self) -> Option<&'static str> {
        match self {
            Self::Modeling => Some("narwhal.model_result"),
            Self::Export => Some("narwhal.export_result"),
            Self::FileAction => Some("narwhal.file_action_result"),
            Self::Visual => Some("narwhal.capture_view_result"),
            Self::Read => None,
        }
    }

    pub fn from_tool_name(name: &str) -> Self {
        match name {
            "narwhal_model" | "narwhal.model" | "narwhal.model_result" => Self::Modeling,
            "narwhal_export" | "narwhal.export" | "narwhal.export_result" => Self::Export,
            "narwhal_save"
            | "narwhal_save_as"
            | "narwhal_open"
            | "narwhal_import"
            | "narwhal.save"
            | "narwhal.save_as"
            | "narwhal.open"
            | "narwhal.import"
            | "narwhal.file_action_result" => Self::FileAction,
            "narwhal_capture_view" | "narwhal.capture_view" | "narwhal.capture_view_result" => {
                Self::Visual
            }
            _ => Self::Read,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryAction {
    Done,
    PollOriginal,
    RetryAfterIdle,
    RefreshThenNewReview,
    CorrectArguments,
    StopRefused,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    NotStaged,
    PendingReview,
    ConsumedUnknown,
    Applied,
    NotApplied,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdviceInput {
    pub domain: Domain,
    #[serde(default)]
    pub request_id: Option<String>,
    pub publication: PublicationState,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    /// Untrusted provider text/hint (for example "transient"). Validated for
    /// size bounds only and never permitted to override host classification.
    #[serde(default)]
    pub provider_hint: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecoveryAdvice {
    pub action: RecoveryAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub may_resubmit: bool,
    pub automatic_retry: bool,
    pub requires_fresh_reads: bool,
    pub requires_new_review: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_tool: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_code: Option<String>,
    pub reason: &'static str,
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_REQUEST_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_code_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_CODE_BYTES
        && token.bytes().all(|b| b.is_ascii_graphic())
}

impl AdviceInput {
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(id) = self.request_id.as_deref()
            && !valid_request_id(id)
        {
            return Err("invalid_retry_guidance_request_id");
        }
        for field in [
            self.status.as_deref(),
            self.code.as_deref(),
            self.outcome.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if !valid_code_token(field) {
                return Err("invalid_retry_guidance_input");
            }
        }
        if let Some(hint) = self.provider_hint.as_deref()
            && hint.len() > MAX_PROVIDER_HINT_BYTES
        {
            return Err("retry_guidance_input_limit");
        }
        if self.publication == PublicationState::Applied && self.is_error {
            return Err("contradictory_applied_error_state");
        }
        Ok(())
    }
}

fn unknown_publication_advice(
    domain: Domain,
    request_id: Option<String>,
    original_code: Option<String>,
    reason: &'static str,
) -> RecoveryAdvice {
    RecoveryAdvice {
        action: RecoveryAction::PollOriginal,
        request_id,
        may_resubmit: false,
        automatic_retry: false,
        requires_fresh_reads: false,
        requires_new_review: false,
        poll_tool: domain.poll_tool(),
        original_code,
        reason,
    }
}

fn is_replay_or_pending_code(code: &str) -> bool {
    matches!(
        code,
        "modeling_call_replayed"
            | "modeling_replayed_or_unavailable"
            | "modeling_result_pending"
            | "export_already_consumed"
            | "export_replayed_or_unavailable"
            | "export_replayed_or_budget"
            | "file_action_already_consumed"
            | "file_action_replayed_or_unavailable"
            | "file_action_replayed_or_budget"
            | "visual_replayed_or_unavailable"
            | "visual_replayed_or_budget"
    )
}

fn is_unsupported_or_missing_native(code: &str) -> bool {
    code.starts_with("unsupported_")
        || code.starts_with("missing_native_")
        || code.starts_with("not_implemented")
        || matches!(
            code,
            "native_workflow_not_installed"
                | "native_workflow_unavailable"
                | "native_modeling_update_required"
                | "exact_measurement_unavailable"
                | "requires_single_untrimmed_surface"
                | "curve_inspection_unavailable"
                | "view_framing_unavailable"
                | "view_unavailable"
                | "display_mode_not_implemented"
                | "display_mode_unavailable"
                | "viewport_capture_unavailable"
                | "tool_not_allowed"
                | "command_not_allowlisted"
        )
}

fn is_terminal_refusal(code: &str) -> bool {
    matches!(
        code,
        "modeling_rejected"
            | "viewport_sharing_declined"
            | "declined"
            | "canceled"
            | "untitled_document"
            | "unsaved_changes_refused"
            | "existing_destination"
            | "unavailable"
            | "failed"
            | "tools_not_authorized"
            | "context_not_authorized"
            | "approval_required"
            | "box_approval_required"
            | "modeling_approval_required"
            | "viewport_sharing_requires_review"
            | "visual_approval_required"
            | "modeling_ticket_spent"
            | "modeling_decision_spent"
            | "modeling_publication_spent"
            | "visual_decision_spent"
            | "modeling_history_budget"
            | "modeling_receipt_budget"
            | "batch_budget"
            | "turn_budget"
            | "action_budget"
            | "context_budget"
            | "output_budget"
            | "token_budget"
            | "tool_result_budget"
            | "replayed_tool_call"
            | "modeling_result_mismatch"
            | "export_result_not_canonical"
            | "file_action_result_not_canonical"
            | "review_result_mismatch"
            | "verification_result_mismatch"
    )
}

fn is_stale_or_cancelled(code: &str) -> bool {
    matches!(
        code,
        "modeling_context_stale"
            | "stale_modeling_ticket"
            | "stale"
            | "export_context_stale"
            | "file_action_context_stale"
            | "visual_context_stale"
            | "stale_context"
            | "stale_preconditions"
            | "box_context_stale"
            | "request_scope_changed"
            | "stale_document_revision"
            | "stale_bevel_source_revision"
            | "resume_document_changed"
            | "resume_document_context_mismatch"
            | "resume_current_read_required"
            | "session_replaced"
            | "cancelled"
            | "modeling_expired"
            | "visual_expired"
    )
}

fn is_invalid_arguments(code: &str) -> bool {
    matches!(
        code,
        "invalid_modeling_batch"
            | "invalid_modeling_request_id"
            | "invalid_modeling_step"
            | "invalid_arguments"
            | "invalid_export_arguments"
            | "invalid_file_action_arguments"
            | "path_arguments_not_allowed"
            | "invalid_viewport_arguments"
            | "invalid_framing_input"
            | "invalid_view_direction"
            | "invalid_view_arguments"
            | "unknown_display_mode"
            | "unknown_named_view"
            | "invalid_named_view_camera"
            | "invalid_replacement"
            | "invalid_tolerance"
            | "invalid_plan"
            | "invalid_verification_request"
            | "no_published_results"
            | "unresolved_modeling_reference"
            | "duplicate_modeling_step"
            | "duplicate_group_member"
            | "conflicting_group_member"
            | "empty_group_update"
            | "invalid_group_id"
            | "invalid_object_id"
            | "group_member_limit"
            | "attributes_require_existing_replacement"
            | "attributes_name_over_96_bytes"
            | "user_text_over_16_keys"
            | "user_text_keys_differ_only_by_case"
            | "invalid_user_text_key_1_to_64_bytes"
            | "user_text_value_over_1024_bytes"
            | "create_group_must_be_separate_batch"
            | "insert_block_must_be_separate_batch"
            | "create_block_must_be_separate_batch"
            | "update_group_must_be_separate_batch"
            | "ungroup_must_be_separate_batch"
            | "create_layer_must_be_separate_batch"
            | "update_layer_must_be_separate_batch"
            | "invalid_layer_id"
            | "invalid_layer_name"
            | "empty_layer_update"
            | "current_layer_cannot_be_hidden"
            | "current_layer_cannot_be_locked"
            | "document_settings_must_be_separate_batch"
            | "undo_must_be_separate_batch"
            | "undo_to_must_be_separate_batch"
            | "stale_step_id"
            | "step_already_current"
            | "step_crosses_record_not_made_by_this_session"
            | "unknown_unit_system"
            | "non_unit_placeholder"
            | "custom_units_unsupported"
            | "scale_geometry_required_on_unit_change"
            | "scale_geometry_requires_unit_system"
            | "empty_document_settings_update"
            | "invalid_absolute_tolerance"
            | "invalid_angle_tolerance"
            | "invalid_relative_tolerance"
            | "current_unit_scale_unavailable_for_scaling"
            | "undo_requires_explicit_request_and_latest_ai_record"
            | "request_requires_planar_2d_geometry_not_relief_solids"
            | "modeling_receipt_invalid"
            | "modeling_solid_unverified"
            | "modeling_curve_unverified"
            | "modeling_attributes_unverified"
            | "modeling_cap_solid_unverified"
            | "modeling_dimensions_unverified"
            | "modeling_group_unverified"
            | "modeling_layer_unverified"
            | "modeling_document_settings_unverified"
            | "modeling_planar_profile_unverified"
            | "modeling_surface_unverified"
            | "unknown_command_option"
            | "invalid_command_option_type"
            | "invalid_command_option_value"
            | "missing_command_option"
            | "missing_command_point"
            | "invalid_command_point"
            | "unexpected_command_prompt"
            | "invalid_command_object_id"
            | "duplicate_command_object"
            | "missing_command_object"
            | "command_exact_representation_required"
            | "invalid_bevel_size"
            | "bevel_edges_empty"
            | "bevel_tangent_edges_not_selected"
            | "bevel_edges_limit"
            | "bevel_selected_edges_require_existing_source"
            | "unknown_bevel_edge_index"
            | "invalid_bevel_source_revision"
            | "duplicate_bevel_edge"
            | "modeling_bevel_recipe_unverified"
            | "modeling_bevel_edges_unverified"
            | "modeling_bevel_analytic_surface_unverified"
            | "modeling_mirror_orientation_unverified"
            | "modeling_mirror_face_types_unverified"
            | "modeling_mirror_centroid_unverified"
            | "modeling_array_centroid_unverified"
            | "modeling_array_face_types_unverified"
            | "modeling_array_copy_index_unverified"
            | "invalid_mirror_plane_origin"
            | "invalid_mirror_plane_normal"
            | "invalid_array_count"
            | "conflicting_array_fields"
            | "missing_linear_array_offset"
            | "invalid_linear_array_offset"
            | "missing_polar_array_fields"
            | "invalid_polar_array_axis_origin"
            | "invalid_polar_array_axis_direction"
            | "invalid_polar_array_angle"
            | "array_must_be_published"
            | "array_cannot_replace_object"
            | "array_step_cannot_be_single_source"
    )
}

pub fn classify(input: &AdviceInput) -> Result<RecoveryAdvice, &'static str> {
    input.validate()?;
    let request_id = input.request_id.clone();
    let effective_code = input
        .code
        .as_deref()
        .or(input.outcome.as_deref())
        .map(str::to_owned);

    // 1. Terminal applied receipt NEVER advises resubmit.
    if input.publication == PublicationState::Applied {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::Done,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: false,
            poll_tool: None,
            original_code: effective_code,
            reason: "terminal_applied_receipt",
        });
    }

    // 2. Consumed request with unknown publication or pending review MUST poll
    // the original request ID only and never resubmit a new request.
    if input.publication == PublicationState::ConsumedUnknown {
        return Ok(unknown_publication_advice(
            input.domain,
            request_id,
            effective_code,
            "consumed_publication_unknown",
        ));
    }
    if input.publication == PublicationState::PendingReview {
        return Ok(unknown_publication_advice(
            input.domain,
            request_id,
            effective_code,
            "pending_local_decision",
        ));
    }

    let code_str = effective_code.as_deref().unwrap_or("");
    let status_str = input.status.as_deref().unwrap_or("");

    // 3. Replay or pending-result error codes must also poll the original request ID.
    if is_replay_or_pending_code(code_str) {
        return Ok(unknown_publication_advice(
            input.domain,
            request_id,
            effective_code,
            "request_already_staged_or_consumed",
        ));
    }

    // 4. Unsupported exact operations and terminal host refusals always stop
    // and retain their original named code. Untrusted provider_hint is ignored.
    if is_unsupported_or_missing_native(code_str) {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::StopRefused,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: false,
            poll_tool: None,
            original_code: effective_code,
            reason: "unsupported_exact_operation",
        });
    }
    if is_terminal_refusal(code_str) {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::StopRefused,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: false,
            poll_tool: None,
            original_code: effective_code,
            reason: "terminal_host_refusal",
        });
    }

    // 5. Stale context / cancelled / unconsumed expiry requires fresh reads
    // and a new owner decision before any new attempt.
    if is_stale_or_cancelled(code_str) || status_str == "stale" || status_str == "cancelled" {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::RefreshThenNewReview,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: true,
            requires_new_review: true,
            poll_tool: None,
            original_code: effective_code,
            reason: "stale_context_requires_refresh_and_new_review",
        });
    }

    // 6. Invalid geometry/batch/export arguments require fixing arguments
    // under a new request ID; never resubmit the invalid request as-is.
    if is_invalid_arguments(code_str) {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::CorrectArguments,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: true,
            poll_tool: None,
            original_code: effective_code,
            reason: "invalid_typed_arguments",
        });
    }

    // 7. Busy before staging: nothing was staged or consumed, so a new attempt
    // after the host returns to idle is safe (still never automatic).
    if input.publication == PublicationState::NotStaged
        && (status_str == "busy"
            || matches!(
                code_str,
                "modeling_pending" | "modeling_context_unavailable"
            ))
    {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::RetryAfterIdle,
            request_id,
            may_resubmit: true,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: false,
            poll_tool: None,
            original_code: effective_code,
            reason: "host_busy_before_staging",
        });
    }

    // 8. Non-error non-applied read or completed outcome.
    if !input.is_error && code_str.is_empty() && status_str != "refused" {
        return Ok(RecoveryAdvice {
            action: RecoveryAction::Done,
            request_id,
            may_resubmit: false,
            automatic_retry: false,
            requires_fresh_reads: false,
            requires_new_review: false,
            poll_tool: None,
            original_code: effective_code,
            reason: "completed_without_error",
        });
    }

    // 9. Conservative default: unknown failure code stops without resubmit.
    Ok(RecoveryAdvice {
        action: RecoveryAction::StopRefused,
        request_id,
        may_resubmit: false,
        automatic_retry: false,
        requires_fresh_reads: false,
        requires_new_review: false,
        poll_tool: None,
        original_code: effective_code,
        reason: "unclassified_host_failure",
    })
}

pub fn for_tool_result(tool_name: &str, result: &ToolResult) -> RecoveryAdvice {
    let domain = Domain::from_tool_name(tool_name);
    let request_id = valid_request_id(&result.call_id).then(|| result.call_id.clone());
    let output = &result.output;
    let code = output
        .get("code")
        .and_then(Value::as_str)
        .filter(|s| valid_code_token(s))
        .map(str::to_owned);
    let outcome = output
        .get("outcome")
        .and_then(Value::as_str)
        .filter(|s| valid_code_token(s))
        .map(str::to_owned);
    let status = output
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| valid_code_token(s))
        .map(str::to_owned);

    let applied_field = output.get("applied");
    let publication = if !result.is_error
        && (applied_field == Some(&Value::Bool(true))
            || output.get("exported") == Some(&Value::Bool(true))
            || output.get("completed") == Some(&Value::Bool(true))
            || output.get("shared") == Some(&Value::Bool(true))
            || domain == Domain::Read)
    {
        PublicationState::Applied
    } else if applied_field == Some(&Value::Null) {
        // modeling.rs sets applied=null when a Consumed ticket expires without
        // a confirmed publication receipt.
        PublicationState::ConsumedUnknown
    } else {
        PublicationState::NotApplied
    };

    let input = AdviceInput {
        domain,
        request_id,
        publication,
        status,
        code,
        outcome,
        is_error: result.is_error,
        provider_hint: None,
    };
    classify(&input).unwrap_or_else(|_| RecoveryAdvice {
        action: RecoveryAction::StopRefused,
        request_id: input.request_id,
        may_resubmit: false,
        automatic_retry: false,
        requires_fresh_reads: false,
        requires_new_review: false,
        poll_tool: None,
        original_code: input.code.or(input.outcome),
        reason: "unclassified_host_failure",
    })
}

fn lookup_advice(
    domain: Domain,
    tool_name: &str,
    request_id: &str,
    lookup: &Value,
    consumed_status: Option<&str>,
) -> RecoveryAdvice {
    let req_id = valid_request_id(request_id).then(|| request_id.to_owned());
    let status = lookup.get("status").and_then(Value::as_str).unwrap_or("");
    if status == "finished"
        && let Some(raw_result) = lookup.get("result")
        && let Ok(result) = serde_json::from_value::<ToolResult>(raw_result.clone())
    {
        return for_tool_result(tool_name, &result);
    }
    let reason = if consumed_status.is_some_and(|s| s == status) {
        "consumed_publication_unknown"
    } else {
        "pending_local_decision"
    };
    unknown_publication_advice(domain, req_id, None, reason)
}

pub fn for_modeling_lookup(request_id: &str, lookup: &Value) -> RecoveryAdvice {
    lookup_advice(Domain::Modeling, "narwhal_model", request_id, lookup, None)
}

pub fn for_export_lookup(request_id: &str, lookup: &Value) -> RecoveryAdvice {
    lookup_advice(
        Domain::Export,
        "narwhal_export",
        request_id,
        lookup,
        Some("exporting"),
    )
}

pub fn for_file_action_lookup(request_id: &str, lookup: &Value) -> RecoveryAdvice {
    lookup_advice(
        Domain::FileAction,
        "narwhal_save",
        request_id,
        lookup,
        Some("running"),
    )
}

pub fn for_visual_lookup(request_id: &str, lookup: &Value) -> RecoveryAdvice {
    lookup_advice(
        Domain::Visual,
        "narwhal_capture_view",
        request_id,
        lookup,
        Some("capturing"),
    )
}
